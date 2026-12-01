//! Fast copy engine.
//!
//! Tricks used instead of a naive byte-by-byte copy:
//!  * parallel workers, split into a **big-file lane** (2 workers) and a **small-file lane**
//!    (the rest), so a flash drive never sees a dozen large writers fighting each other
//!    while thousands of small files wait,
//!  * **direct (unbuffered) I/O** with sector-aligned blocks for large files: no double
//!    copy through the Windows cache, no cache pollution, steadier USB write bursts,
//!  * a reader/writer pipeline for big files so reading and writing overlap,
//!  * the kernel's own `CopyFileEx` for small files (one call instead of six syscalls),
//!  * small files sorted by path so directory entries land next to each other,
//!  * destination pre-sizing, skipping files that are already up to date,
//!  * a **real** read-back verify that bypasses the cache and reads the device itself.

use crate::aligned::{AlignedBuf, ALIGN};
use crate::pack::{DirectWriter, ZipOut};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use crate::eta::{Eta, EtaTracker};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Fast,
    Standard,
    Verify,
    /// One store-only .zip written as a single sequential stream.
    Pack,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub mode: Mode,
    pub threads: usize,
    pub block_mb: usize,
    pub skip_unchanged: bool,
    /// Direct (unbuffered) I/O for large files.
    pub unbuffered: bool,
    /// Windows' own `CopyFileEx` for small files (Fast mode only).
    pub fast_small: bool,
    /// Separate big-file and small-file lanes.
    pub lanes: bool,
    /// Also pre-size small files (an extra metadata write each; measured as not worth it).
    pub presize_small: bool,
    /// Overwrite an existing destination file in place instead of truncating it first.
    pub inplace: bool,
}

impl Options {
    /// `native_small`: let Windows' own CopyFileEx copy small files. Measured 3x faster on an internal
    /// disk and slower on a USB stick, so the app turns it on only for fixed target drives.
    pub fn new(mode: Mode, threads: usize, block_mb: usize, skip_unchanged: bool, unbuffered: bool, native_small: bool) -> Self {
        Self { mode, threads, block_mb, skip_unchanged, unbuffered, fast_small: native_small, lanes: true, presize_small: false, inplace: true }
    }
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

/// Files at or above this size are "big": direct I/O, big lane, byte-based progress.
pub const BIG_MIN: u64 = 4 * 1024 * 1024;
/// Big files from this size up use the reader/writer pipeline.
const PIPE_MIN: u64 = 32 * 1024 * 1024;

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
    // Work model for an honest ETA: big files are measured in bytes (x2 in Verify mode,
    // copy + read-back), small files in file count.
    pub big_total: AtomicU64,
    pub big_done: AtomicU64,
    pub small_total: AtomicU64,
    pub small_done: AtomicU64,
    /// The folder, file or archive this transfer produces on the target drive.
    pub result: Mutex<Option<PathBuf>>,
    // Live measurements, written by the sampler thread so they stay right even when the UI is slow.
    pub speed_bits: AtomicU32,
    pub peak_bits: AtomicU32,
    pub frac_bits: AtomicU32,
    pub active_ms: AtomicU64,
    pub hist: Mutex<Vec<f32>>,
    pub eta: Mutex<Eta>,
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
            big_total: AtomicU64::new(0),
            big_done: AtomicU64::new(0),
            small_total: AtomicU64::new(0),
            small_done: AtomicU64::new(0),
            result: Mutex::new(None),
            speed_bits: AtomicU32::new(0),
            peak_bits: AtomicU32::new(0),
            frac_bits: AtomicU32::new(0),
            active_ms: AtomicU64::new(0),
            hist: Mutex::new(Vec::new()),
            eta: Mutex::new(Eta::Unknown),
        })
    }

    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed_bits.load(Ordering::Relaxed))
    }
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Relaxed))
    }
    /// 0..1 progress from the same model as the ETA.
    pub fn frac(&self) -> f32 {
        f32::from_bits(self.frac_bits.load(Ordering::Relaxed))
    }
    /// Seconds spent actually transferring (pauses excluded).
    pub fn active_secs(&self) -> f64 {
        self.active_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    pub fn phase(&self) -> Phase {
        *self.phase.lock().unwrap()
    }
    fn set_phase(&self, p: Phase) {
        *self.phase.lock().unwrap() = p;
    }
    pub fn log(&self, kind: LogKind, text: impl Into<String>) {
        self.log.lock().unwrap().push(LogLine { secs: self.started.elapsed().as_secs_f32(), kind, text: text.into() });
    }
    /// Plain 0..1 byte fraction (copy + optional verify pass). The UI blends this with the
    /// work model, because byte progress alone races ahead when big files go first.
    pub fn fraction(&self) -> f32 {
        let total = self.total_bytes.load(Ordering::Relaxed) as f64;
        if total <= 0.0 {
            return if self.phase() == Phase::Finished { 1.0 } else { 0.0 };
        }
        let mult = if self.verify.load(Ordering::Relaxed) { 2.0 } else { 1.0 };
        let done = (self.bytes_done.load(Ordering::Relaxed) + self.verify_done.load(Ordering::Relaxed)) as f64;
        ((done / (total * mult)) as f32).clamp(0.0, 1.0)
    }
    pub fn file_fraction(&self) -> f32 {
        let t = self.total_files.load(Ordering::Relaxed) as f32;
        if t <= 0.0 { 0.0 } else { (self.files_done.load(Ordering::Relaxed) as f32 / t).clamp(0.0, 1.0) }
    }
}

struct Job {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
    mtime: Option<SystemTime>,
}

pub fn start(src: PathBuf, dest_root: PathBuf, free: Option<u64>, opts: Options, shared: Arc<Shared>) {
    let s2 = shared.clone();
    thread::spawn(move || sampler(s2));
    thread::spawn(move || run(src, dest_root, free, opts, shared));
}

