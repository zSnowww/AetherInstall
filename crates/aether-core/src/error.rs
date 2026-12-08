use std::path::PathBuf;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, AetherError>;

#[derive(Debug, Error)]
pub enum AetherError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite registry error: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("File not found: {0}")]
    NotFound(PathBuf),

    #[error("Unsupported package format: {0}")]
    UnsupportedFormat(String),

    #[error("Unsafe archive path blocked (path traversal): {0}")]
    UnsafePath(String),

    #[error("No executable binary found inside package")]
    NoExecutableFound,

    #[error("Application '{0}' is not registered")]
    AppNotRegistered(String),

    #[error("No rollback snapshots available for '{0}'")]
    NoRollbackAvailable(String),

    #[error("Refusing to remove path outside home directory: {0}")]
    UnsafeDeletePath(PathBuf),

    #[error("GitHub API error: {0}")]
    Network(String),

    #[error("{0}")]
    Other(String),
}
