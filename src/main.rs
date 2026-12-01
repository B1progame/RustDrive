#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod aligned;
mod bench;
mod drives;
mod engine;
mod eta;
mod fx;
mod icons;
mod pack;
mod stats;
mod updater;

use bench::{BPhase, BenchShared, BenchState};
use drives::DriveInfo;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Id, Layout, Rect, RichText,
    Sense, Stroke, StrokeKind, Ui,
};
use engine::{human_bytes, LogKind, Mode, Options, Phase, Shared};
use eta::Eta;
use fx::*;
use icons::Icon;
use stats::Stats;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use updater::UpdateState;

#[derive(PartialEq, Clone, Copy)]
enum Page {
    Transfer,
    Benchmark,
    Stats,
    Devices,
    Settings,
    About,
}

struct Toast {
    text: String,
    color: Color32,
    t0: f64,
}

struct BenchRun {
    label: String,
    drive: String,
    write: f32,
    read: f32,
}

#[derive(Default)]
struct Cli {
    source: Option<String>,
    target: Option<String>,
    page: Option<String>,
    start: bool,
    bench: bool,
    no_skip: bool,
    mode: Option<String>,
    into: Option<String>,
    size: Option<(f32, f32)>,
    scale: Option<f32>,
}

fn parse_cli() -> Cli {
    let mut c = Cli::default();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--source" => c.source = it.next(),
            "--target" => c.target = it.next(),
            "--page" => c.page = it.next(),
            "--start" => c.start = true,
            "--bench" => c.bench = true,
            "--no-skip" => c.no_skip = true,
            "--mode" => c.mode = it.next(),
            "--into" => c.into = it.next(),
            "--size" => {
                c.size = it.next().and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                })
            }
            "--scale" => c.scale = it.next().and_then(|v| v.parse().ok()),
            _ => {}
        }
    }
    c
}

struct App {
    page: Page,
    page_t0: f64,
    logo: egui::TextureHandle,

    drives: Vec<DriveInfo>,
    watcher: drives::Watcher,
    drive_gen: u64,
    sel: Option<PathBuf>,

    source_text: String,
    /// Optional folder on the target drive, relative to its root (empty = the drive root).
    dest_dir: String,
    mode: Mode,
    threads: usize,
    block_mb: usize,
    skip_unchanged: bool,
    unbuffered: bool,
    show_opts: bool,

    job: Option<Arc<Shared>>,
    last_phase: Phase,
    active_secs: f64,
    speed: f32,
    peak: f32,
    hist: Vec<f32>,
    finish_t: Option<f64>,
    tip_shown: bool,
    eta: Eta,
    frac_est: f32,
    /// Cached "Saves to" preview. Filesystem checks happen only when idle and an input changed.
    planned: Option<(String, Option<String>)>,
    planned_key: String,
    planned_shared: Arc<Mutex<Option<(String, Option<(String, Option<String>)>)>>>,
    planned_busy: Arc<std::sync::atomic::AtomicBool>,
    log_tab: usize,
    dest_shown: Option<PathBuf>,
    session_bytes: u64,
    session_files: u64,
    session_transfers: u32,

    bench: BenchShared,
    bench_cancel: Arc<std::sync::atomic::AtomicBool>,
    bench_size: usize,
    bench_record: bool,
    bench_drive: Option<PathBuf>,
    port_label: String,
    runs: Vec<BenchRun>,
    gauge: f32,

    stats: Arc<Mutex<Stats>>,
    stats_drive: Option<String>,
    extra_drive: Option<DriveInfo>,
    cli_target_ok: bool,

    upd: updater::Shared,
    auto_update: bool,
    auto_download: bool,
    fail_seen: bool,
    next_update_check: f64,

    cli: Cli,
    toasts: Vec<Toast>,
}

fn load_logo_rgba() -> (Vec<u8>, [usize; 2]) {
    let img = image::load_from_memory(include_bytes!("../assets/logo.png")).expect("logo").to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    (img.into_raw(), size)
}