/// Measures speed, time remaining and progress about every 150 ms, independent of the UI.
/// (They used to be computed from UI frame times, so a stalled window produced nonsense such as
/// an average far above the peak.)
fn sampler(sh: Arc<Shared>) {
    let mut tr = EtaTracker::default();
    let mut last = Instant::now();
    let mut last_bytes = 0u64;
    let (mut speed, mut peak, mut frac) = (0f32, 0f32, 0f32);
    loop {
        thread::sleep(Duration::from_millis(150));
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f64().max(0.001);
        last = now;
        let bytes = sh.bytes_done.load(Ordering::Relaxed);
        let paused = sh.paused.load(Ordering::Relaxed);
        let mut done = false;
        match sh.phase() {
            Phase::Copying if !paused => {
                sh.active_ms.fetch_add((dt * 1000.0) as u64, Ordering::Relaxed);
                let inst = bytes.saturating_sub(last_bytes) as f64 / 1e6 / dt;
                speed += (inst as f32 - speed) * 0.5;
                peak = peak.max(speed);
                last_bytes = bytes;
                {
                    let mut h = sh.hist.lock().unwrap();
                    h.push(speed);
                    if h.len() > 600 {
                        h.remove(0);
                    }
                }
                let (bt, bd) = (sh.big_total.load(Ordering::Relaxed), sh.big_done.load(Ordering::Relaxed));
                let (st, sd) = (sh.small_total.load(Ordering::Relaxed), sh.small_done.load(Ordering::Relaxed));
                tr.push(sh.started.elapsed().as_secs_f64(), bd, sd);
                let eta = tr.estimate(bt, bd, st, sd, sh.threads_used.load(Ordering::Relaxed) == 1);
                *sh.eta.lock().unwrap() = eta;
                let active = sh.active_secs();
                let base = 0.5 * (sh.fraction() + sh.file_fraction());
                let est = match eta {
                    Eta::Exact(e) if active > 0.0 => (active / (active + e)) as f32,
                    _ => base.min(0.1),
                };
                frac = frac.max(est.min(0.995));
            }
            Phase::Copying => {
                speed = 0.0;
                last_bytes = bytes;
            }
            Phase::Finished => {
                frac = 1.0;
                speed = 0.0;
                done = true;
            }
            Phase::Cancelled | Phase::Failed => {
                speed = 0.0;
                done = true;
            }
            _ => last_bytes = bytes,
        }
        sh.speed_bits.store(speed.to_bits(), Ordering::Relaxed);
        sh.peak_bits.store(peak.to_bits(), Ordering::Relaxed);
        sh.frac_bits.store(frac.to_bits(), Ordering::Relaxed);
        if done {
            break;
        }
    }
}

