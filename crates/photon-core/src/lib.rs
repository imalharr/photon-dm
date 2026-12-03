//! `photon-core` manages persistent download state, queues, weekly schedules,
//! category routing, checksum verification, startup recovery, and local Unix-socket IPC.

pub mod bandwidth_yield;
pub mod category;
pub mod checksum;
pub mod db;
pub mod disk;
pub mod error;
pub mod ipc;
pub mod manager;
pub mod models;
pub mod post_action;
pub mod rules;
pub mod schedule;
pub mod torrent;
pub mod unpack;
pub mod ytdlp;

use std::path::PathBuf;

pub use crate::bandwidth_yield::{
    ActivityDetector, BandwidthYieldStatus, DEFAULT_BANDWIDTH_YIELD_LIMIT_BPS,
    SystemActivityDetector, YieldTrigger, YieldTriggerKind,
};
pub use crate::category::{Category, classify, default_category_dirs};
pub use crate::checksum::{
    ChecksumAlgorithm, ChecksumResult, ExpectedChecksum, compute_file_digest, verify_file_checksum,
};
pub use crate::db::{Database, LATEST_SCHEMA_VERSION};
pub use crate::disk::{DiskSpaceInfo, check_disk_space};
pub use crate::error::CoreError;
pub use crate::ipc::{
    IPC_PROTOCOL_VERSION, IpcRequest, IpcResponse, IpcServerHandle, IpcStartOutcome,
    default_socket_path, is_instance_running, send_request, start_ipc_server,
    try_forward_to_running_instance,
};
pub use crate::manager::{CoreConfig, Manager};
pub use crate::models::{
    AddDownloadRequest, CoreEvent, CoreStatusSummary, DEFAULT_QUEUE_ID, DownloadFilter,
    DownloadRecord, DownloadState, PostAction, ProbeInfo, QueueRecord, QueueUpdate,
    SeedRatioPolicy, SegmentSnapshot, Settings, SpeedLimitTarget, resolve_effective_seed_ratio,
};
pub use crate::post_action::{PostActionExecutor, SystemPostActionExecutor};
pub use crate::rules::{
    RoutingDecision, RoutingRule, RoutingRuleInput, domain_matches, evaluate_routing_rules,
    glob_match_ci,
};
pub use crate::schedule::{
    Clock, DAY_FRI, DAY_MON, DAY_SAT, DAY_SUN, DAY_THU, DAY_TUE, DAY_WED, DAYS_ALL, FakeClock,
    QueueSchedule, SystemClock, format_hhmm, parse_days_mask, parse_hhmm,
};
pub use crate::torrent::{
    TorrentDetails, TorrentFileEntry, TorrentFileProgress, TorrentMetadataPreview,
    TorrentStreamInfo,
};
pub use crate::ytdlp::{MediaFormat, MediaProbeInfo, YtdlpStatus};

/// Returns the default XDG data directory for Photon (`$XDG_DATA_HOME/photon` or `~/.local/share/photon`).
#[must_use]
pub fn default_data_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("photon");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".local/share/photon");
    }
    PathBuf::from(".photon-data")
}

/// Returns the default SQLite database path (`~/.local/share/photon/photon.db` or `$XDG_DATA_HOME/photon/photon.db`).
#[must_use]
pub fn default_db_path() -> PathBuf {
    default_data_dir().join("photon.db")
}

/// Returns the default XDG downloads directory (`$XDG_DOWNLOAD_DIR` or `~/Downloads`).
#[must_use]
pub fn default_downloads_dir() -> PathBuf {
    if let Ok(xdg_dl) = std::env::var("XDG_DOWNLOAD_DIR")
        && !xdg_dl.trim().is_empty()
    {
        return PathBuf::from(xdg_dl);
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join("Downloads");
    }
    PathBuf::from("Downloads")
}

/// Returns a [`CoreConfig`] pointing at the user's standard XDG directories.
#[must_use]
pub fn default_core_config() -> CoreConfig {
    CoreConfig::in_dirs(default_data_dir(), default_downloads_dir())
}