fn main() -> eframe::Result {
    let cli = parse_cli();
    let (win_w, win_h) = cli.size.unwrap_or((1320.0, 880.0));
    let (rgba, size) = load_logo_rgba();
    let icon = egui::IconData { rgba, width: size[0] as u32, height: size[1] as u32 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RustDrive")
            .with_inner_size([win_w, win_h])
            .with_min_inner_size([1000.0, 700.0])
            .with_decorations(false)
            .with_icon(Arc::new(icon)),
        ..Default::default()
    };
    eframe::run_native("RustDrive", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let regular = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf").ok();
    let semi = std::fs::read(r"C:\Windows\Fonts\seguisb.ttf").ok();
    let base: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(b) = regular {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(b)));
        fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "segoe".into());
    }
    let mut semi_list = base.clone();
    if let Some(b) = semi {
        fonts.font_data.insert("segoe-semi".into(), Arc::new(FontData::from_owned(b)));
        semi_list.insert(0, "segoe-semi".into());
    } else if fonts.font_data.contains_key("segoe") {
        semi_list.insert(0, "segoe".into());
    }
    fonts.families.insert(FontFamily::Name("semibold".into()), semi_list);
    ctx.set_fonts(fonts);
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = &cc.egui_ctx;
        setup_fonts(ctx);
        let mut v = egui::Visuals::dark();
        v.panel_fill = Color32::TRANSPARENT;
        v.window_fill = SURF2;
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = alpha(ACCENT, 0.5);
        v.widgets.inactive.bg_fill = Color32::from_white_alpha(10);
        v.widgets.inactive.weak_bg_fill = Color32::from_white_alpha(10);
        v.widgets.hovered.bg_fill = Color32::from_white_alpha(20);
        v.widgets.hovered.weak_bg_fill = Color32::from_white_alpha(20);
        v.widgets.active.bg_fill = alpha(ACCENT, 0.5);
        v.extreme_bg_color = Color32::from_rgb(9, 11, 17);
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
            w.corner_radius = rr(R_CTRL);
        }
        ctx.set_visuals(v);
        ctx.global_style_mut(|s| {
            s.spacing.item_spacing = vec2(12.0, 12.0);
            s.spacing.slider_width = 180.0;
            s.spacing.interact_size.y = 30.0;
        });

        let (rgba, size) = load_logo_rgba();
        let logo = ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied(size, &rgba), egui::TextureOptions::LINEAR);

        updater::cleanup_old();
        let cli = parse_cli();
        if let Some(sc) = cli.scale {
            ctx.set_pixels_per_point(sc);
        }
        let get = |k: &str| cc.storage.and_then(|s| s.get_string(k));
        let mut drives = drives::list();
        // An explicit --target is honoured exactly or not at all: it must never fall back to
        // "the first USB drive", because --start would then write to a drive the caller never named.
        let mut sel = if cli.target.is_some() { None } else { drives.iter().find(|d| d.removable).map(|d| d.mount.clone()) };
        let mut extra_drive = None;
        if let Some(t) = &cli.target {
            if let Some(d) = drives.iter().find(|d| d.mount.to_string_lossy().eq_ignore_ascii_case(t)) {
                sel = Some(d.mount.clone());
            } else if std::path::Path::new(t).is_dir() {
                // A plain scratch folder as the target (for tests); never a removable drive.
                // Report the size of the volume the folder lives on.
                let parent = drives.iter().filter(|d| std::path::Path::new(t).starts_with(&d.mount)).max_by_key(|d| d.mount.as_os_str().len());
                let (total, free, fs) = parent.map(|d| (d.total, d.free, d.fs.clone())).unwrap_or((0, u64::MAX / 4, String::new()));
                let d = DriveInfo { mount: PathBuf::from(t), label: "Folder".into(), fs, total, free, removable: false, system: false };
                sel = Some(d.mount.clone());
                drives.push(d.clone());
                extra_drive = Some(d);
            }
        }
        let page = match cli.page.as_deref() {
            Some("benchmark") => Page::Benchmark,
            Some("stats") => Page::Stats,
            Some("devices") => Page::Devices,
            Some("settings") => Page::Settings,
            Some("about") => Page::About,
            _ => Page::Transfer,
        };
        let sel_ok = cli.target.is_some() && sel.is_some();
        Self {
            page,
            page_t0: -10.0,
            logo,
            drives,
            watcher: drives::spawn_watcher(),
            drive_gen: 0,
            sel: sel.clone(),
            source_text: cli.source.clone().or_else(|| get("source")).unwrap_or_default(),
            dest_dir: cli.into.clone().unwrap_or_else(|| if cli.target.is_some() { String::new() } else { get("destdir").unwrap_or_default() }),
            mode: match cli.mode.clone().or_else(|| get("mode")).as_deref() {
                Some("standard") => Mode::Standard,
                Some("verify") => Mode::Verify,
                Some("pack") => Mode::Pack,
                _ => Mode::Fast,
            },
            threads: get("threads").and_then(|s| s.parse().ok()).unwrap_or(8),
            block_mb: get("block").and_then(|s| s.parse().ok()).unwrap_or(16),
            skip_unchanged: !cli.no_skip && get("skip2").map(|s| s == "1").unwrap_or(true),
            unbuffered: get("unbuffered").map(|s| s == "1").unwrap_or(true),
            show_opts: false,
            job: None,
            last_phase: Phase::Idle,
            active_secs: 0.0,
            speed: 0.0,
            peak: 0.0,
            hist: vec![],
            finish_t: None,
            tip_shown: false,
            eta: Eta::Unknown,
            frac_est: 0.0,
            planned: None,
            planned_key: String::new(),
            planned_shared: Arc::new(Mutex::new(None)),
            planned_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            log_tab: 0,
            dest_shown: None,
            session_bytes: 0,
            session_files: 0,
            session_transfers: 0,
            bench: Arc::new(Mutex::new(BenchState::new())),
            bench_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            bench_size: 256,
            bench_record: false,
            bench_drive: sel,
            port_label: "Port 1".into(),
            runs: vec![],
            gauge: 0.0,
            stats: stats::spawn(),
            stats_drive: None,
            cli_target_ok: sel_ok,
            extra_drive,
            upd: updater::new_state(),
            auto_update: get("autoupdate").map(|s| s == "1").unwrap_or(true),
            auto_download: get("autodl").map(|s| s == "1").unwrap_or(true),
            fail_seen: false,
            next_update_check: 3.0,
            cli,
            toasts: vec![],
        }
    }

    fn toast(&mut self, t: f64, text: impl Into<String>, color: Color32) {
        self.toasts.push(Toast { text: text.into(), color, t0: t });
    }

    fn sel_drive(&self) -> Option<&DriveInfo> {
        self.sel.as_ref().and_then(|m| self.drives.iter().find(|d| &d.mount == m))
    }

    /// Whether the benchmarked drive is a removable (USB) drive. Port advice only applies then.
    fn bench_on_usb(&self) -> bool {
        self.bench_drive.as_ref().and_then(|m| self.drives.iter().find(|d| &d.mount == m)).map(|d| d.removable).unwrap_or(true)
    }

    /// The folder everything is saved into: the drive root plus the optional sub-folder.
    /// Only plain folder names are used, so `..` or another drive letter can never escape the drive.
    fn dest_root(&self, d: &DriveInfo) -> PathBuf {
        dest_root_for(&d.mount, &self.dest_dir)
    }

    /// A folder was picked or typed as a full path: select its drive and keep the part below it.
    fn set_dest_from_path(&mut self, p: PathBuf, t: f64) {
        let best = self.drives.iter().filter(|d| p.starts_with(&d.mount)).max_by_key(|d| d.mount.as_os_str().len()).cloned();
        match best {
            Some(d) => {
                let rel: Vec<String> = p.strip_prefix(&d.mount).unwrap_or(&p).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                self.dest_dir = rel.join("\\");
                self.sel = Some(d.mount.clone());
                self.bench_drive = Some(d.mount);
            }
            None => self.toast(t, "Choose a folder on one of the listed drives", AMBER),
        }
    }

    fn running(&self) -> bool {
        matches!(self.job.as_ref().map(|j| j.phase()), Some(Phase::Scanning | Phase::Copying))
    }
    fn bench_running(&self) -> bool {
        matches!(self.bench.lock().unwrap().phase, BPhase::Write | BPhase::Read | BPhase::Small)
    }

    fn goto(&mut self, p: Page, t: f64) {
        if self.page != p {
            self.page = p;
            self.page_t0 = t;
        }
    }

    fn start_transfer(&mut self, t: f64) {
        let src = PathBuf::from(self.source_text.trim().trim_matches('"'));
        if !src.exists() {
            self.toast(t, "Choose a source file or folder first", AMBER);
            return;
        }
        let Some(d) = self.sel_drive().cloned() else {
            self.toast(t, "No target drive selected", AMBER);
            return;
        };
        if src.starts_with(&d.mount) {
            self.toast(t, "Source is already on the target drive", AMBER);
            return;
        }
        let shared = Shared::new();
        let opts = Options::new(self.mode, self.threads, self.block_mb, self.skip_unchanged, self.unbuffered, !d.removable);
        let root = self.dest_root(&d);
        if root.starts_with(&src) {
            self.toast(t, "The target folder is inside the source folder", AMBER);
            return;
        }
        engine::start(src, root.clone(), Some(d.free), opts, shared.clone());
        self.job = Some(shared);
        self.last_phase = Phase::Scanning;
        self.active_secs = 0.0;
        self.speed = 0.0;
        self.peak = 0.0;
        self.hist.clear();
        self.finish_t = None;
        self.tip_shown = false;
        self.eta = Eta::Unknown;
        self.frac_est = 0.0;
        self.dest_shown = Some(root);
    }

    fn start_bench(&mut self, t: f64) {
        let Some(root) = self.bench_drive.clone().or_else(|| self.sel.clone()) else {
            self.toast(t, "Select a drive to benchmark", AMBER);
            return;
        };
        if self.running() {
            self.toast(t, "Wait for the transfer to finish first", AMBER);
            return;
        }
        self.bench_cancel.store(false, Ordering::Relaxed);
        self.bench_record = true;
        self.gauge = 0.0;
        bench::start(root, self.bench_size, self.bench.clone(), self.bench_cancel.clone());
    }

    /// Per-frame bookkeeping (before drawing).
    fn tick(&mut self, ctx: &egui::Context) {
        let t = ctx.input(|i| i.time);
        let dt = ctx.input(|i| i.stable_dt).min(0.1) as f64;

        // scripted start (command line)
        if t > 1.2 {
            if self.cli.start {
                self.cli.start = false;
                if self.cli_target_ok {
                    self.start_transfer(t);
                } else {
                    self.toast(t, "--start needs a --target that matches a drive or folder", AMBER);
                }
            }
            if self.cli.bench {
                self.cli.bench = false;
                if self.cli_target_ok {
                    self.start_bench(t);
                } else {
                    self.toast(t, "--bench needs a --target that matches a drive or folder", AMBER);
                }
            }
        }

        // update checks
        let failed = matches!(*self.upd.lock().unwrap(), UpdateState::Failed(_));
        if failed && !self.fail_seen {
            self.fail_seen = true;
            self.next_update_check = t + 15.0 * 60.0; // try again in 15 minutes instead of 6 hours
        } else if !failed {
            self.fail_seen = false;
        }
        if self.auto_update && t >= self.next_update_check {
            self.next_update_check = t + 6.0 * 3600.0;
            updater::check(self.upd.clone(), self.auto_download);
        }

        // hot-plug detection
        let (generation, new) = self.watcher.snapshot();
        if generation != self.drive_gen {
            let first = self.drive_gen == 0;
            self.drive_gen = generation;
            if !first {
                for d in &new {
                    if d.removable && !self.drives.iter().any(|o| o.mount == d.mount) {
                        self.toast(t, format!("USB drive connected: {}", d.title()), GREEN);
                        if !self.running() {
                            self.sel = Some(d.mount.clone());
                            self.bench_drive = Some(d.mount.clone());
                        }
                    }
                }
                let removed: Vec<String> = self.drives.iter().filter(|d| d.removable && !new.iter().any(|n| n.mount == d.mount)).map(|d| format!("{} was removed", d.title())).collect();
                for m in removed {
                    self.toast(t, m, AMBER);
                }
            }
            self.drives = new;
            if let Some(d) = &self.extra_drive {
                self.drives.push(d.clone());
            }
            if self.sel.as_ref().map(|m| !self.drives.iter().any(|d| &d.mount == m)).unwrap_or(true) {
                self.sel = self.drives.iter().find(|d| d.removable).map(|d| d.mount.clone());
            }
            if self.bench_drive.as_ref().map(|m| !self.drives.iter().any(|d| &d.mount == m)).unwrap_or(true) {
                self.bench_drive = self.sel.clone();
            }
        }

        // dropped files
        let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(p) = dropped {
            self.source_text = p.to_string_lossy().into_owned();
            self.goto(Page::Transfer, t);
            self.toast(t, "Source set from dropped item", ACCENT);
        }

        // "Saves to" preview: filesystem checks run only while idle, and only when an input changed.
        if !self.running() {
            let key = format!("{}|{}|{:?}|{:?}", self.source_text, self.dest_dir, self.sel, self.mode);
            if let Some((k, res)) = self.planned_shared.lock().unwrap().take() {
                if k == key {
                    self.planned = res;
                    self.planned_key = k;
                }
            }
            // The existence checks run on a worker thread: asking a slow or busy drive (or a dead
            // network path) can block for seconds, and that must never freeze the window.
            if key != self.planned_key && !self.planned_busy.load(Ordering::Relaxed) {
                self.planned_busy.store(true, Ordering::Relaxed);
                let (src, dd, mode) = (self.source_text.clone(), self.dest_dir.clone(), self.mode);
                let mount = self.sel_drive().map(|d| d.mount.clone());
                let (shared, busy) = (self.planned_shared.clone(), self.planned_busy.clone());
                std::thread::spawn(move || {
                    let res = mount.and_then(|m| compute_planned(&src, &dd, &m, mode));
                    *shared.lock().unwrap() = Some((key, res));
                    busy.store(false, Ordering::Relaxed);
                });
            }
        }

        // transfer progress: measured by the engine's own sampler thread, so the numbers stay right
        // even if the window is slow to redraw
        if let Some(job) = self.job.clone() {
            let ph = job.phase();
            let b = job.bytes_done.load(Ordering::Relaxed);
            self.speed = job.speed();
            self.peak = job.peak();
            self.active_secs = job.active_secs();
            self.frac_est = job.frac();
            self.eta = *job.eta.lock().unwrap();
            self.hist = job.hist.lock().unwrap().clone();
            if ph == Phase::Copying && !self.tip_shown && self.mode != Mode::Pack && job.small_total.load(Ordering::Relaxed) >= 3000 && self.sel_drive().map(|d| d.removable).unwrap_or(false) {
                self.tip_shown = true;
                self.toast(t, "Thousands of small files: Pack mode is usually much faster on USB", ACCENT);
            }
            if ph != self.last_phase {
                self.planned_key.clear(); // the result now exists: recompute the preview once
                match ph {
                    Phase::Finished => {
                        self.finish_t = Some(t);
                        let errs = job.errors.load(Ordering::Relaxed);
                        self.session_bytes += b;
                        self.session_files += job.files_done.load(Ordering::Relaxed).saturating_sub(job.skipped.load(Ordering::Relaxed));
                        self.session_transfers += 1;
                        let msg = if errs == 0 {
                            format!("Transfer complete - {} copied", human_bytes(job.total_bytes.load(Ordering::Relaxed)))
                        } else {
                            format!("Transfer finished with {errs} errors")
                        };
                        self.toast(t, msg, if errs == 0 { GREEN } else { AMBER });
                    }
                    Phase::Failed => self.toast(t, "Transfer failed - see the activity log", RED),
                    Phase::Cancelled => self.toast(t, "Transfer cancelled", AMBER),
                    _ => {}
                }
                self.last_phase = ph;
            }
        }

        // benchmark completion
        let (phase, live, rd, wr, err) = {
            let s = self.bench.lock().unwrap();
            (s.phase, s.live_mbps, s.read_mbps, s.write_mbps, s.error.clone())
        };
        let target = if matches!(phase, BPhase::Write | BPhase::Read) { live } else if phase == BPhase::Done { rd } else { 0.0 };
        self.gauge += (target - self.gauge) * (1.0 - (-dt as f32 * 7.0).exp());
        if self.bench_record {
            match phase {
                BPhase::Done => {
                    self.bench_record = false;
                    let drive = self.bench_drive.as_ref().map(|m| m.to_string_lossy().into_owned()).unwrap_or_default();
                    self.runs.push(BenchRun { label: self.port_label.clone(), drive, write: wr, read: rd });
                    self.toast(t, format!("Benchmark done: {rd:.0} MB/s read, {wr:.0} MB/s write"), GREEN);
                    let n = self.runs.len() + 1;
                    self.port_label = format!("Port {n}");
                }
                BPhase::Failed => {
                    self.bench_record = false;
                    self.toast(t, format!("Benchmark failed: {}", err.unwrap_or_default()), RED);
                }
                BPhase::Cancelled => self.bench_record = false,
                _ => {}
            }
        }
        self.toasts.retain(|x| t - x.t0 < 4.6);
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
        let busy = self.running() || self.bench_running() || !self.toasts.is_empty() || matches!(*self.upd.lock().unwrap(), UpdateState::Downloading(..));
        let live_page = self.page == Page::Stats;
        let ms = if busy { 16 } else if live_page { 100 } else { 250 };
        ctx.request_repaint_after(std::time::Duration::from_millis(ms));
    }

    fn save(&mut self, s: &mut dyn eframe::Storage) {
        if self.cli.source.is_none() {
            s.set_string("source", self.source_text.clone());
        }
        if self.cli.target.is_none() {
            s.set_string("destdir", self.dest_dir.clone());
        }
        if self.cli.mode.is_none() {
            s.set_string("mode", match self.mode { Mode::Fast => "fast", Mode::Standard => "standard", Mode::Verify => "verify", Mode::Pack => "pack" }.into());
        }
        s.set_string("threads", self.threads.to_string());
        s.set_string("block", self.block_mb.to_string());
        if !self.cli.no_skip {
            s.set_string("skip2", if self.skip_unchanged { "1" } else { "0" }.into());
        }
        s.set_string("unbuffered", if self.unbuffered { "1" } else { "0" }.into());
        s.set_string("autoupdate", if self.auto_update { "1" } else { "0" }.into());
        s.set_string("autodl", if self.auto_download { "1" } else { "0" }.into());
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let t = ctx.input(|i| i.time);
        let full = ui.max_rect();
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

        draw_background(ui.painter(), full);

        let side_w = 228.0;
        let title_h = 36.0;
        let status_h = 30.0;
        let side = Rect::from_min_max(full.min, pos2(full.left() + side_w, full.bottom() - status_h));
        let content = Rect::from_min_max(pos2(full.left() + side_w, full.top() + title_h), pos2(full.right(), full.bottom() - status_h));
        let status = Rect::from_min_max(pos2(full.left(), full.bottom() - status_h), full.max);

        self.draw_sidebar(ui, side, t);

        let avail = content.width() - 72.0;
        let w = avail.min(1180.0);
        let x0 = content.center().x - w / 2.0;
        let crect = Rect::from_min_max(pos2(x0, content.top() + 6.0), pos2(x0 + w, content.bottom()));
        let tt = ease_out(((t - self.page_t0) / 0.28) as f32);
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(crect).layout(Layout::top_down(Align::Min)));
        cui.set_opacity(tt);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut cui, |ui| {
            ui.add_space((1.0 - tt) * 14.0);
            ui.set_width(w - 14.0);
            self.update_banner(ui, t);
            match self.page {
                Page::Transfer => self.page_transfer(ui, t),
                Page::Benchmark => self.page_benchmark(ui, t),
                Page::Stats => self.page_stats(ui, t),
                Page::Devices => self.page_devices(ui, t),
                Page::Settings => self.page_settings(ui),
                Page::About => self.page_about(ui),
            }
            ui.add_space(24.0);
        });

        self.draw_status(ui, status);
        self.draw_titlebar(ui, full, title_h, maximized);
        if !maximized {
            resize_handles(ui, full);
        }
        self.draw_overlays(ui, full, t);
    }
}

