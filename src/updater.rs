//! Auto-update from GitHub Releases.
//!
//! * Checks `releases/latest` of the project repository.
//! * Downloads the `RustDrive-Setup-*.exe` asset, only from GitHub hosts over HTTPS.
//! * Verifies the SHA-256 digest GitHub publishes for the asset (when present).
//! * Runs the Inno Setup installer silently, which closes and restarts the app.
//!
//! No user data is sent: the request carries only a generic User-Agent.

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const REPO: &str = "B1progame/RustDrive";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const UA: &str = "RustDrive-Updater";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading(Release, f32),
    /// Downloaded and verified; waiting for the user to restart into it.
    Ready(Release, PathBuf),
    Failed(String),
}

pub type Shared = Arc<Mutex<UpdateState>>;

pub fn new_state() -> Shared {
    Arc::new(Mutex::new(UpdateState::Idle))
}

/// Remove installers left in TEMP by an earlier update. The installer that is still running
/// cannot delete itself, so the next start tidies up (a locked file is simply skipped).
pub fn cleanup_old() {
    thread::spawn(|| {
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("RustDriveUpdate"));
    });
}

/// Version shown to the updater. `RUSTDRIVE_FAKE_VERSION` lets us test the update flow.
pub fn current_version() -> String {
    std::env::var("RUSTDRIVE_FAKE_VERSION").unwrap_or_else(|_| CURRENT.to_string())
}

fn parse(v: &str) -> (u64, u64, u64) {
    let mut it = v.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).map(|p| p.parse::<u64>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    parse(candidate) > parse(current)
}

fn trusted_host(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split('/').next().unwrap_or("").split(':').next().unwrap_or("");
    host == "github.com" || host.ends_with(".github.com") || host.ends_with(".githubusercontent.com")
}

/// An HTTP agent with timeouts. Without them a stalled connection would leave the app on
/// "Checking..." or "Downloading..." forever and block every later check.
fn agent(follow_redirects: bool) -> ureq::Agent {
    let b = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(15))).timeout_recv_response(Some(Duration::from_secs(30)));
    let cfg = if follow_redirects { b.build() } else { b.max_redirects(0).max_redirects_will_error(false).http_status_as_error(false).build() };
    ureq::Agent::new_with_config(cfg)
}

/// Look for a newer release. With `prefetch`, a newer release is downloaded and verified right away
/// in the background, ending in `Ready` so the user only has to choose when to restart.
pub fn check(state: Shared, prefetch: bool) {
    {
        let mut s = state.lock().unwrap();
        if matches!(*s, UpdateState::Checking | UpdateState::Downloading(..) | UpdateState::Ready(..)) {
            return;
        }
        *s = UpdateState::Checking;
    }
    thread::spawn(move || {
        match fetch_latest() {
            Ok(Some(rel)) if is_newer(&rel.version, &current_version()) => {
                if prefetch {
                    *state.lock().unwrap() = UpdateState::Downloading(rel.clone(), 0.0);
                    let r = download(&state, &rel);
                    *state.lock().unwrap() = match r {
                        Ok(path) => UpdateState::Ready(rel, path),
                        Err(e) => UpdateState::Failed(e),
                    };
                } else {
                    *state.lock().unwrap() = UpdateState::Available(rel);
                }
            }
            Ok(_) => *state.lock().unwrap() = UpdateState::UpToDate,
            Err(e) => *state.lock().unwrap() = UpdateState::Failed(e),
        };
    });
}

fn friendly(e: ureq::Error) -> String {
    let text = e.to_string();
    if text.contains("403") || text.contains("429") {
        "GitHub is limiting requests right now. RustDrive will try again later.".to_string()
    } else {
        format!("Update check failed: {text}")
    }
}

