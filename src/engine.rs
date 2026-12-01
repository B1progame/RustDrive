//! Fast copy engine.
//!
//! Tricks used instead of a naive byte-by-byte copy:
//!  * parallel workers (small files overlap their latency),
//!  * large blocks (up to 32 MB) so the USB controller sees long sequential bursts,
//!  * a reader/writer pipeline for big files so reading and writing overlap,
//!  * destination pre-sizing (`set_len`) to avoid cluster-by-cluster growth,
//!  * sequential-scan hint on the source, largest files first,
//!  * skipping files that are already up to date,
//!  * optional streaming hash + read-back verification.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Fast,
    Standard,
    Verify,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub mode: Mode,
    pub threads: usize,
    pub block_mb: usize,
    pub skip_unchanged: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Idle,
    Scanning,
    Copying,
    Finished,
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    Info,
    Ok,
    Warn,
    Error,
}

pub struct LogLine {
    pub secs: f32,
    pub kind: LogKind,
    pub text: String,
}

pub struct Shared {
    pub phase: Mutex<Phase>,
    pub total_bytes: AtomicU64,
    pub total_files: AtomicU64,
    pub bytes_done: AtomicU64,
    pub verify_done: AtomicU64,
    pub files_done: AtomicU64,
    pub skipped: AtomicU64,
    pub errors: AtomicU64,
    pub active: AtomicUsize,
    pub paused: AtomicBool,
    pub cancel: AtomicBool,
    pub verify: AtomicBool,
    pub log: Mutex<Vec<LogLine>>,
    pub recent: Mutex<VecDeque<(String, u64)>>,
    pub started: Instant,
    pub threads_used: AtomicUsize,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            phase: Mutex::new(Phase::Idle),
            total_bytes: AtomicU64::new(0),
            total_files: AtomicU64::new(0),
            bytes_done: AtomicU64::new(0),
            verify_done: AtomicU64::new(0),
            files_done: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            active: AtomicUsize::new(0),
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            verify: AtomicBool::new(false),
            log: Mutex::new(Vec::new()),
            recent: Mutex::new(VecDeque::new()),
            started: Instant::now(),
            threads_used: AtomicUsize::new(0),
        })
    }

    pub fn phase(&self) -> Phase {
        *self.phase.lock().unwrap()
    }
    fn set_phase(&self, p: Phase) {
        *self.phase.lock().unwrap() = p;
    }
    pub fn log(&self, kind: LogKind, text: impl Into<String>) {
        self.log.lock().unwrap().push(LogLine {
            secs: self.started.elapsed().as_secs_f32(),
            kind,
            text: text.into(),
        });
    }
    /// 0..1 overall progress (copy + optional verify pass).
    pub fn fraction(&self) -> f32 {
        let total = self.total_bytes.load(Ordering::Relaxed) as f64;
        if total <= 0.0 {
            return if self.phase() == Phase::Finished { 1.0 } else { 0.0 };
        }
        let mult = if self.verify.load(Ordering::Relaxed) { 2.0 } else { 1.0 };
        let done = (self.bytes_done.load(Ordering::Relaxed) + self.verify_done.load(Ordering::Relaxed)) as f64;
        ((done / (total * mult)) as f32).clamp(0.0, 1.0)
    }
}

struct Job {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
    mtime: Option<SystemTime>,
}

const PIPE_MIN: u64 = 32 * 1024 * 1024;

pub fn start(src: PathBuf, dest_root: PathBuf, free: Option<u64>, opts: Options, shared: Arc<Shared>) {
    thread::spawn(move || run(src, dest_root, free, opts, shared));
}

