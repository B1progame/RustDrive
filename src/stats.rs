//! Live system statistics, sampled once per second on a background thread.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use sysinfo::{DiskRefreshKind, Disks, System};

pub const HIST: usize = 90;

#[derive(Clone, Default)]
pub struct DiskStat {
    pub mount: String,
    pub label: String,
    pub removable: bool,
    pub read_mbps: f32,
    pub write_mbps: f32,
    pub read_hist: Vec<f32>,
    pub write_hist: Vec<f32>,
}

#[derive(Default)]
pub struct Stats {
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub cpu_hist: Vec<f32>,
    pub mem_hist: Vec<f32>,
    pub disks: Vec<DiskStat>,
    pub samples: u64,
}

fn push(v: &mut Vec<f32>, x: f32) {
    v.push(x);
    if v.len() > HIST {
        v.remove(0);
    }
}

pub fn spawn() -> Arc<Mutex<Stats>> {
    let shared = Arc::new(Mutex::new(Stats::default()));
    let out = shared.clone();
    thread::spawn(move || {
        let Ok(mut sys) = System::new() else { return };
        let Ok(mut disks) = Disks::new_with_refreshed_list() else { return };
        let mut last = Instant::now();
        loop {
            thread::sleep(Duration::from_millis(1000));
            let dt = last.elapsed().as_secs_f32().max(0.2);
            last = Instant::now();
            sys.refresh_cpu_usage();
            sys.refresh_memory();
            disks.refresh_specifics(true, DiskRefreshKind::everything());

            let mut s = out.lock().unwrap();
            let first = s.samples == 0;
            s.samples += 1;
            s.cpu = sys.global_cpu_usage();
            s.mem_used = sys.used_memory();
            s.mem_total = sys.total_memory();
            let (c, m) = (s.cpu, if s.mem_total > 0 { s.mem_used as f32 / s.mem_total as f32 * 100.0 } else { 0.0 });
            push(&mut s.cpu_hist, c);
            push(&mut s.mem_hist, m);

            for d in disks.iter() {
                if d.total_space() == 0 {
                    continue;
                }
                let mount = d.mount_point().to_string_lossy().into_owned();
                let u = d.usage();
                let (r, w) = if first { (0.0, 0.0) } else { (u.read_bytes as f32 / 1e6 / dt, u.written_bytes as f32 / 1e6 / dt) };
                let idx = match s.disks.iter().position(|x| x.mount == mount) {
                    Some(i) => i,
                    None => {
                        s.disks.push(DiskStat {
                            mount: mount.clone(),
                            label: d.name().to_string_lossy().into_owned(),
                            removable: d.is_removable(),
                            ..Default::default()
                        });
                        s.disks.len() - 1
                    }
                };
                let e = &mut s.disks[idx];
                e.read_mbps = r;
                e.write_mbps = w;
                push(&mut e.read_hist, r);
                push(&mut e.write_hist, w);
            }
            let mounts: Vec<String> = disks.iter().map(|d| d.mount_point().to_string_lossy().into_owned()).collect();
            s.disks.retain(|d| mounts.contains(&d.mount));
        }
    });
    shared
}