// ---------------------------------------------------------------- shell

fn draw_background(p: &egui::Painter, r: Rect) {
    let mut m = egui::epaint::Mesh::default();
    let top = Color32::from_rgb(12, 15, 23);
    m.colored_vertex(r.left_top(), top);
    m.colored_vertex(r.right_top(), top);
    m.colored_vertex(r.right_bottom(), BG0);
    m.colored_vertex(r.left_bottom(), BG0);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(egui::Shape::mesh(m));
}

impl App {
    /// A newer release, and whether it is already downloaded and ready to install.
    fn update_available(&self) -> Option<(updater::Release, bool)> {
        match &*self.upd.lock().unwrap() {
            UpdateState::Available(r) => Some((r.clone(), false)),
            UpdateState::Ready(r, _) => Some((r.clone(), true)),
            _ => None,
        }
    }

    fn draw_sidebar(&mut self, ui: &mut Ui, r: Rect, t: f64) {
        let p = ui.painter().clone();
        p.rect_filled(r, 0.0, Color32::from_rgba_premultiplied(6, 8, 12, 150));
        p.line_segment([r.right_top(), r.right_bottom()], Stroke::new(1.0, Color32::from_white_alpha(14)));

        let lr = Rect::from_center_size(pos2(r.left() + 46.0, r.top() + 58.0), vec2(40.0, 40.0));
        p.image(self.logo.id(), lr, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        p.text(pos2(r.left() + 76.0, r.top() + 52.0), Align2::LEFT_CENTER, "RustDrive", bold_font(18.0), TEXT);
        p.text(pos2(r.left() + 77.0, r.top() + 71.0), Align2::LEFT_CENTER, "USB transfer & benchmark", FontId::proportional(10.5), MUTED);

        let groups: [(&str, Vec<(Page, Icon, &str)>); 2] = [
            ("WORKSPACE", vec![(Page::Transfer, Icon::Upload, "Transfer"), (Page::Benchmark, Icon::Gauge, "Benchmark"), (Page::Stats, Icon::Pulse, "Live Stats"), (Page::Devices, Icon::Usb, "Devices")]),
            ("APPLICATION", vec![(Page::Settings, Icon::Gear, "Settings"), (Page::About, Icon::Info, "About")]),
        ];
        let mut y = r.top() + 118.0;
        let mut n = 0;
        for (label, items) in groups.iter() {
            p.text(pos2(r.left() + 26.0, y), Align2::LEFT_CENTER, *label, FontId::proportional(10.0), MUTED);
            y += 16.0;
            for (page, ic, name) in items {
                let rect = Rect::from_min_size(pos2(r.left() + 12.0, y), vec2(r.width() - 24.0, 38.0));
                let resp = ui.interact(rect, Id::new(("nav", n)), Sense::click());
                let hov = ui.ctx().animate_bool_with_time(Id::new(("navh", n)), resp.hovered(), 0.12);
                let act = ui.ctx().animate_bool_with_time(Id::new(("nava", n)), *page == self.page, 0.2);
                p.rect_filled(rect, rr(R_CTRL), Color32::from_white_alpha((12.0 * act + 6.0 * hov * (1.0 - act)) as u8));
                let ic_col = lerp_c(lerp_c(MUTED, DIM, hov), ACCENT, act);
                let tx_col = lerp_c(lerp_c(DIM, TEXT, hov), Color32::WHITE, act);
                icons::draw(&p, *ic, pos2(rect.left() + 22.0, rect.center().y), 17.0, ic_col);
                p.text(pos2(rect.left() + 44.0, rect.center().y), Align2::LEFT_CENTER, *name, bold_font(13.5), tx_col);
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    self.goto(*page, t);
                }
                y += 42.0;
                n += 1;
            }
            y += 14.0;
        }

        // update / version footer
        let foot = Rect::from_min_size(pos2(r.left() + 12.0, r.bottom() - 58.0), vec2(r.width() - 24.0, 44.0));
        if let Some((rel, ready)) = self.update_available() {
            let resp = ui.interact(foot, Id::new("sidefoot"), Sense::click());
            p.rect_filled(foot, rr(R_CTRL), alpha(ACCENT, 0.14 + if resp.hovered() { 0.06 } else { 0.0 }));
            p.text(foot.left_center() + vec2(14.0, -8.0), Align2::LEFT_CENTER, if ready { "Update ready" } else { "Update available" }, bold_font(12.5), TEXT);
            p.text(foot.left_center() + vec2(14.0, 9.0), Align2::LEFT_CENTER, format!("Version {}", rel.version), FontId::proportional(11.0), DIM);
            if resp.clicked() {
                self.goto(Page::Settings, t);
            }
        } else {
            p.text(foot.left_center() + vec2(14.0, -8.0), Align2::LEFT_CENTER, format!("Version {}", updater::current_version()), FontId::proportional(11.5), DIM);
            let st = match &*self.upd.lock().unwrap() {
                UpdateState::Checking => "Checking for updates",
                UpdateState::UpToDate => "You are up to date",
                UpdateState::Failed(_) => "Update check failed",
                _ => "Built with Rust",
            };
            p.text(foot.left_center() + vec2(14.0, 9.0), Align2::LEFT_CENTER, st, FontId::proportional(10.5), MUTED);
        }
    }

    fn update_banner(&mut self, ui: &mut Ui, _t: f64) {
        let st = self.upd.lock().unwrap().clone();
        match st {
            UpdateState::Available(rel) => {
                ui.add_space(8.0);
                banner(ui, |ui| {
                    ui.horizontal(|ui| {
                        icons::icon(ui, Icon::Download, 18.0, ACCENT);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(bold(format!("RustDrive {} is available", rel.version), 14.0, TEXT));
                            ui.label(text(format!("You have {}. The update is verified before it is installed.", updater::current_version()), 12.0, DIM));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, Some(Icon::Download), "Update now", vec2(130.0, 34.0), true, !self.running()).clicked {
                                updater::install(self.upd.clone(), rel.clone());
                            }
                            if rel.page.starts_with("https://github.com/") && button(ui, None, "What's new", vec2(100.0, 34.0), false, true).clicked {
                                let _ = std::process::Command::new("explorer").arg(&rel.page).spawn();
                            }
                        });
                    });
                });
            }
            UpdateState::Downloading(rel, p) => {
                ui.add_space(8.0);
                banner(ui, |ui| {
                    ui.label(bold(format!("Downloading RustDrive {}", rel.version), 14.0, TEXT));
                    progress_bar(ui, ui.available_width(), 6.0, p, true, ui.input(|i| i.time));
                    ui.label(text(format!("{:.0}%  -  you can keep working; the download is verified before it is used", p * 100.0), 12.0, DIM));
                });
            }
            UpdateState::Ready(rel, path) => {
                ui.add_space(8.0);
                banner(ui, |ui| {
                    ui.horizontal(|ui| {
                        icons::icon(ui, Icon::Check, 18.0, GREEN);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(bold(format!("RustDrive {} is ready to install", rel.version), 14.0, TEXT));
                            let busy = self.running() || self.bench_running();
                            ui.label(text(if busy { "Downloaded and verified. Finish the current job, then restart to update.".to_string() } else { format!("You have {}. Downloaded and verified; RustDrive restarts for a few seconds.", updater::current_version()) }, 12.0, DIM));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let busy = self.running() || self.bench_running();
                            if button(ui, Some(Icon::Refresh), "Restart & update", vec2(170.0, 34.0), true, !busy).clicked {
                                updater::apply(self.upd.clone(), rel.clone(), path.clone());
                            }
                            if rel.page.starts_with("https://github.com/") && button(ui, None, "What's new", vec2(100.0, 34.0), false, true).clicked {
                                let _ = std::process::Command::new("explorer").arg(&rel.page).spawn();
                            }
                        });
                    });
                });
            }
            _ => {}
        }
    }

    fn draw_titlebar(&mut self, ui: &mut Ui, full: Rect, h: f32, maximized: bool) {
        let ctx = ui.ctx().clone();
        let bar = Rect::from_min_size(full.min, vec2(full.width(), h));
        let drag = ui.interact(bar, Id::new("titledrag"), Sense::click_and_drag());
        if drag.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
        let p = ui.painter().clone();
        let bw = 46.0;
        for (i, kind) in ["min", "max", "close"].iter().enumerate() {
            let r = Rect::from_min_size(pos2(full.right() - bw * (3 - i) as f32, full.top()), vec2(bw, 32.0));
            let resp = ui.interact(r, Id::new(("wb", i)), Sense::click());
            let hov = ctx.animate_bool_with_time(Id::new(("wbh", i)), resp.hovered(), 0.1);
            let hc = if *kind == "close" { RED } else { Color32::WHITE };
            p.rect_filled(r, rr(0.0), alpha(hc, 0.2 * hov));
            let c = r.center();
            let s = Stroke::new(1.3, lerp_c(DIM, Color32::WHITE, hov));
            match *kind {
                "min" => {
                    p.line_segment([c + vec2(-5.0, 0.0), c + vec2(5.0, 0.0)], s);
                }
                "max" => {
                    if maximized {
                        p.rect_stroke(Rect::from_center_size(c + vec2(1.5, -1.5), vec2(8.0, 8.0)), rr(1.0), s, StrokeKind::Middle);
                        p.rect_stroke(Rect::from_center_size(c + vec2(-1.5, 1.5), vec2(8.0, 8.0)), rr(1.0), s, StrokeKind::Middle);
                    } else {
                        p.rect_stroke(Rect::from_center_size(c, vec2(10.0, 10.0)), rr(1.5), s, StrokeKind::Middle);
                    }
                }
                _ => {
                    p.line_segment([c + vec2(-5.0, -5.0), c + vec2(5.0, 5.0)], s);
                    p.line_segment([c + vec2(-5.0, 5.0), c + vec2(5.0, -5.0)], s);
                }
            }
            if resp.clicked() {
                ctx.send_viewport_cmd(match *kind {
                    "min" => egui::ViewportCommand::Minimized(true),
                    "max" => egui::ViewportCommand::Maximized(!maximized),
                    _ => egui::ViewportCommand::Close,
                });
            }
        }
    }

    fn draw_status(&mut self, ui: &mut Ui, r: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(r, 0.0, Color32::from_rgba_premultiplied(5, 7, 10, 160));
        p.line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, Color32::from_white_alpha(12)));
        let busy = self.running() || self.bench_running();
        let c = pos2(r.left() + 248.0, r.center().y);
        p.circle_filled(c, 3.5, if busy { ACCENT } else { GREEN });
        let st = if self.bench_running() { "Benchmarking" } else if self.running() { "Transferring" } else { "Ready" };
        p.text(c + vec2(12.0, 0.0), Align2::LEFT_CENTER, st, bold_font(11.5), TEXT);

        let (cpu, mem) = {
            let s = self.stats.lock().unwrap();
            (s.cpu, if s.mem_total > 0 { s.mem_used as f32 / s.mem_total as f32 * 100.0 } else { 0.0 })
        };
        let mut x = r.right() - 20.0;
        for (ic, s) in [(Icon::Ram, format!("RAM {mem:.0}%")), (Icon::Cpu, format!("CPU {cpu:.0}%"))] {
            let rect = p.text(pos2(x, r.center().y), Align2::RIGHT_CENTER, s, FontId::proportional(11.0), DIM);
            icons::draw(&p, ic, pos2(rect.left() - 12.0, r.center().y), 13.0, MUTED);
            x = rect.left() - 36.0;
        }
    }

    fn draw_overlays(&mut self, ui: &mut Ui, full: Rect, t: f64) {
        let ctx = ui.ctx().clone();
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::new("overlay")));
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let r = full.shrink(14.0);
            p.rect_filled(r, rr(18.0), alpha(BG0, 0.9));
            p.rect_stroke(r, rr(18.0), Stroke::new(2.0, ACCENT), StrokeKind::Inside);
            icons::draw(&p, Icon::Download, r.center() + vec2(0.0, -16.0), 52.0, TEXT);
            p.text(r.center() + vec2(0.0, 40.0), Align2::CENTER_CENTER, "Drop to set as copy source", bold_font(19.0), TEXT);
        }
        let mut y = full.top() + 44.0;
        for ts in &self.toasts {
            let age = (t - ts.t0) as f32;
            let slide = ease_out(age / 0.3);
            let fade = (1.0 - ((age - 4.0) / 0.6).clamp(0.0, 1.0)).max(0.0);
            let galley = p.layout_no_wrap(ts.text.clone(), bold_font(12.5), TEXT);
            let w = galley.size().x + 52.0;
            let x = full.right() - 20.0 - w + (1.0 - slide) * (w + 30.0);
            let r = Rect::from_min_size(pos2(x, y), vec2(w, 38.0));
            p.rect_filled(r, rr(R_CTRL), alpha(SURF2, 0.98 * fade));
            p.rect_stroke(r, rr(R_CTRL), Stroke::new(1.0, Color32::from_white_alpha((28.0 * fade) as u8)), StrokeKind::Inside);
            p.circle_filled(pos2(r.left() + 18.0, r.center().y), 3.5, alpha(ts.color, fade));
            p.text(pos2(r.left() + 32.0, r.center().y), Align2::LEFT_CENTER, &ts.text, bold_font(12.5), alpha(TEXT, fade));
            y += 46.0;
        }
    }
}

