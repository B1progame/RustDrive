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

fn fetch_latest() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut resp = ureq::get(&url)
        .header("User-Agent", UA)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Update check failed: {e}"))?;
    let body = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or("").to_string();
    if tag.is_empty() {
        return Ok(None);
    }
    let asset = v["assets"].as_array().and_then(|a| {
        a.iter().find(|x| {
            let n = x["name"].as_str().unwrap_or("");
            n.starts_with("RustDrive-Setup") && n.ends_with(".exe")
        })
    });
    let Some(asset) = asset else { return Ok(None) };
    let url = asset["browser_download_url"].as_str().unwrap_or("").to_string();
    if !trusted_host(&url) {
        return Err("Update asset is not hosted on GitHub; refusing it".into());
    }
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        notes: v["body"].as_str().unwrap_or("").to_string(),
        page: v["html_url"].as_str().unwrap_or("").to_string(),
        url,
        size: asset["size"].as_u64().unwrap_or(0),
        sha256: asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(|s| s.to_lowercase()),
    }))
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
        assert!(std::fs::metadata(&path).unwrap().len() == rel.size);
        let _ = std::fs::remove_file(path);
    }
}
