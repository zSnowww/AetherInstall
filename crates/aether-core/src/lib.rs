pub mod batch;
pub mod db;
pub mod error;
pub mod github;
pub mod inspector;
pub mod installer;
pub mod model;
pub mod version;
pub mod xdg;

pub use batch::{
    BatchItemResult, BatchOutcomeKind, BatchProgress, BatchSummary, BundleManifest,
    BundlePackageSpec, bundle_from_paths, export_bundle, load_bundle, run_batch_install,
};
pub use db::Registry;
pub use error::{AetherError, Result};
pub use github::{ResolvedReleaseAsset, check_github_update, resolve_latest_github_asset};
pub use inspector::inspect_package;
pub use installer::{extract_here, install_or_update, rollback_app, uninstall_app};
pub use model::{
    ArchiveFormat, HistoryEntry, InstallResult, InstalledApp, PackageInspection, PackageKind,
    RollbackSnapshot, UpdateCheckResult, VersionRelation, human_size,
};
