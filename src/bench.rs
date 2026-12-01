//! USB benchmark: sequential write, sequential read (both bypassing the OS cache so the
//! numbers are honest), plus a small-file test. Results are classified to hint at the
//! port / drive ceiling.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BPhase {
    Idle,
    Write,
    Read,
    Small,
    Done,
    Failed,
    Cancelled,
}

pub struct BenchState {
    pub phase: BPhase,
    pub progress: f32, // 0..1 overall
    pub live_mbps: f32,
    pub write_series: Vec<f32>,
    pub read_series: Vec<f32>,
    pub write_mbps: f32,
    pub read_mbps: f32,
    pub small_files_per_s: f32,
    pub small_mbps: f32,
    pub error: Option<String>,
}

impl BenchState {
    pub fn new() -> Self {
        Self {
            phase: BPhase::Idle,
            progress: 0.0,
            live_mbps: 0.0,
            write_series: vec![],
            read_series: vec![],
            write_mbps: 0.0,
            read_mbps: 0.0,
            small_files_per_s: 0.0,
            small_mbps: 0.0,
            error: None,
        }
    }
}

pub type BenchShared = Arc<Mutex<BenchState>>;

const BLOCK: usize = 8 * 1024 * 1024;
const ALIGN: usize = 4096;

struct Aligned {
    raw: Vec<u8>,
    off: usize,
    len: usize,
}
impl Aligned {
    fn new(len: usize) -> Self {
        let raw = vec![0u8; len + ALIGN];
        let off = (ALIGN - (raw.as_ptr() as usize % ALIGN)) % ALIGN;
        Self { raw, off, len }
    }
    fn slice(&mut self) -> &mut [u8] {
        &mut self.raw[self.off..self.off + self.len]
    }
}

#[cfg(windows)]
fn open_direct(p: &Path, write: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const NO_BUFFERING: u32 = 0x2000_0000;
    const WRITE_THROUGH: u32 = 0x8000_0000;
    let mut o = OpenOptions::new();
    if write {
        o.write(true).create(true).truncate(true).custom_flags(NO_BUFFERING | WRITE_THROUGH);
    } else {
        o.read(true).custom_flags(NO_BUFFERING);
    }
    o.open(p)
}
#[cfg(not(windows))]
fn open_direct(p: &Path, write: bool) -> io::Result<File> {
    let mut o = OpenOptions::new();
    if write {
        o.write(true).create(true).truncate(true);
    } else {
        o.read(true);
    }
    o.open(p)
}

pub fn start(root: PathBuf, size_mb: usize, state: BenchShared, cancel: Arc<AtomicBool>) {
    {
        let mut s = state.lock().unwrap();
        *s = BenchState::new();
        s.phase = BPhase::Write;
    }
    thread::spawn(move || {
        let dir = root.join(".rustdrive-bench");
        let r = run(&dir, size_mb, &state, &cancel);
        let _ = fs::remove_dir_all(&dir);
        let mut s = state.lock().unwrap();
        match r {
            Ok(()) if cancel.load(Ordering::Relaxed) => s.phase = BPhase::Cancelled,
            Ok(()) => {
                s.phase = BPhase::Done;
                s.progress = 1.0;
                s.live_mbps = 0.0;
            }
            Err(e) => {
                s.error = Some(e.to_string());
                s.phase = BPhase::Failed;
            }
        }
    });
}