/// Finds the latest release WITHOUT the GitHub API (which allows only 60 anonymous requests an
/// hour per IP address and returned HTTP 403 once that was used up). Instead:
///   1. `github.com/<repo>/releases/latest` redirects to `.../releases/tag/<tag>`,
///   2. the installer lives at `.../releases/download/<tag>/RustDrive-Setup-<version>.exe`,
///   3. its SHA-256 comes from `SHA256SUMS.txt` published next to it.
fn fetch_latest() -> Result<Option<Release>, String> {
    let resp = agent(false).get(&format!("https://github.com/{REPO}/releases/latest")).header("User-Agent", UA).call().map_err(friendly)?;
    let status = resp.status().as_u16();
    if status == 403 || status == 429 {
        return Err("GitHub is limiting requests right now. RustDrive will try again later.".into());
    }
    let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string) else {
        return Ok(None);
    };
    let Some(tag) = loc.split("/releases/tag/").nth(1).map(|t| t.trim().to_string()) else {
        return Ok(None); // no release published yet
    };
    // The tag ends up in a URL, so accept only plain version-like characters.
    if tag.is_empty() || !tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
        return Err("Unexpected release tag; refusing it".into());
    }
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    let setup = format!("RustDrive-Setup-{version}.exe");
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");

    let mut sums_resp = agent(true).get(&format!("{base}/SHA256SUMS.txt")).header("User-Agent", UA).call().map_err(friendly)?;
    let sums = sums_resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let sha = sums.lines().find_map(|l| {
        let (hash, name) = l.trim().split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == setup && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| hash.to_lowercase())
    });
    let Some(sha) = sha else {
        return Err("The release has no verified installer yet".into());
    };
    let url = format!("{base}/{setup}");
    if !trusted_host(&url) {
        return Err("Update asset is not hosted on GitHub; refusing it".into());
    }
    Ok(Some(Release { version, notes: String::new(), page: format!("https://github.com/{REPO}/releases/tag/{tag}"), url, size: 0, sha256: Some(sha) }))
}

/// Download the installer, verify it, launch it silently and quit the app (manual path).
pub fn install(state: Shared, rel: Release) {
    {
        let mut s = state.lock().unwrap();
        if matches!(*s, UpdateState::Downloading(..)) {
            return;
        }
        *s = UpdateState::Downloading(rel.clone(), 0.0);
    }
    thread::spawn(move || match download(&state, &rel) {
        Ok(path) => apply_now(&state, &rel, &path),
        Err(e) => *state.lock().unwrap() = UpdateState::Failed(e),
    });
}

/// Run an update that is already downloaded: verify it once more, start the installer, quit.
pub fn apply(state: Shared, rel: Release, path: PathBuf) {
    thread::spawn(move || apply_now(&state, &rel, &path));
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn apply_now(state: &Shared, rel: &Release, path: &Path) {
    // The file sat in a user-writable temp folder, so check it again right before running it.
    if let Some(expect) = &rel.sha256 {
        match sha256_file(path) {
            Ok(got) if &got == expect => {}
            _ => {
                let _ = std::fs::remove_file(path);
                *state.lock().unwrap() = UpdateState::Failed("The downloaded update changed on disk and was discarded. Check again.".into());
                return;
            }
        }
    }
    match std::process::Command::new(path).args(["/SILENT", "/NORESTART", "/CLOSEAPPLICATIONS"]).spawn() {
        Ok(_) => std::process::exit(0),
        Err(e) => *state.lock().unwrap() = UpdateState::Failed(format!("Could not start the installer: {e}")),
    }
}

fn download(state: &Shared, rel: &Release) -> Result<PathBuf, String> {
    if !trusted_host(&rel.url) {
        return Err("Refusing to download from a non-GitHub host".into());
    }
    let dir = std::env::temp_dir().join("RustDriveUpdate");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("RustDrive-Setup-{}.exe", rel.version));
    let resp = agent(true).get(&rel.url).header("User-Agent", UA).call().map_err(|e| format!("Download failed: {e}"))?;
    let total = resp.body().content_length().unwrap_or(rel.size).max(1);
    let mut reader = resp.into_body().into_reader();
    let mut out = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        hasher.update(&buf[..n]);
        done += n as u64;
        *state.lock().unwrap() = UpdateState::Downloading(rel.clone(), (done as f32 / total as f32).min(1.0));
    }
    out.sync_all().map_err(|e| e.to_string())?;
    if let Some(expect) = &rel.sha256 {
        let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if &got != expect {
            let _ = std::fs::remove_file(&path);
            return Err("Checksum mismatch: the download was discarded".into());
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_hash_matches_known_value() {
        let p = std::env::temp_dir().join("rustdrive-hash-test.bin");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(sha256_file(&p).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn versions() {
        assert!(is_newer("0.3.0", "0.2.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
    }
    #[test]
    fn hosts() {
        assert!(trusted_host("https://github.com/a/b/releases/download/v1/x.exe"));
        assert!(trusted_host("https://release-assets.githubusercontent.com/x"));
        assert!(!trusted_host("http://github.com/x"));
        assert!(!trusted_host("https://github.com.evil.com/x"));
        assert!(!trusted_host("https://evilgithub.com/x"));
    }

    /// Network test against the real latest release: `cargo test -- --ignored live`.
    #[test]
    #[ignore]
    fn live_download_and_verify() {
        let rel = fetch_latest().expect("api").expect("a release with a setup asset");
        assert!(rel.sha256.is_some(), "GitHub should publish a digest");
        let state = new_state();
        let path = download(&state, &rel).expect("download + checksum");
        assert!(std::fs::metadata(&path).unwrap().len() > 1_000_000);
        let _ = std::fs::remove_file(path);
    }
}