fn run(src: PathBuf, dest_root: PathBuf, free: Option<u64>, opts: Options, sh: Arc<Shared>) {
    sh.verify.store(opts.mode == Mode::Verify, Ordering::Relaxed);
    sh.set_phase(Phase::Scanning);
    let mode_name = match opts.mode {
        Mode::Fast => "Fast",
        Mode::Standard => "Standard",
        Mode::Verify => "Verify",
        Mode::Pack => "Pack",
    };
    sh.log(LogKind::Ok, format!("Transfer started ({mode_name} mode)"));
    sh.log(LogKind::Info, "Scanning source files...");

    let mut jobs: Vec<Job> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();

    if src.is_file() {
        let name = src.file_name().unwrap_or_default();
        *sh.result.lock().unwrap() = Some(dest_root.join(name));
        let md = fs::metadata(&src).ok();
        jobs.push(Job {
            dst: dest_root.join(name),
            size: md.as_ref().map(|m| m.len()).unwrap_or(0),
            mtime: md.and_then(|m| m.modified().ok()),
            src: src.clone(),
        });
    } else {
        let base = dest_root.join(src.file_name().unwrap_or_default());
        *sh.result.lock().unwrap() = Some(base.clone());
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
    let mult = if opts.mode == Mode::Verify { 2 } else { 1 };
    sh.total_bytes.store(total, Ordering::Relaxed);
    sh.total_files.store(jobs.len() as u64, Ordering::Relaxed);
    sh.big_total.store(jobs.iter().filter(|j| j.size >= BIG_MIN).map(|j| j.size * mult).sum(), Ordering::Relaxed);
    sh.small_total.store(jobs.iter().filter(|j| j.size < BIG_MIN).count() as u64, Ordering::Relaxed);
    sh.log(LogKind::Ok, format!("Found {} files ({})", jobs.len(), human_bytes(total)));
    let many_small = jobs.iter().filter(|j| j.size < BIG_MIN).count();
    if many_small >= 3000 && opts.mode != Mode::Pack {
        sh.log(LogKind::Info, format!("Tip: {many_small} small files. Pack mode writes one archive and is usually much faster on USB drives."));
    }

    // The chosen target folder may not exist yet (including its parents).
    if let Err(e) = fs::create_dir_all(&dest_root) {
        sh.log(LogKind::Error, format!("Cannot create the target folder {}: {e}", dest_root.display()));
        sh.set_phase(Phase::Failed);
        return;
    }

    if let Some(free) = free {
        if total > free && !opts.skip_unchanged {
            sh.log(LogKind::Error, format!("Not enough space: need {}, only {} free", human_bytes(total), human_bytes(free)));
            sh.set_phase(Phase::Failed);
            return;
        }
    }

    if opts.mode == Mode::Pack {
        run_pack(jobs, dirs, &dest_root, &src, total, &opts, &sh);
        return;
    }

    for d in &dirs {
        if let Err(e) = fs::create_dir_all(d) {
            sh.log(LogKind::Error, format!("Cannot create {}: {e}", d.display()));
            sh.set_phase(Phase::Failed);
            return;
        }
    }

    let threads = match opts.mode {
        Mode::Standard => 1,
        _ => opts.threads.clamp(1, 64),
    };
    let block = match opts.mode {
        Mode::Standard => 1024 * 1024,
        _ => opts.block_mb.clamp(1, 64) * 1024 * 1024,
    };
    sh.threads_used.store(threads, Ordering::Relaxed);

    // Lanes: big files largest-first, small files grouped by folder.
    let (mut big, mut small): (Vec<Job>, Vec<Job>) = if opts.lanes {
        jobs.into_iter().partition(|j| j.size >= BIG_MIN)
    } else {
        (jobs, Vec::new())
    };
    big.sort_by(|a, b| b.size.cmp(&a.size));
    small.sort_by(|a, b| a.src.cmp(&b.src));
    let big_workers = if !opts.lanes || threads <= 2 { 1 } else { 2 };
    sh.log(
        LogKind::Info,
        format!(
            "Block size {} MB, {threads} parallel tasks{}{}",
            block / 1024 / 1024,
            if opts.lanes && threads > 1 { format!(" ({big_workers} big-file, {} small-file)", threads - big_workers) } else { String::new() },
            if opts.unbuffered && opts.mode != Mode::Standard { ", direct I/O for large files" } else { "" },
        ),
    );
    sh.set_phase(Phase::Copying);
    sh.log(LogKind::Info, "Copying files...");

    let big = Arc::new(big);
    let small = Arc::new(small);
    let next_big = Arc::new(AtomicUsize::new(0));
    let next_small = Arc::new(AtomicUsize::new(0));
    let big_active = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for id in 0..threads {
        let (big, small, next_big, next_small, big_active) = (big.clone(), small.clone(), next_big.clone(), next_small.clone(), big_active.clone());
        let sh = sh.clone();
        let opts = opts.clone();
        let prefer_big = !opts.lanes || id < big_workers;
        handles.push(thread::spawn(move || {
            let mut buf = AlignedBuf::new(block);
            let pop_big = || big.get(next_big.fetch_add(1, Ordering::Relaxed));
            let pop_small = || small.get(next_small.fetch_add(1, Ordering::Relaxed));
            loop {
                if sh.cancel.load(Ordering::Relaxed) {
                    break;
                }
                let job = if prefer_big {
                    pop_big().or_else(pop_small)
                } else {
                    // Small-lane workers only help with big files when the small queue is empty,
                    // and never push the number of concurrent big writers past 4.
                    pop_small().or_else(|| if big_active.load(Ordering::Relaxed) < 4 { pop_big() } else { None })
                };
                let Some(job) = job else {
                    let exhausted = next_big.load(Ordering::Relaxed) >= big.len() && next_small.load(Ordering::Relaxed) >= small.len();
                    if exhausted {
                        break;
                    }
                    thread::sleep(Duration::from_millis(15));
                    continue;
                };
                let is_big = job.size >= BIG_MIN;
                if is_big {
                    big_active.fetch_add(1, Ordering::Relaxed);
                }
                sh.active.fetch_add(1, Ordering::Relaxed);
                process(job, &opts, block, &mut buf, &sh);
                sh.active.fetch_sub(1, Ordering::Relaxed);
                if is_big {
                    big_active.fetch_sub(1, Ordering::Relaxed);
                }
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

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

fn process(job: &Job, opts: &Options, block: usize, buf: &mut AlignedBuf, sh: &Shared) {
    let verify = sh.verify.load(Ordering::Relaxed);
    let big = job.size >= BIG_MIN;
    let work = job.size * if verify { 2 } else { 1 };
    let mut prog = 0u64; // big-class work units already reported for this job

    let finish_class = |prog: u64| {
        if big {
            sh.big_done.fetch_add(work.saturating_sub(prog), Ordering::Relaxed);
        } else {
            sh.small_done.fetch_add(1, Ordering::Relaxed);
        }
    };

    if opts.skip_unchanged {
        if let Ok(md) = fs::metadata(&job.dst) {
            if md.len() == job.size {
                if let (Ok(d), Some(s)) = (md.modified(), job.mtime) {
                    if d + Duration::from_secs(3) >= s {
                        sh.bytes_done.fetch_add(job.size, Ordering::Relaxed);
                        if verify {
                            sh.verify_done.fetch_add(job.size, Ordering::Relaxed);
                        }
                        sh.files_done.fetch_add(1, Ordering::Relaxed);
                        sh.skipped.fetch_add(1, Ordering::Relaxed);
                        finish_class(0);
                        return;
                    }
                }
            }
        }
    }

    match copy_one(job, opts, block, buf, sh, &mut prog) {
        Ok(()) => {
            sh.files_done.fetch_add(1, Ordering::Relaxed);
            let mut r = sh.recent.lock().unwrap();
            r.push_front((job.dst.file_name().unwrap_or_default().to_string_lossy().into_owned(), job.size));
            r.truncate(60);
            drop(r);
            finish_class(prog);
        }
        Err(e) => {
            let _ = fs::remove_file(&job.dst);
            if sh.cancel.load(Ordering::Relaxed) {
                return;
            }
            sh.errors.fetch_add(1, Ordering::Relaxed);
            sh.files_done.fetch_add(1, Ordering::Relaxed);
            sh.log(LogKind::Error, format!("{}: {e}", job.src.display()));
            finish_class(prog);
        }
    }
}

// ---- file opening ---------------------------------------------------------

const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;

#[cfg(windows)]
fn open_read(p: &Path, direct: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    let f = FILE_FLAG_SEQUENTIAL_SCAN | if direct { FILE_FLAG_NO_BUFFERING } else { 0 };
    OpenOptions::new().read(true).custom_flags(f).open(p)
}
#[cfg(not(windows))]
fn open_read(p: &Path, _direct: bool) -> io::Result<File> {
    File::open(p)
}

#[cfg(windows)]
fn open_write(p: &Path, direct: bool, truncate: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    let f = FILE_FLAG_SEQUENTIAL_SCAN | if direct { FILE_FLAG_NO_BUFFERING } else { 0 };
    OpenOptions::new().write(true).create(true).truncate(truncate).custom_flags(f).open(p)
}
#[cfg(not(windows))]
fn open_write(p: &Path, _direct: bool, truncate: bool) -> io::Result<File> {
    OpenOptions::new().write(true).create(true).truncate(truncate).open(p)
}

/// Opens with direct I/O when asked, silently falling back to normal buffered I/O.
fn open_read_pref(p: &Path, direct: bool) -> io::Result<(File, bool)> {
    if direct {
        if let Ok(f) = open_read(p, true) {
            return Ok((f, true));
        }
    }
    Ok((open_read(p, false)?, false))
}
fn open_write_pref(p: &Path, direct: bool, truncate: bool) -> io::Result<(File, bool)> {
    if direct {
        if let Ok(f) = open_write(p, true, truncate) {
            return Ok((f, true));
        }
    }
    Ok((open_write(p, false, truncate)?, false))
}

/// Fill the whole buffer unless EOF comes first. A direct-I/O read must not be continued
/// into an unaligned tail, so for those a short read simply means end of file.
fn read_full(f: &mut File, buf: &mut [u8], direct: bool) -> io::Result<usize> {
    if direct {
        loop {
            match f.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                r => return r,
            }
        }
    }
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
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
const HASH_SEED: u64 = 0xcbf2_9ce4_8422_2325;

/// Writes `n` valid bytes of `b`. In direct mode the last block is zero-padded to a sector
/// multiple; the caller truncates the file back to its real size afterwards.
fn write_block(out: &mut File, b: &mut AlignedBuf, n: usize, direct: bool, padded: &mut bool) -> io::Result<()> {
    if direct && n % ALIGN != 0 {
        let rounded = n.div_ceil(ALIGN) * ALIGN;
        b.as_mut_slice()[n..rounded].fill(0);
        out.write_all(&b.as_slice()[..rounded])?;
        *padded = true;
    } else {
        out.write_all(&b.as_slice()[..n])?;
    }
    Ok(())
}

// ---- copying --------------------------------------------------------------

fn copy_one(job: &Job, opts: &Options, block: usize, buf: &mut AlignedBuf, sh: &Shared, prog: &mut u64) -> io::Result<()> {
    let verify = opts.mode == Mode::Verify;
    let fast = opts.mode != Mode::Standard;
    let big = job.size >= BIG_MIN;

    // Small files, plain fast copy: one kernel call (CopyFileEx) instead of open/size/read/write/time/close.
    if fast && !verify && !big && opts.fast_small {
        if !wait_if_paused(sh) {
            return Err(cancelled());
        }
        fs::copy(&job.src, &job.dst)?;
        sh.bytes_done.fetch_add(job.size, Ordering::Relaxed);
        return Ok(());
    }

    let direct = fast && big && opts.unbuffered;
    let (mut input, direct_r) = open_read_pref(&job.src, direct)?;
    let (mut out, direct_w) = open_write_pref(&job.dst, direct, !opts.inplace)?;
    let old_len = if opts.inplace { out.metadata().map(|m| m.len()).unwrap_or(0) } else { 0 };
    if fast && job.size > 0 && (big || opts.presize_small) {
        let _ = out.set_len(job.size); // pre-size: avoids incremental cluster allocation
    }

    let mut hash = HASH_SEED;
    let mut padded = false;
    let mut report = |n: u64, prog: &mut u64| {
        sh.bytes_done.fetch_add(n, Ordering::Relaxed);
        if big {
            sh.big_done.fetch_add(n, Ordering::Relaxed);
            *prog += n;
        }
    };

    if fast && job.size >= PIPE_MIN {
        // Reader thread fills aligned buffers while this thread writes the previous ones.
        let (full_tx, full_rx) = mpsc::sync_channel::<io::Result<(AlignedBuf, usize)>>(3);
        let (free_tx, free_rx) = mpsc::channel::<AlignedBuf>();
        for _ in 0..4 {
            let _ = free_tx.send(AlignedBuf::new(block));
        }
        let cancel_flag = &sh.cancel;
        thread::scope(|s| -> io::Result<()> {
            s.spawn(move || {
                loop {
                    let Ok(mut b) = free_rx.recv() else { break };
                    if cancel_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    match read_full(&mut input, b.as_mut_slice(), direct_r) {
                        Err(e) => {
                            let _ = full_tx.send(Err(e));
                            break;
                        }
                        Ok(0) => break,
                        Ok(n) => {
                            if full_tx.send(Ok((b, n))).is_err() {
                                break;
                            }
                        }
                    }
                }
            });
            while let Ok(msg) = full_rx.recv() {
                if !wait_if_paused(sh) {
                    return Err(cancelled());
                }
                let (mut b, n) = msg?;
                write_block(&mut out, &mut b, n, direct_w, &mut padded)?;
                if verify {
                    hash = hash_update(hash, &b.as_slice()[..n]);
                }
                report(n as u64, prog);
                let _ = free_tx.send(b);
            }
            Ok(())
        })?;
    } else {
        if buf.len() != block {
            *buf = AlignedBuf::new(block);
        }
        // Ask for no more than the file can hold. A tiny file read into a 16 MB request makes
        // Windows set up the whole 16 MB buffer for every single call, which is very slow.
        let want = if big { block } else { ((job.size as usize).saturating_add(1)).div_ceil(ALIGN) * ALIGN }.clamp(ALIGN, block);
        loop {
            if !wait_if_paused(sh) {
                return Err(cancelled());
            }
            let n = read_full(&mut input, &mut buf.as_mut_slice()[..want], direct_r)?;
            if n == 0 {
                break;
            }
            write_block(&mut out, buf, n, direct_w, &mut padded)?;
            if verify {
                hash = hash_update(hash, &buf.as_slice()[..n]);
            }
            report(n as u64, prog);
            if n < want {
                break;
            }
        }
    }

    if padded || (opts.inplace && old_len > job.size) {
        out.set_len(job.size)?; // drop direct-I/O padding, or the tail of a longer old file
    }
    if let Some(t) = job.mtime {
        let _ = out.set_modified(t);
    }

    if verify {
        out.sync_all()?; // push everything to the device before reading it back
        drop(out);
        // Direct read: the data comes from the drive itself, not from the Windows cache.
        let (mut check, direct_c) = open_read_pref(&job.dst, true)?;
        let mut h2 = HASH_SEED;
        let mut total = 0u64;
        loop {
            if !wait_if_paused(sh) {
                return Err(cancelled());
            }
            let n = read_full(&mut check, buf.as_mut_slice(), direct_c)?;
            if n == 0 {
                break;
            }
            h2 = hash_update(h2, &buf.as_slice()[..n]);
            total += n as u64;
            sh.verify_done.fetch_add(n as u64, Ordering::Relaxed);
            if big {
                sh.big_done.fetch_add(n as u64, Ordering::Relaxed);
                *prog += n as u64;
            }
            if n < buf.len() {
                break;
            }
        }
        if h2 != hash || total != job.size {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "verification failed (data read back from the drive differs)"));
        }
    }
    Ok(())
}

// ---- pack mode --------------------------------------------------------------

fn zip_name(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

/// Files up to this size are read whole by reader threads; larger ones are streamed.
const PACK_MEM_MAX: u64 = 8 * 1024 * 1024;

fn run_pack(jobs: Vec<Job>, dirs: Vec<PathBuf>, dest_root: &Path, src: &Path, total: u64, opts: &Options, sh: &Arc<Shared>) {
    let sh = sh.clone();
    sh.big_total.store(total, Ordering::Relaxed);
    sh.small_total.store(0, Ordering::Relaxed);
    sh.threads_used.store(opts.threads.clamp(1, 64), Ordering::Relaxed);
    sh.set_phase(Phase::Copying);

    // A folder keeps its full name (it may contain dots); a single file loses its extension.
    let base = if src.is_dir() { src.file_name() } else { src.file_stem() }.unwrap_or_default().to_string_lossy().into_owned();
    let mut final_path = dest_root.join(format!("{base}.zip"));
    let mut n = 2;
    while final_path.exists() {
        final_path = dest_root.join(format!("{base} ({n}).zip"));
        n += 1;
    }
    *sh.result.lock().unwrap() = Some(final_path.clone());
    let part = final_path.with_extension("zip.part");
    sh.log(LogKind::Info, format!("Packing {} files into one archive (stored, no compression): {}", jobs.len(), final_path.file_name().unwrap_or_default().to_string_lossy()));

    let result = pack_into(&part, jobs, dirs, dest_root, opts, &sh);
    match result {
        Ok(entries) if !sh.cancel.load(Ordering::Relaxed) => {
            if let Err(e) = fs::rename(&part, &final_path) {
                sh.log(LogKind::Error, format!("Could not finish the archive: {e}"));
                let _ = fs::remove_file(&part);
                sh.set_phase(Phase::Failed);
                return;
            }
            let size = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
            let errs = sh.errors.load(Ordering::Relaxed);
            sh.log(if errs == 0 { LogKind::Ok } else { LogKind::Warn }, format!("Finished: {entries} entries, {}, {errs} errors, {:.1}s", human_bytes(size), sh.started.elapsed().as_secs_f64()));
            sh.set_phase(Phase::Finished);
        }
        Ok(_) => {
            let _ = fs::remove_file(&part);
            sh.log(LogKind::Warn, "Transfer cancelled");
            sh.set_phase(Phase::Cancelled);
        }
        Err(e) => {
            let _ = fs::remove_file(&part);
            if sh.cancel.load(Ordering::Relaxed) {
                sh.set_phase(Phase::Cancelled);
            } else {
                sh.log(LogKind::Error, format!("Packing failed: {e}"));
                sh.set_phase(Phase::Failed);
            }
        }
    }
}

fn pack_into(part: &Path, jobs: Vec<Job>, dirs: Vec<PathBuf>, dest_root: &Path, opts: &Options, sh: &Arc<Shared>) -> io::Result<usize> {
    let (file, direct_w) = open_write_pref(part, opts.unbuffered, true)?;
    let block = opts.block_mb.clamp(1, 64) * 1024 * 1024;
    let mut zip = ZipOut::new(DirectWriter::new(file, block, direct_w));

    for d in &dirs {
        let name = format!("{}/", zip_name(d, dest_root));
        let o = zip.begin(&name, None, 0)?;
        zip.end(o)?;
    }

    let (small, big): (Vec<Job>, Vec<Job>) = jobs.into_iter().partition(|j| j.size <= PACK_MEM_MAX);
    let done_entry = |job: &Job, len: u64| {
        sh.files_done.fetch_add(1, Ordering::Relaxed);
        let mut r = sh.recent.lock().unwrap();
        r.push_front((job.dst.file_name().unwrap_or_default().to_string_lossy().into_owned(), len));
        r.truncate(60);
    };

    // Small files: reader threads load them, this thread appends them to the archive.
    let readers = (opts.threads * 2).clamp(4, 24);
    let next = AtomicUsize::new(0);
    let (tx, rx) = mpsc::sync_channel::<(usize, io::Result<Vec<u8>>)>(48);
    let mut write_err: Option<io::Error> = None;
    thread::scope(|s| {
        for _ in 0..readers {
            let tx = tx.clone();
            let (small, next, cancel) = (&small, &next, &sh.cancel);
            s.spawn(move || loop {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(j) = small.get(i) else { break };
                if tx.send((i, fs::read(&j.src))).is_err() {
                    break;
                }
            });
        }
        drop(tx);
        for (i, data) in rx {
            if !wait_if_paused(sh) {
                break;
            }
            let job = &small[i];
            match data {
                Ok(bytes) => {
                    let r = (|| -> io::Result<()> {
                        let mut o = zip.begin(&zip_name(&job.dst, dest_root), job.mtime, bytes.len() as u64)?;
                        zip.write(&mut o, &bytes)?;
                        zip.end(o)
                    })();
                    if let Err(e) = r {
                        write_err = Some(e);
                        break;
                    }
                    let n = bytes.len() as u64;
                    sh.bytes_done.fetch_add(n, Ordering::Relaxed);
                    sh.big_done.fetch_add(n, Ordering::Relaxed);
                    done_entry(job, n);
                }
                Err(e) => {
                    sh.errors.fetch_add(1, Ordering::Relaxed);
                    sh.files_done.fetch_add(1, Ordering::Relaxed);
                    sh.big_done.fetch_add(job.size, Ordering::Relaxed);
                    sh.log(LogKind::Error, format!("{}: {e}", job.src.display()));
                }
            }
        }
    });
    if let Some(e) = write_err {
        return Err(e);
    }

    // Big files: streamed with direct reads on a helper thread while this thread writes.
    for job in &big {
        if sh.cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let (mut input, direct_r) = match open_read_pref(&job.src, opts.unbuffered) {
            Ok(x) => x,
            Err(e) => {
                sh.errors.fetch_add(1, Ordering::Relaxed);
                sh.files_done.fetch_add(1, Ordering::Relaxed);
                sh.big_done.fetch_add(job.size, Ordering::Relaxed);
                sh.log(LogKind::Error, format!("{}: {e}", job.src.display()));
                continue;
            }
        };
        let mut o = zip.begin(&zip_name(&job.dst, dest_root), job.mtime, job.size)?;
        let (full_tx, full_rx) = mpsc::sync_channel::<io::Result<(AlignedBuf, usize)>>(3);
        let (free_tx, free_rx) = mpsc::channel::<AlignedBuf>();
        for _ in 0..4 {
            let _ = free_tx.send(AlignedBuf::new(block));
        }
        let cancel_flag = &sh.cancel;
        thread::scope(|s| -> io::Result<()> {
            s.spawn(move || loop {
                let Ok(mut b) = free_rx.recv() else { break };
                if cancel_flag.load(Ordering::Relaxed) {
                    break;
                }
                match read_full(&mut input, b.as_mut_slice(), direct_r) {
                    Err(e) => {
                        let _ = full_tx.send(Err(e));
                        break;
                    }
                    Ok(0) => break,
                    Ok(n) => {
                        if full_tx.send(Ok((b, n))).is_err() {
                            break;
                        }
                    }
                }
            });
            while let Ok(msg) = full_rx.recv() {
                if !wait_if_paused(sh) {
                    return Err(cancelled());
                }
                let (b, n) = msg?;
                zip.write(&mut o, &b.as_slice()[..n])?;
                sh.bytes_done.fetch_add(n as u64, Ordering::Relaxed);
                sh.big_done.fetch_add(n as u64, Ordering::Relaxed);
                let _ = free_tx.send(b);
            }
            Ok(())
        })?;
        zip.end(o)?;
        done_entry(job, job.size);
    }

    let entries = zip.entries();
    let dw = zip.finish()?;
    dw.finish()?; // aligned tail, truncate to real length, flush to the device
    Ok(entries)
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

    fn pseudo(n: usize, seed: u32) -> Vec<u8> {
        (0..n as u32).map(|i| (i.wrapping_add(seed).wrapping_mul(2654435761) >> 13) as u8).collect()
    }

    fn run_case(tag: &str, mode: Mode, unbuffered: bool, fast_small: bool, lanes: bool, threads: usize) {
        let base = std::env::temp_dir().join(format!("rustdrive-test-{tag}"));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(src.join("sub/deep")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), b"hello").unwrap();
        fs::write(src.join("empty.bin"), b"").unwrap();
        for i in 0..40usize {
            fs::write(src.join("sub").join(format!("f{i}.bin")), pseudo(10_000 + i * 7, i as u32)).unwrap();
        }
        // sizes chosen to hit: not sector aligned, mid-size loop path, pipelined path
        let mid = pseudo(6 * 1024 * 1024 + 777, 1);
        let big = pseudo(40_000_123, 2);
        let exact = pseudo(8 * 1024 * 1024, 3); // exact multiple of the sector size
        fs::write(src.join("sub/mid.bin"), &mid).unwrap();
        fs::write(src.join("sub/deep/big.bin"), &big).unwrap();
        fs::write(src.join("exact.bin"), &exact).unwrap();

        let sh = Shared::new();
        let opts = Options { mode, threads, block_mb: 4, skip_unchanged: true, unbuffered, fast_small, lanes, presize_small: true, inplace: false };
        run(src.clone(), dst.clone(), None, opts.clone(), sh.clone());
        let log: Vec<String> = sh.log.lock().unwrap().iter().map(|l| l.text.clone()).collect();
        assert_eq!(sh.phase(), Phase::Finished, "{tag}: {log:?}");
        assert_eq!(sh.errors.load(Ordering::Relaxed), 0, "{tag}: {log:?}");
        assert_eq!(fs::read(dst.join("src/sub/deep/big.bin")).unwrap(), big, "{tag} big");
        assert_eq!(fs::read(dst.join("src/sub/mid.bin")).unwrap(), mid, "{tag} mid");
        assert_eq!(fs::read(dst.join("src/exact.bin")).unwrap(), exact, "{tag} exact");
        assert_eq!(fs::read(dst.join("src/a.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(dst.join("src/sub/f7.bin")).unwrap(), pseudo(10_000 + 7 * 7, 7));
        assert_eq!(fs::metadata(dst.join("src/empty.bin")).unwrap().len(), 0);
        assert_eq!(sh.files_done.load(Ordering::Relaxed), 45);
        assert!((sh.fraction() - 1.0).abs() < 1e-4, "{tag}: fraction {}", sh.fraction());
        // work model must end exactly complete
        assert_eq!(sh.big_done.load(Ordering::Relaxed), sh.big_total.load(Ordering::Relaxed), "{tag}: big work");
        assert_eq!(sh.small_done.load(Ordering::Relaxed), sh.small_total.load(Ordering::Relaxed), "{tag}: small work");

        // second run: everything skipped
        let sh2 = Shared::new();
        run(src, dst, None, opts, sh2.clone());
        assert_eq!(sh2.skipped.load(Ordering::Relaxed), 45, "{tag} skip");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn fast_all_tricks() { run_case("fast-all", Mode::Fast, true, true, true, 6); }
    #[test]
    fn fast_buffered() { run_case("fast-buffered", Mode::Fast, false, false, false, 4); }
    #[test]
    fn fast_two_threads() { run_case("fast-2", Mode::Fast, true, true, true, 2); }
    #[test]
    fn fast_single_thread() { run_case("fast-1", Mode::Fast, true, true, true, 1); }
    #[test]
    fn standard() { run_case("standard", Mode::Standard, true, true, true, 8); }
    #[test]
    fn verify_direct() { run_case("verify-direct", Mode::Verify, true, true, true, 6); }
    #[test]
    fn verify_buffered() { run_case("verify-buffered", Mode::Verify, false, false, false, 3); }

    #[test]
    fn inplace_overwrite_truncates_longer_old_file() {
        let base = std::env::temp_dir().join("rustdrive-test-inplace");
        let _ = fs::remove_dir_all(&base);
        let src = base.join("s");
        let dst = base.join("d/s");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let new_small = pseudo(5_000, 9);
        let new_big = pseudo(5 * 1024 * 1024 + 123, 10);
        fs::write(src.join("small.bin"), &new_small).unwrap();
        fs::write(src.join("big.bin"), &new_big).unwrap();
        // existing destination files are LONGER and different
        fs::write(dst.join("small.bin"), pseudo(90_000, 1)).unwrap();
        fs::write(dst.join("big.bin"), pseudo(9 * 1024 * 1024, 2)).unwrap();
        for native in [false, true] {
            let opts = Options { mode: Mode::Fast, threads: 4, block_mb: 4, skip_unchanged: false, unbuffered: true, fast_small: native, lanes: true, presize_small: false, inplace: true };
            run(src.clone(), base.join("d"), None, opts, Shared::new());
            assert_eq!(fs::read(dst.join("small.bin")).unwrap(), new_small, "native={native}");
            assert_eq!(fs::read(dst.join("big.bin")).unwrap(), new_big, "native={native}");
            // put longer garbage back for the second variant
            fs::write(dst.join("small.bin"), pseudo(90_000, 3)).unwrap();
            fs::write(dst.join("big.bin"), pseudo(9 * 1024 * 1024, 4)).unwrap();
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn creates_missing_target_folders() {
        let base = std::env::temp_dir().join("rustdrive-test-target-folder");
        let _ = fs::remove_dir_all(&base);
        let src = base.join("proj");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub/a.txt"), b"alpha").unwrap();
        fs::write(base.join("single.txt"), b"one file").unwrap();
        let mk = |mode| Options { mode, threads: 2, block_mb: 4, skip_unchanged: true, unbuffered: true, fast_small: false, lanes: true, presize_small: false, inplace: true };
        // folder source, nested target that does not exist
        let t1 = base.join("out/games/2026");
        run(src.clone(), t1.clone(), None, mk(Mode::Fast), Shared::new());
        assert_eq!(fs::read(t1.join("proj/sub/a.txt")).unwrap(), b"alpha");
        // single file source
        let t2 = base.join("out/files/deep");
        run(base.join("single.txt"), t2.clone(), None, mk(Mode::Fast), Shared::new());
        assert_eq!(fs::read(t2.join("single.txt")).unwrap(), b"one file");
        // pack into a nested target that does not exist
        let t3 = base.join("out/archives/x");
        let sh = Shared::new();
        run(src.clone(), t3.clone(), None, mk(Mode::Pack), sh.clone());
        assert!(t3.join("proj.zip").exists(), "{:?}", sh.log.lock().unwrap().iter().map(|l| l.text.clone()).collect::<Vec<_>>());
        assert_eq!(sh.result.lock().unwrap().clone(), Some(t3.join("proj.zip")));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pack_mode_makes_a_valid_zip() {
        let base = std::env::temp_dir().join("rustdrive-test-pack");
        let _ = fs::remove_dir_all(&base);
        let src = base.join("proj");
        let dst = base.join("out");
        fs::create_dir_all(src.join("a/b")).unwrap();
        fs::create_dir_all(src.join("empty")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let mid = pseudo(3 * 1024 * 1024 + 5, 5);
        let big = pseudo(20 * 1024 * 1024 + 777, 6); // above the in-memory limit: streamed
        fs::write(src.join("a/x.txt"), b"hello zip").unwrap();
        fs::write(src.join("a/b/mid.bin"), &mid).unwrap();
        fs::write(src.join("big.bin"), &big).unwrap();
        fs::write(src.join("zero.dat"), b"").unwrap();
        for i in 0..200usize {
            fs::write(src.join("a").join(format!("s{i}.dat")), pseudo(1000 + i, i as u32)).unwrap();
        }
        let sh = Shared::new();
        let opts = Options { mode: Mode::Pack, threads: 4, block_mb: 4, skip_unchanged: true, unbuffered: true, fast_small: false, lanes: true, presize_small: false, inplace: true };
        run(src.clone(), dst.clone(), None, opts, sh.clone());
        let log: Vec<String> = sh.log.lock().unwrap().iter().map(|l| l.text.clone()).collect();
        assert_eq!(sh.phase(), Phase::Finished, "{log:?}");
        assert_eq!(sh.errors.load(Ordering::Relaxed), 0, "{log:?}");
        let zp = dst.join("proj.zip");
        assert!(zp.exists(), "{log:?}");
        assert!(!dst.join("proj.zip.part").exists());
        assert_eq!(sh.big_done.load(Ordering::Relaxed), sh.big_total.load(Ordering::Relaxed));
        let mut z = zip::ZipArchive::new(fs::File::open(&zp).unwrap()).unwrap();
        let read = |z: &mut zip::ZipArchive<fs::File>, n: &str| -> Vec<u8> {
            let mut f = z.by_name(n).unwrap_or_else(|_| panic!("missing {n}"));
            let mut v = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut v).unwrap();
            v
        };
        assert_eq!(read(&mut z, "proj/a/x.txt"), b"hello zip");
        assert_eq!(read(&mut z, "proj/a/b/mid.bin"), mid);
        assert_eq!(read(&mut z, "proj/big.bin"), big);
        assert_eq!(read(&mut z, "proj/zero.dat"), b"");
        assert_eq!(read(&mut z, "proj/a/s77.dat"), pseudo(1077, 77));
        assert!(z.by_name("proj/empty/").is_ok(), "empty folder is kept");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn verify_detects_corruption_in_source_change() {
        // A verify run must fail when what lands on disk differs; simulate by hashing mismatch path.
        let a = pseudo(1000, 1);
        let mut b = a.clone();
        b[500] ^= 1;
        assert_ne!(hash_update(HASH_SEED, &a), hash_update(HASH_SEED, &b));
    }

    /// Which per-file strategy is slow? `cargo test --profile fast micro_small -- --ignored --nocapture`
    /// (set RD_AB_SRC and RD_AB_DST).
    #[test]
    #[ignore]
    fn micro_small() {
        use std::os::windows::fs::OpenOptionsExt;
        let (Ok(srcp), Ok(dstp)) = (std::env::var("RD_AB_SRC"), std::env::var("RD_AB_DST")) else { return };
        let srcp = PathBuf::from(srcp);
        let files: Vec<PathBuf> = walkdir::WalkDir::new(&srcp)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file() && e.metadata().map(|m| m.len() < 65536).unwrap_or(false))
            .take(6000)
            .map(|e| e.path().to_path_buf())
            .collect();
        let files = Arc::new(files);
        let strategies: [&str; 6] = ["fs::copy (CopyFileEx)", "fs::read + fs::write", "open/read/write, nothing else", "  + set_modified", "  + SEQUENTIAL_SCAN flag", "  + both"];
        let order = [0usize, 1, 2, 3, 4, 5, 5, 4, 3, 2, 1, 0];
        for si in order {
            let root = PathBuf::from(&dstp).join(format!("m{si}"));
            let _ = fs::remove_dir_all(&root);
            for f in files.iter() {
                let rel = f.strip_prefix(&srcp).unwrap();
                fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            }
            let next = Arc::new(AtomicUsize::new(0));
            let t = Instant::now();
            let mut hs = Vec::new();
            for _ in 0..8 {
                let (files, next, srcp, root) = (files.clone(), next.clone(), srcp.clone(), root.clone());
                hs.push(thread::spawn(move || {
                    let mut buf = vec![0u8; 65536];
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(f) = files.get(i) else { break };
                        let dst = root.join(f.strip_prefix(&srcp).unwrap());
                        match si {
                            0 => {
                                fs::copy(f, &dst).unwrap();
                            }
                            1 => {
                                let d = fs::read(f).unwrap();
                                fs::write(&dst, d).unwrap();
                            }
                            _ => {
                                let seq = si == 4 || si == 5;
                                let mtime = si == 3 || si == 5;
                                let mut ro = OpenOptions::new();
                                ro.read(true);
                                let mut wo = OpenOptions::new();
                                wo.write(true).create(true).truncate(true);
                                if seq {
                                    ro.custom_flags(FILE_FLAG_SEQUENTIAL_SCAN);
                                    wo.custom_flags(FILE_FLAG_SEQUENTIAL_SCAN);
                                }
                                let mut i = ro.open(f).unwrap();
                                let md = i.metadata().unwrap();
                                let mut o = wo.open(&dst).unwrap();
                                let n = read_full(&mut i, &mut buf, false).unwrap();
                                o.write_all(&buf[..n]).unwrap();
                                if mtime {
                                    let _ = o.set_modified(md.modified().unwrap());
                                }
                            }
                        }
                    }
                }));
            }
            for h in hs {
                h.join().unwrap();
            }
            let secs = t.elapsed().as_secs_f64();
            println!("{:<34} {:>6.2}s  {:>6.0} files/s", strategies[si], secs, files.len() as f64 / secs);
            let _ = fs::remove_dir_all(&root);
        }
        let _ = fs::remove_dir(&dstp);
    }

    /// A/B timing of the speed tricks on real data. Run with:
    /// `cargo test --release ab_ -- --ignored --nocapture` (set RD_AB_SRC and RD_AB_DST).
    #[test]
    #[ignore]
    fn ab_tricks() {
        let (Ok(srcp), Ok(dstp)) = (std::env::var("RD_AB_SRC"), std::env::var("RD_AB_DST")) else { return };
        let variants: [(&str, Options); 6] = [
            ("baseline (buffered, no lanes, manual small)", Options { mode: Mode::Fast, threads: 8, block_mb: 16, skip_unchanged: false, unbuffered: false, fast_small: false, lanes: false, presize_small: true, inplace: false }),
            ("+ lanes", Options { mode: Mode::Fast, threads: 8, block_mb: 16, skip_unchanged: false, unbuffered: false, fast_small: false, lanes: true, presize_small: true, inplace: false }),
            ("+ native small-file copy", Options { mode: Mode::Fast, threads: 8, block_mb: 16, skip_unchanged: false, unbuffered: false, fast_small: true, lanes: false, presize_small: true, inplace: false }),
            ("+ direct I/O big files", Options { mode: Mode::Fast, threads: 8, block_mb: 16, skip_unchanged: false, unbuffered: true, fast_small: false, lanes: false, presize_small: true, inplace: false }),
            ("all tricks", Options { mode: Mode::Fast, threads: 8, block_mb: 16, skip_unchanged: false, unbuffered: true, fast_small: true, lanes: true, presize_small: true, inplace: false }),
            ("all tricks, 16 tasks", Options { mode: Mode::Fast, threads: 16, block_mb: 16, skip_unchanged: false, unbuffered: true, fast_small: true, lanes: true, presize_small: true, inplace: false }),
        ];
        // RD_AB_THREADS=4,8,16: compare thread counts with every trick on.
        let variants: Vec<(String, Options)> = match std::env::var("RD_AB_THREADS") {
            Ok(list) => list
                .split(',')
                .filter_map(|x| x.parse::<usize>().ok())
                .map(|t| (format!("all tricks, {t} tasks"), Options { mode: Mode::Fast, threads: t, block_mb: 16, skip_unchanged: false, unbuffered: true, fast_small: true, lanes: true, presize_small: true, inplace: false }))
                .collect(),
            Err(_) => variants.iter().map(|(n, o)| (n.to_string(), o.clone())).collect(),
        };
        // RD_AB_CUSTOM="threads,unbuffered,fast_small,lanes;..." with 0/1 flags (and a leading "name=").
        let variants: Vec<(String, Options)> = match std::env::var("RD_AB_CUSTOM") {
            Ok(spec) => spec
                .split(';')
                .filter_map(|v| {
                    let (name, f) = v.split_once('=')?;
                    let f: Vec<usize> = f.split(',').filter_map(|x| x.parse().ok()).collect();
                    if f.len() < 4 { return None; }
                    Some((name.to_string(), Options { mode: if f.get(6).copied().unwrap_or(0) == 3 { Mode::Pack } else { Mode::Fast }, threads: f[0], block_mb: 16, skip_unchanged: false, unbuffered: f[1] == 1, fast_small: f[2] == 1, lanes: f[3] == 1, presize_small: f.get(4).copied().unwrap_or(1) == 1, inplace: f.get(5).copied().unwrap_or(0) == 1 }))
                })
                .collect(),
            Err(_) => variants,
        };
        let order: Vec<usize> = std::env::var("RD_AB_ORDER").ok().map(|s| s.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or_else(|| (0..variants.len()).collect());
        for i in order {
            let (name, o) = &variants[i];
            let dst = PathBuf::from(&dstp).join(format!("v{i}"));
            let _ = fs::remove_dir_all(&dst);
            fs::create_dir_all(&dst).unwrap();
            if std::env::var("RD_AB_OVERWRITE").is_ok() {
                // untimed fresh copy first, so the timed run overwrites existing files
                run(PathBuf::from(&srcp), dst.clone(), None, o.clone(), Shared::new());
            }
            let sh = Shared::new();
            let t = Instant::now();
            run(PathBuf::from(&srcp), dst.clone(), None, o.clone(), sh.clone());
            let secs = t.elapsed().as_secs_f64();
            let bytes = sh.total_bytes.load(Ordering::Relaxed) as f64;
            println!("{name:<48} {secs:>6.2}s  {:>7.1} MB/s  errors={}", bytes / 1e6 / secs, sh.errors.load(Ordering::Relaxed));
            if std::env::var("RD_AB_KEEP").is_err() {
                let _ = fs::remove_dir_all(&dst);
            }
        }
        let _ = fs::remove_dir(&dstp);
    }
}