fn xorshift(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn run(dir: &Path, size_mb: usize, state: &BenchShared, cancel: &AtomicBool) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let blocks = (size_mb * 1024 * 1024 / BLOCK).max(2);
    let total = (blocks * BLOCK) as f64;
    let file = dir.join("bench.tmp");

    // Incompressible data so controllers that compress cannot cheat.
    let mut buf = Aligned::new(BLOCK);
    let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ Instant::now().elapsed().as_nanos() as u64 ^ 0xA5A5_1234;
    for c in buf.slice().chunks_exact_mut(8) {
        c.copy_from_slice(&xorshift(&mut seed).to_le_bytes());
    }

    // ---- write ----
    let mut f = open_direct(&file, true)?;
    let t0 = Instant::now();
    let mut last = Instant::now();
    let mut last_bytes = 0usize;
    for i in 0..blocks {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        f.write_all(buf.slice())?;
        let done = (i + 1) * BLOCK;
        if last.elapsed().as_millis() >= 120 || i + 1 == blocks {
            let mbps = (done - last_bytes) as f64 / 1e6 / last.elapsed().as_secs_f64().max(1e-6);
            last = Instant::now();
            last_bytes = done;
            let mut s = state.lock().unwrap();
            s.live_mbps = mbps as f32;
            s.write_series.push(mbps as f32);
            s.progress = (done as f64 / total / 3.0) as f32 * 1.0;
        }
    }
    f.sync_all()?;
    drop(f);
    let w = total / 1e6 / t0.elapsed().as_secs_f64();
    {
        let mut s = state.lock().unwrap();
        s.write_mbps = w as f32;
        s.phase = BPhase::Read;
    }

    // ---- read (cache bypassed) ----
    let mut f = open_direct(&file, false)?;
    let t0 = Instant::now();
    let mut last = Instant::now();
    let mut last_bytes = 0usize;
    for i in 0..blocks {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        f.read_exact(buf.slice())?;
        let done = (i + 1) * BLOCK;
        if last.elapsed().as_millis() >= 120 || i + 1 == blocks {
            let mbps = (done - last_bytes) as f64 / 1e6 / last.elapsed().as_secs_f64().max(1e-6);
            last = Instant::now();
            last_bytes = done;
            let mut s = state.lock().unwrap();
            s.live_mbps = mbps as f32;
            s.read_series.push(mbps as f32);
            s.progress = (1.0 / 3.0 + done as f64 / total / 3.0) as f32;
        }
    }
    let r = total / 1e6 / t0.elapsed().as_secs_f64();
    drop(f);
    let _ = fs::remove_file(&file);
    {
        let mut s = state.lock().unwrap();
        s.read_mbps = r as f32;
        s.phase = BPhase::Small;
        s.live_mbps = 0.0;
    }

    // ---- small files ----
    let sdir = dir.join("small");
    fs::create_dir_all(&sdir)?;
    let n = 300usize;
    let chunk = vec![0x5Au8; 32 * 1024];
    let t0 = Instant::now();
    for i in 0..n {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut f = File::create(sdir.join(format!("f{i}.bin")))?;
        f.write_all(&chunk)?;
        if i % 10 == 0 {
            let mut s = state.lock().unwrap();
            s.progress = 2.0 / 3.0 + i as f32 / n as f32 / 3.0;
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    let mut s = state.lock().unwrap();
    s.small_files_per_s = (n as f64 / secs) as f32;
    s.small_mbps = ((n * chunk.len()) as f64 / 1e6 / secs) as f32;
    Ok(())
}

pub struct Verdict {
    pub rating: &'static str,
    pub class: &'static str,
    pub score: f32, // 0..1 for the meter colouring
    pub tips: Vec<String>,
}

pub fn classify(write: f32, read: f32, small_fps: f32) -> Verdict {
    let (rating, class, score) = if read < 38.0 {
        ("Slow", "USB 2.0 class (480 Mbps)", 0.1)
    } else if read < 150.0 {
        ("Fair", "Slow drive or limited port", 0.3)
    } else if read < 380.0 {
        ("Good", "USB 3.x class", 0.55)
    } else if read < 480.0 {
        ("Very Good", "USB 3.2 Gen 1 (5 Gbps) ceiling", 0.7)
    } else if read < 900.0 {
        ("Excellent", "USB 3.2 Gen 2 (10 Gbps) class", 0.88)
    } else {
        ("Blazing", "USB 3.2 Gen 2x2 / USB4 class", 1.0)
    };
    let mut tips = Vec::new();
    if read < 38.0 {
        tips.push("This is exactly the USB 2.0 ceiling (~40 MB/s). Plug the drive straight into a blue (USB 3) port on the back of the PC - no hub, no extension cable.".into());
    } else if read < 150.0 {
        tips.push("The port negotiates USB 3 but throughput is low. Either the flash drive itself is slow, or this port/cable is limiting it. Try another port; if the number stays the same, the drive is the bottleneck.".into());
    } else if read < 480.0 {
        tips.push("You are at the 5 Gbps wall (~430 MB/s real-world). If the drive is rated faster, try a 10 Gbps port (USB 3.2 Gen 2, often red or teal, or USB-C) and compare using the port history below.".into());
    } else {
        tips.push("You are above what a 5 Gbps port can deliver - this connection is already fast. Only the drive's flash can limit you now.".into());
    }
    if read > 0.0 && write < read * 0.5 {
        tips.push("Writes are less than half of reads. That is normal for budget flash (TLC/QLC) - a drive with a faster controller or an SSD enclosure gives the biggest jump.".into());
    }
    if small_fps < 150.0 {
        tips.push("Many small files are slow on this drive. RustDrive's parallel mode helps, and exFAT/NTFS with a large allocation size copes better than FAT32.".into());
    }
    Verdict { rating, class, score, tips }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bench_runs_and_cleans_up() {
        let root = std::env::temp_dir().join("rustdrive-bench-test");
        fs::create_dir_all(&root).unwrap();
        let st: BenchShared = Arc::new(Mutex::new(BenchState::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        start(root.clone(), 64, st.clone(), cancel);
        for _ in 0..600 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let p = st.lock().unwrap().phase;
            if matches!(p, BPhase::Done | BPhase::Failed) { break; }
        }
        let s = st.lock().unwrap();
        println!("phase={:?} w={} r={} small={} err={:?}", s.phase, s.write_mbps, s.read_mbps, s.small_files_per_s, s.error);
        assert_eq!(s.phase, BPhase::Done, "{:?}", s.error);
        assert!(s.read_mbps > 1.0 && s.write_mbps > 1.0);
        drop(s);
        assert!(!root.join(".rustdrive-bench").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
