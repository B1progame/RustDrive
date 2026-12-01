use std::path::PathBuf;
use sysinfo::Disks;

#[derive(Clone, Debug, PartialEq)]
pub struct DriveInfo {
    pub mount: PathBuf,
    pub label: String,
    pub fs: String,
    pub total: u64,
    pub free: u64,
    pub removable: bool,
    pub system: bool,
}

impl DriveInfo {
    pub fn letter(&self) -> String {
        self.mount.to_string_lossy().trim_end_matches(['\\', '/']).to_string()
    }
    pub fn title(&self) -> String {
        let name = if self.label.is_empty() { "Drive".to_string() } else { self.label.clone() };
        format!("{} ({})", name, self.letter())
    }
    pub fn used_fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            1.0 - self.free as f32 / self.total as f32
        }
    }
}

pub fn list() -> Vec<DriveInfo> {
    let Ok(disks) = Disks::new_with_refreshed_list() else { return Vec::new() };
    let sys_letter = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()).to_uppercase();
    let mut v: Vec<DriveInfo> = disks
        .iter()
        .filter(|d| d.total_space() > 0)
        .map(|d| {
            let mount = d.mount_point().to_path_buf();
            let letter = mount.to_string_lossy().to_uppercase();
            DriveInfo {
                label: d.name().to_string_lossy().into_owned(),
                fs: d.file_system().to_string_lossy().into_owned(),
                total: d.total_space(),
                free: d.available_space(),
                removable: d.is_removable(),
                system: letter.starts_with(&sys_letter),
                mount,
            }
        })
        .collect();
    v.sort_by_key(|d| (!d.removable, d.system, d.mount.clone()));
    v
}
