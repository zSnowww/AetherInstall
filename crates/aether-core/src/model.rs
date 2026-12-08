use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    TarGz,
    TarXz,
    TarZst,
    TarBz2,
    Tar,
    Zip,
    AppImage,
}

impl ArchiveFormat {
    pub fn from_filename(name: &str) -> Option<Self> {
        let low = name.to_lowercase();
        if low.ends_with(".tar.gz") || low.ends_with(".tgz") {
            Some(Self::TarGz)
        } else if low.ends_with(".tar.xz") || low.ends_with(".txz") {
            Some(Self::TarXz)
        } else if low.ends_with(".tar.zst") || low.ends_with(".tzst") {
            Some(Self::TarZst)
        } else if low.ends_with(".tar.bz2") || low.ends_with(".tbz2") {
            Some(Self::TarBz2)
        } else if low.ends_with(".tar") {
            Some(Self::Tar)
        } else if low.ends_with(".zip") {
            Some(Self::Zip)
        } else if low.ends_with(".appimage") {
            Some(Self::AppImage)
        } else {
            None
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::TarGz => "tar.gz",
            Self::TarXz => "tar.xz",
            Self::TarZst => "tar.zst",
            Self::TarBz2 => "tar.bz2",
            Self::Tar => "tar",
            Self::Zip => "zip",
            Self::AppImage => "AppImage",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageKind {
    App,
    AppImage,
    Source,
    Archive,
}

impl PackageKind {
    pub fn is_installable(&self) -> bool {
        matches!(self, Self::App | Self::AppImage)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionRelation {
    New,
    Update,
    Same,
    Downgrade,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageInspection {
    pub path: PathBuf,
    pub filename: String,
    pub format: ArchiveFormat,
    pub kind: PackageKind,
    pub title: String,
    pub slug: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub entry_count: usize,
    pub exec_hint: String,
    pub installed: bool,
    pub installed_dir: PathBuf,
    pub existing_desktop: Option<PathBuf>,
    pub old_version: Option<String>,
    pub new_version: Option<String>,
    pub relation: VersionRelation,
    pub has_build_scripts: bool,
    pub security_warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledApp {
    pub slug: String,
    pub title: String,
    pub version: String,
    pub install_dir: PathBuf,
    pub exec_path: PathBuf,
    pub desktop_path: PathBuf,
    pub bin_symlink: PathBuf,
    pub icon_path: String,
    pub source_archive: String,
    pub github_repo: Option<String>,
    pub installed_at: String,
    pub updated_at: String,
    pub rollback_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackSnapshot {
    pub id: i64,
    pub slug: String,
    pub version: String,
    pub snapshot_dir: PathBuf,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub slug: String,
    pub action: String,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallResult {
    pub app: InstalledApp,
    pub snapshot_created: Option<RollbackSnapshot>,
    pub preserved_desktop: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredApp {
    pub slug: String,
    pub title: String,
    pub version: String,
    pub install_dir: PathBuf,
    pub exec_path: PathBuf,
    pub desktop_path: PathBuf,
    pub icon_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub slug: String,
    pub github_repo: String,
    pub current_version: String,
    pub latest_version: String,
    pub relation: VersionRelation,
    pub release_url: String,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
}

pub fn human_size(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if n < 1024.0 || unit == "GB" {
            return if unit == "B" {
                format!("{} B", bytes)
            } else {
                format!("{:.1} {}", n, unit)
            };
        }
        n /= 1024.0;
    }
    format!("{:.1} GB", n)
}
