pub mod db;
pub mod error;
pub mod github;
pub mod inspector;
pub mod installer;
pub mod model;
pub mod version;
pub mod xdg;

pub use db::Registry;
pub use error::{AetherError, Result};
pub use github::check_github_update;
pub use inspector::inspect_package;
pub use installer::{extract_here, install_or_update, rollback_app, uninstall_app};
pub use model::{
    ArchiveFormat, HistoryEntry, InstallResult, InstalledApp, PackageInspection, PackageKind,
    RollbackSnapshot, UpdateCheckResult, VersionRelation, human_size,
};
