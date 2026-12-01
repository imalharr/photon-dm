//! Error types for `photon-core`.

use thiserror::Error;

/// All errors returned by `photon-core` APIs.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Database error from SQLite.
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),

    /// Download engine error.
    #[error("engine error: {0}")]
    Engine(#[from] photon_engine::DownloadError),

    /// Filesystem or socket I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization or deserialization error.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Requested download, queue, or schedule was not found.
    #[error("{kind} '{id}' not found")]
    NotFound {
        /// Entity type (for example `download` or `queue`).
        kind: &'static str,
        /// Identifier or name that was looked up.
        id: String,
    },

    /// Invalid input or configuration value.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    /// Operation is not allowed in the current state.
    #[error("invalid state: {0}")]
    InvalidState(String),

    /// Download requires cookies that were kept in memory only and lost across restart.
    #[error("cookies expired or missing for download '{id}': {reason}")]
    AuthRequired {
        /// Download identifier.
        id: String,
        /// Explanation of why authentication is needed.
        reason: String,
    },

    /// IPC protocol or socket error.
    #[error("IPC error: {0}")]
    Ipc(String),
}