fn run(src: PathBuf, dest_root: PathBuf, free: Option<u64>, opts: Options, sh: Arc<Shared>) {
    sh.verify.store(opts.mode == Mode::Verify, Ordering::Relaxed);
    sh.set_phase(Phase::Scanning);
    let mode_name = match opts.mode {
        Mode::Fast => "Fast Copy",
        Mode::Standard => "Standard Copy",
        Mode::Verify => "Verify Copy",
    };
    sh.log(LogKind::Ok, format!("Transfer started ({mode_name})"));
    sh.log(LogKind::Info, "Scanning source files...");

    let mut jobs: Vec<Job> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();

    if src.is_file() {
        let name = src.file_name().unwrap_or_default();
        let md = fs::metadata(&src).ok();
        jobs.push(Job {
            dst: dest_root.join(name),
            size: md.as_ref().map(|m| m.len()).unwrap_or(0),
            mtime: md.and_then(|m| m.modified().ok()),
            src: src.clone(),
        });
    } else {
        let base = dest_root.join(src.file_name().unwrap_or_default());
        dirs.push(base.clone());
        for entry in walkdir::WalkDir::new(&src).follow_links(false) {
            if sh.cancel.load(Ordering::Relaxed) {
                break;
            }
            match entry {
                Ok(e) => {
                    let rel = e.path().strip_prefix(&src).unwrap_or(e.path());
                    if e.file_type().is_dir() {
                        dirs.push(base.join(rel));
                    } else if e.file_type().is_file() {
                        let md = e.metadata().ok();
                        jobs.push(Job {
                            dst: base.join(rel),
                            size: md.as_ref().map(|m| m.len()).unwrap_or(0),
                            mtime: md.and_then(|m| m.modified().ok()),
                            src: e.path().to_path_buf(),
                        });
                    }
                }
                Err(e) => {
                    sh.errors.fetch_add(1, Ordering::Relaxed);
                    sh.log(LogKind::Warn, format!("Skipped unreadable entry: {e}"));
                }
            }
        }
    }

    if sh.cancel.load(Ordering::Relaxed) {
        sh.log(LogKind::Warn, "Cancelled during scan");
        sh.set_phase(Phase::Cancelled);
        return;
    }

    let total: u64 = jobs.iter().map(|j| j.size).sum();
    sh.total_bytes.store(total, Ordering::Relaxed);
    sh.total_files.store(jobs.len() as u64, Ordering::Relaxed);
    sh.log(LogKind::Ok, format!("Found {} files ({})", jobs.len(), human_bytes(total)));

    if let Some(free) = free {
        if total > free && !opts.skip_unchanged {
            sh.log(
                LogKind::Error,
                format!("Not enough space: need {}, only {} free", human_bytes(total), human_bytes(free)),
            );
            sh.set_phase(Phase::Failed);
            return;
        }
    }

    for d in &dirs {
        if let Err(e) = fs::create_dir_all(d) {
            sh.log(LogKind::Error, format!("Cannot create {}: {e}", d.display()));
            sh.set_phase(Phase::Failed);
            return;
        }
    }

    // Largest first keeps all workers busy until the very end.
    jobs.sort_by(|a, b| b.size.cmp(&a.size));

    let threads = match opts.mode {
        Mode::Standard => 1,
        _ => opts.threads.clamp(1, 64),
    };
    let block = match opts.mode {
        Mode::Standard => 1024 * 1024,
        _ => opts.block_mb.clamp(1, 64) * 1024 * 1024,
    };
    sh.threads_used.store(threads, Ordering::Relaxed);
    sh.log(
        LogKind::Info,
        format!("Optimizing transfer (block size: {} MB, parallel tasks: {threads})...", block / 1024 / 1024),
    );
    sh.set_phase(Phase::Copying);
    sh.log(LogKind::Info, "Copying files...");

    let jobs = Arc::new(jobs);
    let next = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for _ in 0..threads {
        let jobs = jobs.clone();
        let next = next.clone();
        let sh = sh.clone();
        let opts = opts.clone();
        handles.push(thread::spawn(move || {
            let mut buf = vec![0u8; block];
            loop {
                if sh.cancel.load(Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(job) = jobs.get(i) else { break };
                sh.active.fetch_add(1, Ordering::Relaxed);
                process(job, &opts, block, &mut buf, &sh);
                sh.active.fetch_sub(1, Ordering::Relaxed);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }

    let secs = sh.started.elapsed().as_secs_f64();
    if sh.cancel.load(Ordering::Relaxed) {
        sh.log(LogKind::Warn, "Transfer cancelled");
        sh.set_phase(Phase::Cancelled);
    } else {
        let errs = sh.errors.load(Ordering::Relaxed);
        let done = sh.files_done.load(Ordering::Relaxed);
        let skipped = sh.skipped.load(Ordering::Relaxed);
        sh.log(
            if errs == 0 { LogKind::Ok } else { LogKind::Warn },
            format!("Finished: {done} files ({skipped} already up to date), {errs} errors, {secs:.1}s"),
        );
        sh.set_phase(Phase::Finished);
    }
}

fn wait_if_paused(sh: &Shared) -> bool {
    while sh.paused.load(Ordering::Relaxed) {
        if sh.cancel.load(Ordering::Relaxed) {
            return false;
        }
        thread::sleep(Duration::from_millis(40));
    }
    !sh.cancel.load(Ordering::Relaxed)
}

fn process(job: &Job, opts: &Options, block: usize, buf: &mut Vec<u8>, sh: &Shared) {
    // Skip files that are already identical (size + timestamp).
    if opts.skip_unchanged {
        if let Ok(md) = fs::metadata(&job.dst) {
            if md.len() == job.size {
                if let (Ok(d), Some(s)) = (md.modified(), job.mtime) {
                    if d + Duration::from_secs(3) >= s {
                        sh.bytes_done.fetch_add(job.size, Ordering::Relaxed);
                        if sh.verify.load(Ordering::Relaxed) {
                            sh.verify_done.fetch_add(job.size, Ordering::Relaxed);
                        }
                        sh.files_done.fetch_add(1, Ordering::Relaxed);
                        sh.skipped.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                }
            }
        }
    }

    let result = copy_one(job, opts, block, buf, sh);
    match result {
        Ok(()) => {
            sh.files_done.fetch_add(1, Ordering::Relaxed);
            let mut r = sh.recent.lock().unwrap();
            r.push_front((job.dst.file_name().unwrap_or_default().to_string_lossy().into_owned(), job.size));
            r.truncate(60);
        }
        Err(e) => {
            let _ = fs::remove_file(&job.dst);
            if sh.cancel.load(Ordering::Relaxed) {
                return;
            }
            sh.errors.fetch_add(1, Ordering::Relaxed);
            sh.files_done.fetch_add(1, Ordering::Relaxed);
            sh.log(LogKind::Error, format!("{}: {e}", job.src.display()));
        }
    }
}

#[cfg(windows)]
fn open_src(p: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    OpenOptions::new().read(true).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN).open(p)
}
#[cfg(not(windows))]
fn open_src(p: &Path) -> io::Result<File> {
    File::open(p)
}

#[inline]
fn hash_update(mut h: u64, data: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut it = data.chunks_exact(8);
    for c in &mut it {
        h = (h.rotate_left(5) ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(K);
    }
    for &b in it.remainder() {
        h = (h.rotate_left(5) ^ b as u64).wrapping_mul(K);
    }
    h
}

fn copy_one(job: &Job, opts: &Options, block: usize, buf: &mut Vec<u8>, sh: &Shared) -> io::Result<()> {
    let verify = opts.mode == Mode::Verify;
    let mut input = open_src(&job.src)?;
    let mut out = OpenOptions::new().write(true).create(true).truncate(true).open(&job.dst)?;
    if opts.mode != Mode::Standard && job.size > 0 {
        let _ = out.set_len(job.size); // pre-size: avoids incremental cluster allocation
    }

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;

    if opts.mode != Mode::Standard && job.size >= PIPE_MIN {
        // Reader thread fills buffers while this thread writes the previous ones.
        let (full_tx, full_rx) = mpsc::sync_channel::<io::Result<(Vec<u8>, usize)>>(3);
        let (free_tx, free_rx) = mpsc::channel::<Vec<u8>>();
        for _ in 0..4 {
            let _ = free_tx.send(vec![0u8; block]);
        }
        let cancel_flag = &sh.cancel;
        thread::scope(|s| -> io::Result<()> {
            s.spawn(move || {
                loop {
                    let Ok(mut b) = free_rx.recv() else { break };
                    if cancel_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let mut n = 0;
                    let err = loop {
                        if n == b.len() {
                            break None;
                        }
                        match input.read(&mut b[n..]) {
                            Ok(0) => break None,
                            Ok(k) => n += k,
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                            Err(e) => break Some(e),
                        }
                    };
                    if let Some(e) = err {
                        let _ = full_tx.send(Err(e));
                        break;
                    }
                    if n == 0 || full_tx.send(Ok((b, n))).is_err() {
                        break;
                    }
                }
            });
            while let Ok(msg) = full_rx.recv() {
                if !wait_if_paused(sh) {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                }
                let (b, n) = msg?;
                out.write_all(&b[..n])?;
                if verify {
                    hash = hash_update(hash, &b[..n]);
                }
                sh.bytes_done.fetch_add(n as u64, Ordering::Relaxed);
                let _ = free_tx.send(b);
            }
            Ok(())
        })?;
    } else {
        if buf.len() != block {
            buf.resize(block, 0);
        }
        loop {
            if !wait_if_paused(sh) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let n = input.read(&mut buf[..])?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            if verify {
                hash = hash_update(hash, &buf[..n]);
            }
            sh.bytes_done.fetch_add(n as u64, Ordering::Relaxed);
        }
    }

    if let Some(t) = job.mtime {
        let _ = out.set_modified(t);
    }

    if verify {
        out.sync_all()?;
        drop(out);
        let mut check = File::open(&job.dst)?;
        let mut h2: u64 = 0xcbf2_9ce4_8422_2325;
        let mut total = 0u64;
        loop {
            if !wait_if_paused(sh) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let n = check.read(&mut buf[..])?;
            if n == 0 {
                break;
            }
            h2 = hash_update(h2, &buf[..n]);
            total += n as u64;
            sh.verify_done.fetch_add(n as u64, Ordering::Relaxed);
        }
        if h2 != hash || total != job.size {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "verification failed (data mismatch)"));
        }
    }
    Ok(())
}

pub fn human_bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1e12 {
        format!("{:.2} TB", b / 1e12)
    } else if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{b:.0} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_mode(mode: Mode) {
        let base = std::env::temp_dir().join(format!("rustdrive-test-{:?}", mode));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(src.join("sub/deep")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), b"hello").unwrap();
        fs::write(src.join("empty.bin"), b"").unwrap();
        for i in 0..50 {
            fs::write(src.join("sub").join(format!("f{i}.bin")), vec![i as u8; 10_000 + i * 7]).unwrap();
        }
        // big file -> pipelined path (> 32 MB), non-multiple of block size
        let big: Vec<u8> = (0..40_000_123u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        fs::write(src.join("sub/deep/big.bin"), &big).unwrap();

        let sh = Shared::new();
        let opts = Options { mode, threads: 6, block_mb: 4, skip_unchanged: true };
        run(src.clone(), dst.clone(), None, opts.clone(), sh.clone());
        assert_eq!(sh.phase(), Phase::Finished, "{:?}", sh.log.lock().unwrap().iter().map(|l| l.text.clone()).collect::<Vec<_>>());
        assert_eq!(sh.errors.load(Ordering::Relaxed), 0);
        assert_eq!(fs::read(dst.join("src/sub/deep/big.bin")).unwrap(), big);
        assert_eq!(fs::read(dst.join("src/a.txt")).unwrap(), b"hello");
        assert_eq!(fs::metadata(dst.join("src/empty.bin")).unwrap().len(), 0);
        assert_eq!(sh.files_done.load(Ordering::Relaxed), 53);
        assert!((sh.fraction() - 1.0).abs() < 1e-4);

        // second run: everything skipped
        let sh2 = Shared::new();
        run(src, dst, None, opts, sh2.clone());
        assert_eq!(sh2.skipped.load(Ordering::Relaxed), 53);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn fast() { run_mode(Mode::Fast); }
    #[test]
    fn standard() { run_mode(Mode::Standard); }
    #[test]
    fn verify() { run_mode(Mode::Verify); }
}