fn resize_handles(ui: &mut Ui, full: Rect) {
    use egui::viewport::ResizeDirection as D;
    let b = 6.0;
    let zones = [
        (Rect::from_min_max(full.left_top() + vec2(b, 0.0), pos2(full.right() - b, full.top() + 3.0)), D::North, egui::CursorIcon::ResizeVertical),
        (Rect::from_min_max(pos2(full.left() + b, full.bottom() - b), pos2(full.right() - b, full.bottom())), D::South, egui::CursorIcon::ResizeVertical),
        (Rect::from_min_max(pos2(full.left(), full.top() + b), pos2(full.left() + b, full.bottom() - b)), D::West, egui::CursorIcon::ResizeHorizontal),
        (Rect::from_min_max(pos2(full.right() - b, full.top() + b), pos2(full.right(), full.bottom() - b)), D::East, egui::CursorIcon::ResizeHorizontal),
        (Rect::from_min_size(full.left_top(), vec2(b, b)), D::NorthWest, egui::CursorIcon::ResizeNwSe),
        (Rect::from_min_size(pos2(full.right() - b, full.top()), vec2(b, b)), D::NorthEast, egui::CursorIcon::ResizeNeSw),
        (Rect::from_min_size(pos2(full.left(), full.bottom() - b), vec2(b, b)), D::SouthWest, egui::CursorIcon::ResizeNeSw),
        (Rect::from_min_size(pos2(full.right() - b, full.bottom() - b), vec2(b, b)), D::SouthEast, egui::CursorIcon::ResizeNwSe),
    ];
    for (i, (r, dir, cur)) in zones.into_iter().enumerate() {
        let resp = ui.interact(r, Id::new(("resize", i)), Sense::click_and_drag());
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(cur);
        }
        if resp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

// ---------------------------------------------------------------- helpers

fn fmt_dur(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

fn banner(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(alpha(ACCENT, 0.08))
        .stroke(Stroke::new(1.0, alpha(ACCENT, 0.35)))
        .corner_radius(rr(R_CARD))
        .inner_margin(egui::Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(4.0);
}

fn heading(ui: &mut Ui, title: &str, sub: &str, chip: Option<(&str, Color32)>) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(bold(title, 26.0, TEXT));
            ui.label(text(sub, 13.0, DIM));
        });
        if let Some((s, c)) = chip {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                draw_pill(ui, s, c);
            });
        }
    });
    ui.add_space(8.0);
}

fn section(ui: &mut Ui, ic: Icon, title: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 9.0;
        icons::icon(ui, ic, 16.0, DIM);
        ui.label(bold(title, 14.5, TEXT));
    });
}

fn caption(ui: &mut Ui, s: &str) {
    ui.label(text(s.to_uppercase(), 10.0, MUTED));
}

fn stat(ui: &mut Ui, w: f32, label: &str, value: &str, col: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 46.0), Sense::hover());
    let p = ui.painter();
    p.text(r.left_top() + vec2(0.0, 8.0), Align2::LEFT_CENTER, label, FontId::proportional(11.5), DIM);
    p.text(r.left_top() + vec2(0.0, 31.0), Align2::LEFT_CENTER, value, bold_font(19.0), col);
}

fn tile(ui: &mut Ui, w: f32, ic: Icon, value: &str, label: &str, col: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 62.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, rr(R_CTRL), Color32::from_white_alpha(7));
    p.rect_stroke(r, rr(R_CTRL), Stroke::new(1.0, Color32::from_white_alpha(14)), StrokeKind::Inside);
    icons::draw(p, ic, pos2(r.left() + 24.0, r.center().y), 17.0, col);
    p.text(pos2(r.left() + 46.0, r.center().y - 9.0), Align2::LEFT_CENTER, value, bold_font(15.0), TEXT);
    p.text(pos2(r.left() + 46.0, r.center().y + 11.0), Align2::LEFT_CENTER, label, FontId::proportional(11.0), DIM);
}

fn drive_combo(ui: &mut Ui, id: &str, drives: &[DriveInfo], sel: &mut Option<PathBuf>, width: f32) {
    let cur = sel.as_ref().and_then(|m| drives.iter().find(|d| &d.mount == m)).map(|d| format!("{}  -  {}", d.title(), human_bytes(d.total)));
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .selected_text(RichText::new(cur.unwrap_or_else(|| "No drive found".into())).size(13.5))
        .show_ui(ui, |ui| {
            for d in drives {
                let label = format!("{}  -  {}  -  {}{}", d.title(), human_bytes(d.total), d.fs, if d.system { "  (system)" } else { "" });
                ui.selectable_value(sel, Some(d.mount.clone()), label);
            }
        });
}

