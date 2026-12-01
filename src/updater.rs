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
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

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

pub fn check(state: Shared) {
    {
        let mut s = state.lock().unwrap();
        if matches!(*s, UpdateState::Checking | UpdateState::Downloading(..)) {
            return;
        }
        *s = UpdateState::Checking;
    }
    thread::spawn(move || {
        let r = fetch_latest();
        let mut s = state.lock().unwrap();
        *s = match r {
            Ok(Some(rel)) if is_newer(&rel.version, &current_version()) => UpdateState::Available(rel),
            Ok(_) => UpdateState::UpToDate,
            Err(e) => UpdateState::Failed(e),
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
    let cfg = ureq::Agent::config_builder().max_redirects(0).max_redirects_will_error(false).http_status_as_error(false).build();
    let agent = ureq::Agent::new_with_config(cfg);
    let resp = agent.get(&format!("https://github.com/{REPO}/releases/latest")).header("User-Agent", UA).call().map_err(friendly)?;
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

    let mut sums_resp = ureq::get(&format!("{base}/SHA256SUMS.txt")).header("User-Agent", UA).call().map_err(friendly)?;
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

/// Download the installer, verify it, launch it silently and quit the app.
pub fn install(state: Shared, rel: Release) {
    {
        let mut s = state.lock().unwrap();
        if matches!(*s, UpdateState::Downloading(..)) {
            return;
        }
        *s = UpdateState::Downloading(rel.clone(), 0.0);
    }
    thread::spawn(move || match download(&state, &rel) {
        Ok(path) => {
            let spawned = std::process::Command::new(&path).args(["/SILENT", "/NORESTART", "/CLOSEAPPLICATIONS"]).spawn();
            match spawned {
                Ok(_) => std::process::exit(0),
                Err(e) => *state.lock().unwrap() = UpdateState::Failed(format!("Could not start the installer: {e}")),
            }
        }
        Err(e) => *state.lock().unwrap() = UpdateState::Failed(e),
    });
}

fn download(state: &Shared, rel: &Release) -> Result<PathBuf, String> {
    if !trusted_host(&rel.url) {
        return Err("Refusing to download from a non-GitHub host".into());
    }
    let dir = std::env::temp_dir().join("RustDriveUpdate");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("RustDrive-Setup-{}.exe", rel.version));
    let resp = ureq::get(&rel.url).header("User-Agent", UA).call().map_err(|e| format!("Download failed: {e}"))?;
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