fn segmented(ui: &mut Ui, id: &str, items: &[(Icon, &str)], sel: usize, enabled: bool) -> Option<usize> {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 44.0), Sense::hover());
    let n = items.len() as f32;
    let seg = (r.width() - 8.0) / n;
    let x = ui.ctx().animate_value_with_time(Id::new((id, "x")), sel as f32 * seg, 0.2);
    let p = ui.painter().clone();
    p.rect_filled(r, rr(R_CARD - 2.0), Color32::from_white_alpha(7));
    p.rect_stroke(r, rr(R_CARD - 2.0), Stroke::new(1.0, Color32::from_white_alpha(16)), StrokeKind::Inside);
    let hl = Rect::from_min_size(pos2(r.left() + 4.0 + x, r.top() + 4.0), vec2(seg, r.height() - 8.0));
    p.rect_filled(hl, rr(R_CTRL), Color32::from_white_alpha(20));
    p.rect_stroke(hl, rr(R_CTRL), Stroke::new(1.0, Color32::from_white_alpha(30)), StrokeKind::Inside);
    let mut clicked = None;
    for (i, (ic, name)) in items.iter().enumerate() {
        let sr = Rect::from_min_size(pos2(r.left() + 4.0 + i as f32 * seg, r.top() + 4.0), vec2(seg, r.height() - 8.0));
        let resp = ui.interact(sr, Id::new((id, i)), if enabled { Sense::click() } else { Sense::hover() });
        let on = i == sel;
        let col = if on { Color32::WHITE } else if resp.hovered() && enabled { TEXT } else { DIM };
        let tw = p.layout_no_wrap((*name).to_string(), bold_font(13.5), col).size().x;
        let cx = sr.center().x - (tw + 26.0) / 2.0;
        icons::draw(&p, *ic, pos2(cx + 8.0, sr.center().y), 15.0, if on { ACCENT } else { col });
        p.text(pos2(cx + 26.0, sr.center().y), Align2::LEFT_CENTER, *name, bold_font(13.5), col);
        if resp.clicked() {
            clicked = Some(i);
        }
        if resp.hovered() && enabled {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    clicked
}

fn nice_max(v: f32) -> f32 {
    for m in [100.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0] {
        if v <= m * 0.97 {
            return m;
        }
    }
    4000.0
}

// ---------------------------------------------------------------- pages

impl App {
    fn target_chip(&self) -> Option<(&'static str, Color32)> {
        match self.sel_drive() {
            Some(d) if d.removable => Some(("USB drive connected", GREEN)),
            Some(_) => Some(("Fixed disk selected", AMBER)),
            None => Some(("No USB drive", MUTED)),
        }
    }

    fn page_transfer(&mut self, ui: &mut Ui, t: f64) {
        let chip = self.target_chip();
        heading(ui, "Transfer", "Copy files to your USB drive at the speed the hardware allows.", chip);
        let total = ui.available_width();
        let wide = total >= 980.0;
        let right_w = 330.0;
        let gap = 24.0;
        let lw = if wide { total - right_w - gap } else { total };
        ui.row_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.col(lw, |ui| {
                ui.set_width(lw);
                ui.spacing_mut().item_spacing.y = 16.0;
                self.transfer_left(ui, t, lw);
            });
            if wide {
                ui.col(right_w, |ui| {
                    ui.set_width(right_w);
                    ui.spacing_mut().item_spacing.y = 16.0;
                    self.transfer_right(ui, t);
                });
            }
        });
        if !wide {
            ui.add_space(16.0);
            self.transfer_right(ui, t);
        }
    }

    fn transfer_left(&mut self, ui: &mut Ui, t: f64, lw: f32) {
        let running = self.running();

        card(ui, 0.0, |ui| {
            ui.set_width(lw - 42.0);
            let half = (lw - 42.0 - 56.0) / 2.0;
            ui.row_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.col(half, |ui| {
                    ui.set_width(half);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    caption(ui, "Source");
                    ui.add_enabled(!running, egui::TextEdit::singleline(&mut self.source_text).hint_text("Drop a file or folder here").desired_width(half).margin(egui::Margin::symmetric(12, 9)));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let bw = (half - 8.0) / 2.0;
                        if button(ui, Some(Icon::Folder), "Folder", vec2(bw, 32.0), false, !running).clicked {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                self.source_text = p.to_string_lossy().into_owned();
                            }
                        }
                        if button(ui, Some(Icon::File), "File", vec2(bw, 32.0), false, !running).clicked {
                            if let Some(p) = rfd::FileDialog::new().pick_file() {
                                self.source_text = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                });
                ui.col(56.0, |ui| {
                    let (ar, _) = ui.allocate_exact_size(vec2(56.0, 60.0), Sense::hover());
                    icons::draw(ui.painter(), Icon::Arrow, ar.center() + vec2(0.0, 6.0), 20.0, if running { ACCENT } else { MUTED });
                });
                ui.col(half, |ui| {
                    ui.set_width(half);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    caption(ui, "Target");
                    ui.add_enabled_ui(!running, |ui| {
                        drive_combo(ui, "target", &self.drives, &mut self.sel, half);
                    });
                    let info = self.sel_drive().map(|d| format!("{} free of {}  -  {}", human_bytes(d.free), human_bytes(d.total), d.fs));
                    ui.label(text(info.unwrap_or_else(|| "Plug in a USB drive to begin".into()), 12.0, DIM));
                    ui.add_space(2.0);
                    caption(ui, "Save into folder");
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let resp = ui.add_enabled(!running, egui::TextEdit::singleline(&mut self.dest_dir).hint_text("Drive root, or type a folder").desired_width((half - 100.0).max(60.0)).margin(egui::Margin::symmetric(10, 7)));
                        if resp.lost_focus() && std::path::Path::new(self.dest_dir.trim()).is_absolute() {
                            let typed = PathBuf::from(self.dest_dir.trim());
                            self.set_dest_from_path(typed, t);
                        }
                        if button(ui, Some(Icon::Folder), "Browse", vec2(92.0, 32.0), false, !running).clicked {
                            let start = self.sel_drive().map(|d| self.dest_root(d));
                            let mut dlg = rfd::FileDialog::new();
                            if let Some(s) = start.filter(|s| s.is_dir()) {
                                dlg = dlg.set_directory(s);
                            }
                            if let Some(p) = dlg.pick_folder() {
                                self.set_dest_from_path(p, t);
                            }
                        }
                    });
                    match self.planned.clone() {
                        Some((path, note)) => {
                            ui.add(egui::Label::new(bold(format!("Saves to  {path}"), 12.5, TEXT)).wrap());
                            if let Some(n) = note {
                                ui.add(egui::Label::new(text(n, 11.5, DIM)).wrap());
                            }
                        }
                        None => {
                            ui.add(egui::Label::new(text("Choose a source to see exactly where it will be saved.", 11.5, MUTED)).wrap());
                        }
                    }
                });
            });
        });

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            let idx = match self.mode { Mode::Fast => 0, Mode::Standard => 1, Mode::Verify => 2, Mode::Pack => 3 };
            if let Some(i) = segmented(ui, "mode", &[(Icon::Bolt, "Fast"), (Icon::Cube, "Standard"), (Icon::Shield, "Verify"), (Icon::Layers, "Pack (.zip)")], idx, !running) {
                self.mode = [Mode::Fast, Mode::Standard, Mode::Verify, Mode::Pack][i];
            }
            ui.horizontal(|ui| {
                let d = match self.mode {
                    Mode::Fast => "Parallel transfer with large blocks. Recommended for most drives.",
                    Mode::Standard => "Single stream. Safe and balanced.",
                    Mode::Verify => "Reads every file back from the drive and compares a checksum. Slower.",
                    Mode::Pack => "One .zip file, no compression. Much faster for thousands of small files.",
                };
                ui.label(text(d, 12.5, DIM));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let lbl = if self.show_opts { "Hide options" } else { "Options" };
                    let (r, resp) = ui.allocate_exact_size(vec2(100.0, 24.0), Sense::click());
                    let col = if resp.hovered() { TEXT } else { DIM };
                    let tr = ui.painter().text(r.right_center(), Align2::RIGHT_CENTER, lbl, FontId::proportional(12.5), col);
                    icons::draw(ui.painter(), Icon::Sliders, pos2(tr.left() - 12.0, r.center().y), 14.0, col);
                    if resp.clicked() {
                        self.show_opts = !self.show_opts;
                    }
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                });
            });
            if self.show_opts {
                card(ui, 0.0, |ui| {
                    ui.set_width(lw - 42.0);
                    ui.add_enabled_ui(!running, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 20.0;
                            ui.add(egui::Slider::new(&mut self.threads, 1..=64).text("parallel tasks"));
                            egui::ComboBox::from_id_salt("blk").selected_text(format!("{} MB blocks", self.block_mb)).show_ui(ui, |ui| {
                                for b in [1usize, 4, 8, 16, 32] {
                                    ui.selectable_value(&mut self.block_mb, b, format!("{b} MB"));
                                }
                            });
                            ui.checkbox(&mut self.skip_unchanged, "Skip up-to-date files");
                            ui.checkbox(&mut self.unbuffered, "Direct I/O for large files");
                        });
                    });
                });
            }
        });

        self.hero(ui, t, lw);
        self.log_card(ui, lw);
    }

    fn hero(&mut self, ui: &mut Ui, t: f64, lw: f32) {
        let job = self.job.clone();
        let phase = job.as_ref().map(|j| j.phase()).unwrap_or(Phase::Idle);
        let active = matches!(phase, Phase::Scanning | Phase::Copying);
        let frac_t = if phase == Phase::Finished { 1.0 } else if job.is_some() { self.frac_est } else { 0.0 };
        let frac = ui.ctx().animate_value_with_time(Id::new("fraction"), frac_t, 0.3);
        let act_a = ui.ctx().animate_bool_with_time(Id::new("heroactive"), active, 0.4);
        let paused = job.as_ref().map(|j| j.paused.load(Ordering::Relaxed)).unwrap_or(false);

        card(ui, act_a, |ui| {
            ui.set_width(lw - 42.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 28.0;
                let rs = 148.0;
                let (r, _) = ui.allocate_exact_size(vec2(rs, rs), Sense::hover());
                let p = ui.painter().clone();
                let c = r.center();
                ring(&p, c, rs / 2.0 - 12.0, 11.0, frac, active && !paused, t);
                if let Some(ft) = self.finish_t.filter(|_| phase == Phase::Finished) {
                    let age = (t - ft) as f32;
                    let a = (age / 1.2).clamp(0.0, 1.0);
                    if a < 1.0 {
                        p.circle_stroke(c, rs / 2.0 - 12.0 + a * 26.0, Stroke::new(2.0 * (1.0 - a), alpha(GREEN, 1.0 - a)));
                    }
                    icons::draw(&p, Icon::Check, c, 46.0 * ease_out(age / 0.4), GREEN);
                } else {
                    p.text(c + vec2(0.0, -2.0), Align2::CENTER_CENTER, format!("{:.0}%", frac * 100.0), bold_font(30.0), TEXT);
                    p.text(c + vec2(0.0, 21.0), Align2::CENTER_CENTER, if paused { "paused" } else if active { "copying" } else { "" }, FontId::proportional(11.0), MUTED);
                }

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.set_width(lw - 42.0 - rs - 28.0);
                    let title = match phase {
                        Phase::Idle => "Ready to transfer",
                        Phase::Scanning => if job.as_ref().map(|j| j.total_files.load(Ordering::Relaxed) > 0).unwrap_or(false) { "Preparing folders" } else { "Scanning source" },
                        Phase::Copying => if paused { "Paused" } else if self.mode == Mode::Pack { "Packing files" } else { "Copying files" },
                        Phase::Finished => "Transfer complete",
                        Phase::Cancelled => "Transfer cancelled",
                        Phase::Failed => "Transfer failed",
                    };
                    let tc = match phase { Phase::Finished => GREEN, Phase::Failed => RED, Phase::Cancelled => AMBER, _ => TEXT };
                    ui.label(bold(title, 19.0, tc));
                    let (bd, tb, fd, tf) = job.as_ref().map(|j| (j.bytes_done.load(Ordering::Relaxed), j.total_bytes.load(Ordering::Relaxed), j.files_done.load(Ordering::Relaxed), j.total_files.load(Ordering::Relaxed))).unwrap_or((0, 0, 0, 0));
                    let eta = if phase == Phase::Copying && !paused {
                        match self.eta {
                            Eta::Exact(e) if e < 3.0 => "  -  a few seconds left".to_string(),
                            Eta::Exact(e) => format!("  -  about {} left", fmt_dur(e)),
                            Eta::AtLeast(e) => format!("  -  more than {} left", fmt_dur(e)),
                            Eta::Unknown => "  -  estimating".to_string(),
                        }
                    } else if phase == Phase::Finished { format!("  -  {}", fmt_dur(self.active_secs)) } else { String::new() };
                    ui.label(text(format!("{} of {}  -  {} of {} files{}", human_bytes(bd), human_bytes(tb), fd, tf, eta), 12.5, DIM));
                    if let Some(path) = job.as_ref().and_then(|j| j.result.lock().unwrap().clone()) {
                        if matches!(phase, Phase::Copying | Phase::Finished) {
                            ui.add(egui::Label::new(text(format!("{} {}", if phase == Phase::Finished { "Saved to" } else { "Saving to" }, path.display()), 12.5, if phase == Phase::Finished { TEXT } else { DIM })).wrap());
                        }
                    }
                    progress_bar(ui, ui.available_width(), 7.0, frac, active && !paused, t);
                    let sw = (ui.available_width() - 40.0) / 3.0;
                    let avg = if self.active_secs > 0.3 { bd as f64 / 1e6 / self.active_secs } else { 0.0 };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 20.0;
                        stat(ui, sw, "Current", &format!("{:.0} MB/s", self.speed), TEXT);
                        stat(ui, sw, "Average", &format!("{avg:.0} MB/s"), TEXT);
                        stat(ui, sw, "Peak", &format!("{:.0} MB/s", self.peak), TEXT);
                    });
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if !active {
                    if button(ui, Some(Icon::Play), "Start transfer", vec2(176.0, 40.0), true, true).clicked {
                        self.start_transfer(t);
                    }
                } else {
                    let (ic, lbl) = if paused { (Icon::Play, "Resume") } else { (Icon::Pause, "Pause") };
                    if button(ui, Some(ic), lbl, vec2(124.0, 40.0), true, phase == Phase::Copying).clicked {
                        if let Some(j) = &job {
                            j.paused.store(!paused, Ordering::Relaxed);
                        }
                    }
                    if button(ui, Some(Icon::Cross), "Cancel", vec2(116.0, 40.0), false, true).clicked {
                        if let Some(j) = &job {
                            j.cancel.store(true, Ordering::Relaxed);
                            j.paused.store(false, Ordering::Relaxed);
                        }
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.dest_shown.is_some() && button(ui, Some(Icon::External), "Open destination", vec2(170.0, 40.0), false, true).clicked {
                        let result = job.as_ref().and_then(|j| j.result.lock().unwrap().clone()).or_else(|| self.dest_shown.clone());
                        if let Some(p) = result {
                            // A file or archive is selected inside its folder; a folder is opened.
                            let mut cmd = std::process::Command::new("explorer");
                            if p.is_file() { cmd.arg(format!("/select,{}", p.display())); } else { cmd.arg(&p); }
                            let _ = cmd.spawn();
                        }
                    }
                });
            });
        });
    }

    fn log_card(&mut self, ui: &mut Ui, lw: f32) {
        card(ui, 0.0, |ui| {
            ui.set_width(lw - 42.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (i, name) in ["Activity", "Recent files"].iter().enumerate() {
                    let sel = self.log_tab == i;
                    let (r, resp) = ui.allocate_exact_size(vec2(if i == 0 { 80.0 } else { 104.0 }, 28.0), Sense::click());
                    let a = ui.ctx().animate_bool_with_time(resp.id, sel, 0.15);
                    ui.painter().rect_filled(r, rr(8.0), Color32::from_white_alpha((16.0 * a) as u8));
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, *name, bold_font(12.5), lerp_c(DIM, TEXT, a.max(if resp.hovered() { 0.6 } else { 0.0 })));
                    if resp.clicked() {
                        self.log_tab = i;
                    }
                }
            });
            let h = 120.0;
            egui::ScrollArea::vertical().max_height(h).min_scrolled_height(h).auto_shrink([false, false]).stick_to_bottom(self.log_tab == 0).id_salt("log").show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let Some(j) = &self.job else {
                    ui.label(text("No transfer yet. Pick a source and a USB drive, then press Start.", 12.5, DIM));
                    return;
                };
                if self.log_tab == 0 {
                    for l in j.log.lock().unwrap().iter() {
                        let (ic, c) = match l.kind {
                            LogKind::Ok => (Icon::Check, GREEN),
                            LogKind::Info => (Icon::Dot, MUTED),
                            LogKind::Warn => (Icon::Warn, AMBER),
                            LogKind::Error => (Icon::Cross, RED),
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            icons::icon(ui, ic, 12.0, c);
                            ui.label(text(format!("{:02}:{:02}", (l.secs as u32) / 60, (l.secs as u32) % 60), 11.5, MUTED));
                            ui.label(text(&l.text, 12.5, TEXT));
                        });
                    }
                } else {
                    for (n, s) in j.recent.lock().unwrap().iter() {
                        ui.horizontal(|ui| {
                            icons::icon(ui, Icon::File, 12.0, MUTED);
                            ui.label(text(n, 12.5, TEXT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(text(human_bytes(*s), 12.0, DIM)));
                        });
                    }
                }
            });
        });
    }

    fn transfer_right(&mut self, ui: &mut Ui, t: f64) {
        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            section(ui, Icon::Usb, "Target drive");
            match self.sel_drive().cloned() {
                Some(d) => {
                    ui.label(bold(d.title(), 15.0, TEXT));
                    ui.label(text(format!("{} total  -  {} free  -  {}", human_bytes(d.total), human_bytes(d.free), d.fs), 12.0, DIM));
                    let u = ui.ctx().animate_value_with_time(Id::new("used"), d.used_fraction(), 0.5);
                    ui.horizontal(|ui| {
                        progress_bar(ui, ui.available_width() - 64.0, 6.0, u, false, t);
                        ui.label(text(format!("{:.0}% used", u * 100.0), 11.5, DIM));
                    });
                }
                None => {
                    ui.label(text("No USB drive detected. Plug one in and it will appear here.", 12.5, DIM));
                }
            }
        });

        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            section(ui, Icon::Chart, "Write speed, MB/s");
            let live = self.running();
            chart(ui, vec2(ui.available_width(), 130.0), &[Series { data: &self.hist, color: ACCENT }], 100.0, t, live);
        });

        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            section(ui, Icon::Gauge, "Connection benchmark");
            let (rd, wr, ph) = { let s = self.bench.lock().unwrap(); (s.read_mbps, s.write_mbps, s.phase) };
            if ph == BPhase::Done {
                let w = (ui.available_width() - 12.0) / 2.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    stat(ui, w, "Read", &format!("{rd:.0} MB/s"), CYAN);
                    stat(ui, w, "Write", &format!("{wr:.0} MB/s"), VIOLET);
                });
                let v = bench::classify(wr, rd, 1000.0);
                let class = if self.bench_on_usb() { v.class } else { "Internal drive, not a USB link" };
                ui.horizontal(|ui| {
                    draw_pill(ui, v.rating, if v.score > 0.5 { GREEN } else { AMBER });
                    ui.label(text(class, 12.0, DIM));
                });
            } else {
                ui.label(text("Find out how fast your port and drive really are.", 12.5, DIM));
            }
            if button(ui, Some(Icon::Play), "Run benchmark", vec2(ui.available_width(), 38.0), false, true).clicked {
                self.bench_drive = self.sel.clone();
                self.goto(Page::Benchmark, t);
                self.start_bench(t);
            }
        });
    }

    // ------------------------------------------------------------ benchmark
    fn page_benchmark(&mut self, ui: &mut Ui, t: f64) {
        heading(ui, "Benchmark", "Real speed with the OS cache bypassed. Test each port to find the fastest one.", None);
        let running = self.bench_running();
        let (phase, prog, wr, rd, fps, smb, err, wser, rser) = {
            let s = self.bench.lock().unwrap();
            (s.phase, s.progress, s.write_mbps, s.read_mbps, s.small_files_per_s, s.small_mbps, s.error.clone(), s.write_series.clone(), s.read_series.clone())
        };
        let progress = ui.ctx().animate_value_with_time(Id::new("bprog"), prog, 0.25);
        let total = ui.available_width();
        let wide = total >= 980.0;
        let gap = 24.0;
        let lw = if wide { 400.0 } else { total };
        ui.row_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.col(lw, |ui| {
                ui.set_width(lw);
                ui.spacing_mut().item_spacing.y = 16.0;
                card(ui, if running { 1.0 } else { 0.0 }, |ui| {
                    ui.set_width(lw - 42.0);
                    let (r, _) = ui.allocate_exact_size(vec2(lw - 42.0, 250.0), Sense::hover());
                    let c = pos2(r.center().x, r.top() + 138.0);
                    let max = nice_max(self.gauge.max(rd).max(wr));
                    speedo(ui.painter(), c, 104.0, self.gauge, max, t);
                    let big = if running || phase == BPhase::Done { self.gauge } else { 0.0 };
                    ui.painter().text(c + vec2(0.0, 48.0), Align2::CENTER_CENTER, format!("{big:.0}"), bold_font(36.0), TEXT);
                    ui.painter().text(c + vec2(0.0, 76.0), Align2::CENTER_CENTER, "MB/s", FontId::proportional(12.5), DIM);
                    ui.painter().text(pos2(r.center().x, r.top() + 8.0), Align2::CENTER_CENTER, match phase {
                        BPhase::Idle => "Ready to benchmark",
                        BPhase::Write => "Testing sequential write",
                        BPhase::Read => "Testing sequential read",
                        BPhase::Small => "Testing small files",
                        BPhase::Done => "Benchmark complete",
                        BPhase::Failed => "Benchmark failed",
                        BPhase::Cancelled => "Cancelled",
                    }, bold_font(14.0), if phase == BPhase::Failed { RED } else { TEXT });
                    progress_bar(ui, ui.available_width(), 6.0, progress, running, t);
                    if let Some(e) = &err {
                        ui.label(text(e, 12.0, RED));
                    }
                });
                card(ui, 0.0, |ui| {
                    ui.set_width(lw - 42.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    caption(ui, "Drive");
                    ui.add_enabled_ui(!running, |ui| drive_combo(ui, "bdrive", &self.drives, &mut self.bench_drive, lw - 42.0));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.add_enabled_ui(!running, |ui| {
                            ui.vertical(|ui| {
                                caption(ui, "Test size");
                                egui::ComboBox::from_id_salt("bsize").selected_text(format!("{} MB", self.bench_size)).width(110.0).show_ui(ui, |ui| {
                                    for s in [128usize, 256, 512, 1024, 2048] {
                                        ui.selectable_value(&mut self.bench_size, s, format!("{s} MB"));
                                    }
                                });
                            });
                            ui.vertical(|ui| {
                                caption(ui, "Port label");
                                ui.add(egui::TextEdit::singleline(&mut self.port_label).desired_width(lw - 42.0 - 122.0).margin(egui::Margin::symmetric(10, 6)));
                            });
                        });
                    });
                    ui.add_space(4.0);
                    if !running {
                        if button(ui, Some(Icon::Play), "Run benchmark", vec2(ui.available_width(), 40.0), true, true).clicked {
                            self.start_bench(t);
                        }
                    } else if button(ui, Some(Icon::Cross), "Stop", vec2(ui.available_width(), 40.0), false, true).clicked {
                        self.bench_cancel.store(true, Ordering::Relaxed);
                    }
                    ui.label(text("Writes a temporary file to the drive and deletes it afterwards.", 11.0, MUTED));
                });
            });

            if wide {
                let rw = total - lw - gap;
                ui.col(rw, |ui| {
                    ui.set_width(rw);
                    ui.spacing_mut().item_spacing.y = 16.0;
                    self.bench_results(ui, t, phase, rd, wr, fps, smb, &wser, &rser);
                });
            }
        });
        if !wide {
            ui.add_space(16.0);
            self.bench_results(ui, t, phase, rd, wr, fps, smb, &wser, &rser);
        }
        ui.add_space(16.0);
        self.bench_history(ui);
    }

    #[allow(clippy::too_many_arguments)]
    fn bench_results(&mut self, ui: &mut Ui, t: f64, phase: BPhase, rd: f32, wr: f32, fps: f32, smb: f32, wser: &[f32], rser: &[f32]) {
        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                section(ui, Icon::Chart, "Throughput during the test, MB/s");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(text("Read", 11.5, DIM));
                    icons::icon(ui, Icon::Dot, 26.0, CYAN);
                    ui.add_space(8.0);
                    ui.label(text("Write", 11.5, DIM));
                    icons::icon(ui, Icon::Dot, 26.0, VIOLET);
                });
            });
            chart(ui, vec2(ui.available_width(), 160.0), &[Series { data: wser, color: VIOLET }, Series { data: rser, color: CYAN }], 100.0, t, matches!(phase, BPhase::Write | BPhase::Read));
        });
        if phase == BPhase::Done {
            card(ui, 0.0, |ui| {
                ui.set_width(ui.available_width());
                let v = bench::classify(wr, rd, fps);
                let usb = self.bench_on_usb();
                ui.horizontal(|ui| {
                    section(ui, Icon::Check, "Result");
                    draw_pill(ui, v.rating, if v.score > 0.5 { GREEN } else { AMBER });
                    ui.label(text(if usb { v.class } else { "Internal drive, not a USB link" }, 12.5, DIM));
                });
                let w = (ui.available_width() - 24.0) / 3.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    tile(ui, w, Icon::Download, &format!("{rd:.0} MB/s"), "Sequential read", CYAN);
                    tile(ui, w, Icon::Upload, &format!("{wr:.0} MB/s"), "Sequential write", VIOLET);
                    tile(ui, w, Icon::File, &format!("{fps:.0} files/s"), &format!("Small files, {smb:.1} MB/s"), DIM);
                });
                let tips = if usb { v.tips } else { vec!["This drive is not connected over USB, so port and cable advice does not apply. Plug in a USB drive to test a port.".to_string()] };
                for tip in tips {
                    let galley = ui.painter().layout(tip, FontId::proportional(12.5), TEXT, ui.available_width() - 28.0);
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), galley.size().y + 22.0), Sense::hover());
                    ui.painter().rect_filled(r, rr(R_CTRL), Color32::from_white_alpha(7));
                    ui.painter().rect_stroke(r, rr(R_CTRL), Stroke::new(1.0, Color32::from_white_alpha(14)), StrokeKind::Inside);
                    ui.painter().galley(r.min + vec2(14.0, 11.0), galley, TEXT);
                }
            });
        }
    }

    fn bench_history(&mut self, ui: &mut Ui) {
        if self.runs.is_empty() {
            return;
        }
        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                section(ui, Icon::Usb, "Port comparison");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if button(ui, None, "Clear", vec2(76.0, 28.0), false, true).clicked {
                        self.runs.clear();
                        self.port_label = "Port 1".into();
                    }
                });
            });
            ui.label(text("Move the stick to another port, change the label, run again. The fastest connection wins.", 12.0, DIM));
            let max = self.runs.iter().map(|r| r.read.max(r.write)).fold(1.0, f32::max);
            let best = self.runs.iter().enumerate().max_by(|a, b| a.1.read.total_cmp(&b.1.read)).map(|(i, _)| i);
            for (i, r) in self.runs.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let (lr, _) = ui.allocate_exact_size(vec2(100.0, 40.0), Sense::hover());
                    ui.painter().text(lr.left_center() + vec2(0.0, -8.0), Align2::LEFT_CENTER, &r.label, bold_font(13.5), TEXT);
                    ui.painter().text(lr.left_center() + vec2(0.0, 10.0), Align2::LEFT_CENTER, &r.drive, FontId::proportional(11.0), MUTED);
                    let bw = ui.available_width() - 190.0;
                    let (br, _) = ui.allocate_exact_size(vec2(bw, 40.0), Sense::hover());
                    for (k, (v, col, name)) in [(r.read, CYAN, "R"), (r.write, VIOLET, "W")].into_iter().enumerate() {
                        let y = br.top() + k as f32 * 21.0;
                        let width = ui.ctx().animate_value_with_time(Id::new(("hb", i, k)), (bw - 90.0) * (v / max), 0.5).max(4.0);
                        let rect = Rect::from_min_size(pos2(br.left(), y), vec2(width, 14.0));
                        ui.painter().rect_filled(rect, rr(5.0), alpha(col, 0.85));
                        ui.painter().text(pos2(rect.right() + 8.0, rect.center().y), Align2::LEFT_CENTER, format!("{name}  {v:.0} MB/s"), FontId::proportional(11.5), TEXT);
                    }
                    if Some(i) == best && self.runs.len() > 1 {
                        draw_pill(ui, "Fastest", GREEN);
                    } else if i > 0 && self.runs[0].read > 0.0 {
                        let d = (r.read / self.runs[0].read - 1.0) * 100.0;
                        draw_pill(ui, &format!("{d:+.0}% vs {}", self.runs[0].label), if d >= 0.0 { GREEN } else { AMBER });
                    }
                });
            }
        });
    }

    // ------------------------------------------------------------ live stats
    fn page_stats(&mut self, ui: &mut Ui, t: f64) {
        heading(ui, "Live Stats", "Real-time CPU, memory and drive throughput, sampled every second.", None);
        let (cpu, mem_used, mem_total, cpu_h, mem_h, disks, samples) = {
            let s = self.stats.lock().unwrap();
            (s.cpu, s.mem_used, s.mem_total, s.cpu_hist.clone(), s.mem_hist.clone(), s.disks.clone(), s.samples)
        };
        if samples == 0 {
            ui.label(text("Collecting the first sample...", 13.0, DIM));
            return;
        }
        // chosen drive: explicit pick > target drive > first disk
        let target_mount = self.sel.as_ref().map(|m| m.to_string_lossy().into_owned());
        let chosen = self.stats_drive.clone().or(target_mount).filter(|m| disks.iter().any(|d| &d.mount == m)).or_else(|| disks.first().map(|d| d.mount.clone()));
        let cd = chosen.as_ref().and_then(|m| disks.iter().find(|d| &d.mount == m)).cloned();
        let mem_pct = if mem_total > 0 { mem_used as f32 / mem_total as f32 * 100.0 } else { 0.0 };

        let total = ui.available_width();
        let cols = if total >= 900.0 { 4 } else { 2 };
        let kw = (total - 16.0 * (cols as f32 - 1.0)) / cols as f32;
        let kpis: Vec<(Icon, &str, String, String, Vec<f32>, f32, Color32)> = vec![
            (Icon::Cpu, "Processor", format!("{cpu:.0}%"), "system load".into(), cpu_h, 100.0, ACCENT),
            (Icon::Ram, "Memory", format!("{mem_pct:.0}%"), format!("{} of {}", human_bytes(mem_used), human_bytes(mem_total)), mem_h, 100.0, VIOLET),
            (Icon::Download, "Drive read", cd.as_ref().map(|d| format!("{:.1} MB/s", d.read_mbps)).unwrap_or("-".into()), cd.as_ref().map(|d| d.mount.clone()).unwrap_or_default(), cd.as_ref().map(|d| d.read_hist.clone()).unwrap_or_default(), 50.0, CYAN),
            (Icon::Upload, "Drive write", cd.as_ref().map(|d| format!("{:.1} MB/s", d.write_mbps)).unwrap_or("-".into()), cd.as_ref().map(|d| d.mount.clone()).unwrap_or_default(), cd.as_ref().map(|d| d.write_hist.clone()).unwrap_or_default(), 50.0, VIOLET),
        ];
        for chunk in kpis.chunks(cols) {
            ui.row_top(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                for (ic, label, value, sub, hist, max, col) in chunk {
                    ui.col(kw, |ui| {
                        ui.set_width(kw);
                        card(ui, 0.0, |ui| {
                            ui.set_width(kw - 42.0);
                            ui.set_min_height(112.0);
                            ui.spacing_mut().item_spacing.y = 6.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                icons::icon(ui, *ic, 15.0, DIM);
                                ui.label(text(*label, 12.5, DIM));
                            });
                            ui.label(bold(value, 26.0, TEXT));
                            ui.label(text(sub, 11.5, MUTED));
                            sparkline(ui, vec2(kw - 42.0, 34.0), hist, *max, *col);
                        });
                    });
                }
            });
            ui.add_space(16.0);
        }

        let wide = total >= 980.0;
        let rw = 340.0;
        let gap = 24.0;
        let lw = if wide { total - rw - gap } else { total };
        ui.row_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.col(lw, |ui| {
                ui.set_width(lw);
                card(ui, 0.0, |ui| {
                    ui.set_width(lw - 42.0);
                    ui.horizontal(|ui| {
                        let name = cd.as_ref().map(|d| d.mount.clone()).unwrap_or_default();
                        section(ui, Icon::Pulse, &format!("Throughput on {name}, last {} s", stats::HIST));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.label(text("Read", 11.5, DIM));
                            icons::icon(ui, Icon::Dot, 26.0, CYAN);
                            ui.add_space(8.0);
                            ui.label(text("Write", 11.5, DIM));
                            icons::icon(ui, Icon::Dot, 26.0, VIOLET);
                        });
                    });
                    if let Some(d) = &cd {
                        chart(ui, vec2(ui.available_width(), 230.0), &[Series { data: &d.write_hist, color: VIOLET }, Series { data: &d.read_hist, color: CYAN }], 50.0, t, true);
                    }
                });
                card(ui, 0.0, |ui| {
                    ui.set_width(lw - 42.0);
                    section(ui, Icon::Clock, "This session");
                    let w = (ui.available_width() - 36.0) / 4.0;
                    let best = self.runs.iter().map(|r| r.read).fold(0.0, f32::max);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        stat(ui, w, "Data copied", &human_bytes(self.session_bytes), TEXT);
                        stat(ui, w, "Files copied", &self.session_files.to_string(), TEXT);
                        stat(ui, w, "Transfers", &self.session_transfers.to_string(), TEXT);
                        stat(ui, w, "Best read", &if best > 0.0 { format!("{best:.0} MB/s") } else { "None yet".into() }, TEXT);
                    });
                });
            });
            if wide {
                ui.col(rw, |ui| {
                    ui.set_width(rw);
                    self.stats_drive_list(ui, &disks, chosen.as_deref());
                });
            }
        });
        if !wide {
            ui.add_space(16.0);
            self.stats_drive_list(ui, &disks, chosen.as_deref());
        }
    }

    fn stats_drive_list(&mut self, ui: &mut Ui, disks: &[stats::DiskStat], chosen: Option<&str>) {
        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            section(ui, Icon::Drive, "Drive activity");
            ui.label(text("Select a drive to chart it.", 11.5, MUTED));
            ui.spacing_mut().item_spacing.y = 4.0;
            for d in disks {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
                let on = Some(d.mount.as_str()) == chosen;
                let hov = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
                let p = ui.painter();
                p.rect_filled(r, rr(R_CTRL), Color32::from_white_alpha(if on { 16 } else { (8.0 * hov) as u8 }));
                if on {
                    p.rect_stroke(r, rr(R_CTRL), Stroke::new(1.0, alpha(ACCENT, 0.6)), StrokeKind::Inside);
                }
                icons::draw(p, if d.removable { Icon::Usb } else { Icon::Drive }, pos2(r.left() + 22.0, r.top() + 20.0), 16.0, if on { ACCENT } else { DIM });
                let name = if d.label.is_empty() { d.mount.clone() } else { format!("{}  ({})", d.label, d.mount.trim_end_matches('\\')) };
                p.text(pos2(r.left() + 44.0, r.top() + 17.0), Align2::LEFT_CENTER, name, bold_font(12.5), TEXT);
                p.text(pos2(r.right() - 12.0, r.top() + 17.0), Align2::RIGHT_CENTER, format!("R {:.1}   W {:.1}", d.read_mbps, d.write_mbps), FontId::proportional(11.0), DIM);
                let bar = Rect::from_min_size(pos2(r.left() + 44.0, r.bottom() - 13.0), vec2(r.width() - 56.0, 4.0));
                p.rect_filled(bar, rr(2.0), Color32::from_white_alpha(14));
                let f = ((d.read_mbps + d.write_mbps) / 100.0).clamp(0.0, 1.0);
                if f > 0.0 {
                    p.rect_filled(Rect::from_min_size(bar.min, vec2((bar.width() * f).max(4.0), 4.0)), rr(2.0), ACCENT);
                }
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    self.stats_drive = Some(d.mount.clone());
                }
            }
            if disks.is_empty() {
                ui.label(text("No drives reported.", 12.5, DIM));
            }
        });
    }

    // ------------------------------------------------------------ devices
    fn page_devices(&mut self, ui: &mut Ui, t: f64) {
        heading(ui, "Devices", "Removable drives appear automatically when plugged in.", None);
        ui.spacing_mut().item_spacing.y = 14.0;
        if button(ui, Some(Icon::Refresh), "Refresh", vec2(120.0, 34.0), false, true).clicked {
            self.watcher.refresh();
        }
        let drives = self.drives.clone();
        for (i, d) in drives.iter().enumerate() {
            let selected = self.sel.as_ref() == Some(&d.mount);
            card(ui, if selected { 1.0 } else { 0.0 }, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    icons::icon(ui, if d.removable { Icon::Usb } else { Icon::Drive }, 24.0, if d.removable { ACCENT } else { DIM });
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.horizontal(|ui| {
                            ui.label(bold(d.title(), 15.5, TEXT));
                            if d.removable { draw_pill(ui, "Removable", GREEN); } else { draw_pill(ui, "Fixed", MUTED); }
                            if d.system { draw_pill(ui, "System", AMBER); }
                            if selected { draw_pill(ui, "Target", ACCENT); }
                        });
                        ui.label(text(format!("{}  -  {} total  -  {} free", d.fs, human_bytes(d.total), human_bytes(d.free)), 12.0, DIM));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if button(ui, Some(Icon::Gauge), "Benchmark", vec2(120.0, 34.0), false, true).clicked {
                            self.bench_drive = Some(d.mount.clone());
                            self.goto(Page::Benchmark, t);
                        }
                        if button(ui, Some(Icon::Check), "Use as target", vec2(140.0, 34.0), true, !self.running() && !selected).clicked {
                            self.sel = Some(d.mount.clone());
                            self.bench_drive = Some(d.mount.clone());
                        }
                    });
                });
                let u = ui.ctx().animate_value_with_time(Id::new(("du", i)), d.used_fraction(), 0.5);
                progress_bar(ui, ui.available_width(), 5.0, u, false, t);
            });
        }
        if drives.is_empty() {
            ui.label(text("No drives found.", 13.5, DIM));
        }
    }

    // ------------------------------------------------------------ settings
    fn page_settings(&mut self, ui: &mut Ui) {
        heading(ui, "Settings", "Tune the engine and manage updates. Defaults suit most USB drives.", None);
        ui.spacing_mut().item_spacing.y = 16.0;
        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            section(ui, Icon::Bolt, "Transfer engine");
            ui.add(egui::Slider::new(&mut self.threads, 1..=64).text("Parallel tasks"));
            ui.horizontal(|ui| {
                ui.label(text("Block size", 13.0, TEXT));
                egui::ComboBox::from_id_salt("sblk").selected_text(format!("{} MB", self.block_mb)).show_ui(ui, |ui| {
                    for b in [1usize, 4, 8, 16, 32] {
                        ui.selectable_value(&mut self.block_mb, b, format!("{b} MB"));
                    }
                });
            });
            ui.checkbox(&mut self.skip_unchanged, "Skip files that already exist with the same size and date");
            ui.checkbox(&mut self.unbuffered, "Direct I/O for large files (steadier writes, recommended)");
            ui.label(text("4 to 8 tasks and 8 to 16 MB blocks suit most flash drives. HDD-style USB disks prefer fewer tasks.", 12.0, MUTED));
        });
        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            section(ui, Icon::Download, "Updates");
            let st = self.upd.lock().unwrap().clone();
            let line = match &st {
                UpdateState::Idle => "Not checked yet".to_string(),
                UpdateState::Checking => "Checking GitHub for a newer release...".to_string(),
                UpdateState::UpToDate => format!("RustDrive {} is the latest version.", updater::current_version()),
                UpdateState::Available(r) => format!("Version {} is available.", r.version),
                UpdateState::Downloading(r, p) => format!("Downloading {} ({:.0}%)", r.version, p * 100.0),
                UpdateState::Ready(r, _) => format!("Version {} is downloaded and verified. Restart to install it.", r.version),
                UpdateState::Failed(e) => format!("{e} (RustDrive will try again in a few minutes.)"),
            };
            ui.label(text(line, 13.0, if matches!(st, UpdateState::Failed(_)) { AMBER } else { DIM }));
            ui.checkbox(&mut self.auto_update, "Check for updates automatically");
            ui.add_enabled(self.auto_update, egui::Checkbox::new(&mut self.auto_download, "Download updates in the background (you choose when to restart)"));
            ui.horizontal(|ui| {
                if button(ui, Some(Icon::Refresh), "Check now", vec2(130.0, 34.0), false, !matches!(st, UpdateState::Checking | UpdateState::Downloading(..))).clicked {
                    updater::check(self.upd.clone(), self.auto_download);
                }
                if let UpdateState::Available(r) = &st {
                    if button(ui, Some(Icon::Download), "Update now", vec2(130.0, 34.0), true, !self.running()).clicked {
                        updater::install(self.upd.clone(), r.clone());
                    }
                }
                if let UpdateState::Ready(r, path) = &st {
                    if button(ui, Some(Icon::Refresh), "Restart & update", vec2(170.0, 34.0), true, !self.running() && !self.bench_running()).clicked {
                        updater::apply(self.upd.clone(), r.clone(), path.clone());
                    }
                }
            });
            ui.label(text(format!("Updates come from github.com/{}. Downloads are verified with SHA-256 before the installer runs. Only the version is compared; nothing about you or your files is sent.", updater::REPO), 11.5, MUTED));
        });
    }

    // ------------------------------------------------------------ about
    fn page_about(&mut self, ui: &mut Ui) {
        heading(ui, "About", "A fast, honest USB copy tool and benchmark, written in Rust.", None);
        ui.spacing_mut().item_spacing.y = 16.0;
        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 24.0;
                let (r, _) = ui.allocate_exact_size(vec2(96.0, 96.0), Sense::hover());
                ui.painter().image(self.logo.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                ui.vertical(|ui| {
                    ui.set_max_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.label(bold("RustDrive", 22.0, TEXT));
                    ui.label(text(format!("Version {}", updater::CURRENT), 12.5, DIM));
                    ui.add_space(4.0);
                    for s in [
                        "Two lanes: 2 workers for big files, the rest for small files, so a flash drive is never flooded",
                        "Direct (unbuffered) I/O for large files, with a reader/writer pipeline so reading and writing overlap",
                        "Small files: Windows' own copy on internal disks, a lean parallel path on USB drives",
                        "Pack mode writes one archive as a single sequential stream, the fastest way to move thousands of small files",
                        "Unchanged files are skipped and timestamps are preserved",
                        "Verify mode reads every file back from the drive itself, bypassing the Windows cache",
                        "The benchmark uses unbuffered, write-through I/O so the Windows cache can't inflate results",
                    ] {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            icons::icon(ui, Icon::Check, 12.0, GREEN);
                            ui.add(egui::Label::new(text(s, 12.5, DIM)).wrap());
                        });
                    }
                });
            });
        });
        card(ui, 0.0, |ui| {
            ui.set_width(ui.available_width());
            ui.label(text("No software can exceed the limit of your port, cable or drive. The benchmark shows where that limit is; many tiny files are mostly limited by the drive itself. Use \"Safely remove\" before unplugging.", 12.5, DIM));
        });
    }
}


// ---------------------------------------------------------------- deterministic columns

/// Side-by-side columns that all start at the same top-left, regardless of how tall the
/// other columns are. (egui's own horizontal layouts centre or re-measure children, which
/// made cards drift vertically on some window sizes.)
#[derive(Clone, Copy)]
struct RowState {
    top: f32,
    x: f32,
    bottom: f32,
}

trait UiExt {
    fn row_top<R>(&mut self, f: impl FnOnce(&mut Ui) -> R) -> R;
    fn col<R>(&mut self, w: f32, f: impl FnOnce(&mut Ui) -> R) -> R;
}

impl UiExt for Ui {
    fn row_top<R>(&mut self, f: impl FnOnce(&mut Ui) -> R) -> R {
        let rect = self.available_rect_before_wrap();
        let mut child = self.new_child(egui::UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)));
        let id = child.id();
        child.data_mut(|d| d.insert_temp(id, RowState { top: rect.top(), x: rect.left(), bottom: rect.top() }));
        let r = f(&mut child);
        let st = child.data(|d| d.get_temp::<RowState>(id)).unwrap_or(RowState { top: rect.top(), x: rect.left(), bottom: rect.top() });
        let used = Rect::from_min_max(rect.min, pos2(st.x.max(rect.left() + 1.0), st.bottom.max(rect.top() + 1.0)));
        self.advance_cursor_after_rect(used);
        r
    }

    fn col<R>(&mut self, w: f32, f: impl FnOnce(&mut Ui) -> R) -> R {
        let id = self.id();
        let mut st = self.data(|d| d.get_temp::<RowState>(id)).unwrap_or_else(|| {
            let c = self.cursor().min;
            RowState { top: c.y, x: c.x, bottom: c.y }
        });
        let rect = Rect::from_min_size(pos2(st.x, st.top), vec2(w, 100_000.0));
        let mut c = self.new_child(egui::UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)));
        c.set_width(w);
        let r = f(&mut c);
        st.x += w + self.spacing().item_spacing.x;
        st.bottom = st.bottom.max(c.min_rect().bottom());
        self.data_mut(|d| d.insert_temp(id, st));
        r
    }
}


/// The folder everything is saved into: the drive root plus the optional sub-folder.
/// Only plain folder names are used, so `..` or another drive letter can never escape the drive.
fn dest_root_for(mount: &Path, dest_dir: &str) -> PathBuf {
    let mut p = mount.to_path_buf();
    for c in Path::new(dest_dir.trim()).components() {
        if let std::path::Component::Normal(x) = c {
            p.push(x);
        }
    }
    p
}

/// Where a transfer will put its result, and a short note. Mirrors the engine's naming.
/// Touches the filesystem, so it only ever runs on a worker thread.
fn compute_planned(source_text: &str, dest_dir: &str, drive_mount: &Path, mode: Mode) -> Option<(String, Option<String>)> {
    let text_src = source_text.trim().trim_matches('"');
    if text_src.is_empty() {
        return None;
    }
    let src = PathBuf::from(text_src);
    if !src.exists() {
        return None;
    }
    let name = src.file_name()?.to_string_lossy().into_owned();
    let mount = dest_root_for(drive_mount, dest_dir);
    if mode == Mode::Pack {
        let base = if src.is_dir() { name } else { src.file_stem()?.to_string_lossy().into_owned() };
        let mut p = mount.join(format!("{base}.zip"));
        let mut n = 2;
        while p.exists() {
            p = mount.join(format!("{base} ({n}).zip"));
            n += 1;
        }
        return Some((p.display().to_string(), Some("One .zip file. Open it in Explorer, or right-click and choose Extract all.".into())));
    }
    let dest = mount.join(&name);
    let shown = if src.is_dir() { format!("{}\\", dest.display()) } else { dest.display().to_string() };
    let note = if dest.exists() { Some("Already there: identical files are skipped, different ones are replaced.".to_string()) } else { None };
    Some((shown, note))
}
