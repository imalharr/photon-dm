//! SQLite persistence layer and versioned schema migration runner.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use tracing::info;

use crate::category::Category;
use crate::error::CoreError;
use crate::models::{
    DEFAULT_QUEUE_ID, DownloadFilter, DownloadRecord, DownloadState, PostAction, QueueRecord,
    QueueUpdate, SeedRatioPolicy, Settings,
};
use crate::rules::RoutingRule;
use crate::schedule::QueueSchedule;

/// Current SQLite schema version.
pub const LATEST_SCHEMA_VERSION: u32 = 3;

struct Migration {
    version: u32,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial_schema",
        sql: r#"
CREATE TABLE IF NOT EXISTS queues (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    max_concurrent INTEGER NOT NULL DEFAULT 3,
    speed_limit INTEGER NOT NULL DEFAULT 0,
    post_action_json TEXT NOT NULL DEFAULT '{"type":"none"}',
    is_default INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS schedules (
    id TEXT PRIMARY KEY,
    queue_id TEXT NOT NULL UNIQUE REFERENCES queues(id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL DEFAULT 0,
    days_mask INTEGER NOT NULL DEFAULT 127,
    start_minute INTEGER NOT NULL DEFAULT 0,
    stop_minute INTEGER NOT NULL DEFAULT 1440
);

CREATE TABLE IF NOT EXISTS downloads (
    id TEXT PRIMARY KEY,
    url TEXT NOT NULL,
    final_url TEXT,
    filename TEXT,
    dir TEXT NOT NULL,
    size INTEGER,
    bytes_done INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    error TEXT,
    created_at INTEGER NOT NULL,
    finished_at INTEGER,
    queue_id TEXT NOT NULL REFERENCES queues(id),
    category TEXT NOT NULL,
    referrer TEXT,
    cookies_ref TEXT,
    had_cookies INTEGER NOT NULL DEFAULT 0,
    headers_json TEXT NOT NULL DEFAULT '[]',
    user_agent TEXT,
    checksum_expected TEXT,
    checksum_actual TEXT,
    priority INTEGER NOT NULL DEFAULT 0,
    position INTEGER NOT NULL DEFAULT 0,
    file_missing INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_downloads_queue_order
    ON downloads(queue_id, status, priority DESC, position ASC, created_at ASC);

CREATE INDEX IF NOT EXISTS idx_downloads_status
    ON downloads(status);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#,
    },
    Migration {
        version: 2,
        name: "mirrors_and_ytdlp",
        sql: r#"
ALTER TABLE downloads ADD COLUMN mirror_urls_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE downloads ADD COLUMN ytdlp_format TEXT;
"#,
    },
    Migration {
        version: 3,
        name: "torrent_power_and_routing_rules",
        sql: r#"
ALTER TABLE downloads ADD COLUMN torrent_only_files_json TEXT;
ALTER TABLE downloads ADD COLUMN torrent_upload_limit INTEGER;
ALTER TABLE downloads ADD COLUMN torrent_seed_policy_json TEXT;
ALTER TABLE downloads ADD COLUMN uploaded_bytes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE downloads ADD COLUMN speed_limit INTEGER;

CREATE TABLE IF NOT EXISTS routing_rules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 0,
    domain_pattern TEXT,
    filename_pattern TEXT,
    target_dir TEXT,
    target_queue_id TEXT REFERENCES queues(id) ON DELETE SET NULL,
    speed_limit_bps INTEGER,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_routing_rules_order
    ON routing_rules(enabled, priority DESC, created_at ASC);
"#,
    },
];

/// Thread-safe handle to the Photon SQLite database.
#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database").finish_non_exhaustive()
    }
}

impl Database {
    /// Opens (or creates) the SQLite database at `path`, applies pending migrations,
    /// and ensures the default queue exists.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let mut conn = Connection::open(path)?;
        configure_connection(&conn)?;
        run_migrations(&mut conn)?;
        ensure_default_queue(&conn)?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Opens an in-memory SQLite database with all migrations applied (useful for tests).
    pub fn open_in_memory() -> Result<Self, CoreError> {
        let mut conn = Connection::open_in_memory()?;
        configure_connection(&conn)?;
        run_migrations(&mut conn)?;
        ensure_default_queue(&conn)?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Returns the highest applied migration version.
    pub fn schema_version(&self) -> Result<u32, CoreError> {
        let conn = self.lock();
        let version: Option<u32> = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .optional()?
            .flatten();
        Ok(version.unwrap_or(0))
    }

    /// Inserts a new download row.
    pub fn insert_download(&self, record: &DownloadRecord) -> Result<(), CoreError> {
        let conn = self.lock();
        let headers_json = serde_json::to_string(&record.headers)?;
        let mirror_urls_json = serde_json::to_string(&record.mirror_urls)?;
        let torrent_only_files_json = record
            .torrent_only_files
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let torrent_seed_policy_json = match record.torrent_seed_policy {
            SeedRatioPolicy::Default => None,
            policy => Some(serde_json::to_string(&policy)?),
        };
        conn.execute(
            r#"
INSERT INTO downloads (
    id, url, final_url, filename, dir, size, bytes_done, status, error,
    created_at, finished_at, queue_id, category, referrer, cookies_ref,
    had_cookies, headers_json, user_agent, checksum_expected, checksum_actual,
    priority, position, file_missing, mirror_urls_json, ytdlp_format,
    torrent_only_files_json, torrent_upload_limit, torrent_seed_policy_json,
    uploaded_bytes, speed_limit
) VALUES (
    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
    ?10, ?11, ?12, ?13, ?14, ?15,
    ?16, ?17, ?18, ?19, ?20,
    ?21, ?22, ?23, ?24, ?25,
    ?26, ?27, ?28, ?29, ?30
)
"#,
            params![
                record.id,
                record.url,
                record.final_url,
                record.filename,
                record.dir.to_string_lossy().as_ref(),
                record.size.map(|v| v as i64),
                record.bytes_done as i64,
                record.status.as_str(),
                record.error,
                record.created_at,
                record.finished_at,
                record.queue_id,
                record.category.as_str(),
                record.referrer,
                record.cookies_ref,
                i64::from(record.had_cookies),
                headers_json,
                record.user_agent,
                record.checksum_expected,
                record.checksum_actual,
                record.priority,
                record.position,
                i64::from(record.file_missing),
                mirror_urls_json,
                record.ytdlp_format,
                torrent_only_files_json,
                record.torrent_upload_limit.map(|v| v as i64),
                torrent_seed_policy_json,
                record.uploaded_bytes as i64,
                record.speed_limit.map(|v| v as i64),
            ],
        )?;
        Ok(())
    }

    /// Computes the next manual ordering position for a queue.
    pub fn next_position_in_queue(&self, queue_id: &str) -> Result<i64, CoreError> {
        let conn = self.lock();
        let max_pos: Option<i64> = conn
            .query_row(
                "SELECT MAX(position) FROM downloads WHERE queue_id = ?1",
                params![queue_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(max_pos.map_or(0, |m| m.saturating_add(1)))
    }

    /// Fetches a download by ID.
    pub fn get_download(&self, id: &str) -> Result<Option<DownloadRecord>, CoreError> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT * FROM downloads WHERE id = ?1",
                params![id],
                row_to_download,
            )
            .optional()?;
        Ok(row)
    }

    /// Lists downloads matching `filter`, ordered by queue priority, manual position, and creation time.
    pub fn list_downloads(
        &self,
        filter: &DownloadFilter,
    ) -> Result<Vec<DownloadRecord>, CoreError> {
        let conn = self.lock();
        let mut sql = String::from("SELECT * FROM downloads WHERE 1=1");
        let mut values: Vec<rusqlite::types::Value> = Vec::new();

        if let Some(queue_id) = &filter.queue_id {
            sql.push_str(" AND queue_id = ?");
            values.push(rusqlite::types::Value::Text(queue_id.clone()));
        }
        if let Some(status) = filter.status {
            sql.push_str(" AND status = ?");
            values.push(rusqlite::types::Value::Text(status.as_str().to_owned()));
        }
        if let Some(category) = filter.category {
            sql.push_str(" AND category = ?");
            values.push(rusqlite::types::Value::Text(category.as_str().to_owned()));
        }

        sql.push_str(" ORDER BY priority DESC, position ASC, created_at ASC");

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), row_to_download)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Picks up to `limit` queued downloads in `queue_id` ordered by priority DESC, position ASC, created_at ASC.
    pub fn next_queued_in_queue(
        &self,
        queue_id: &str,
        limit: usize,
    ) -> Result<Vec<DownloadRecord>, CoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.lock();
        let mut stmt = conn.prepare(
            r#"
SELECT * FROM downloads
WHERE queue_id = ?1 AND status = 'queued'
ORDER BY priority DESC, position ASC, created_at ASC
LIMIT ?2
"#,
        )?;
        let rows = stmt.query_map(params![queue_id, limit as i64], row_to_download)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Returns the number of queued downloads in `queue_id`.
    pub fn count_queued_in_queue(&self, queue_id: &str) -> Result<usize, CoreError> {
        let conn = self.lock();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM downloads WHERE queue_id = ?1 AND status = 'queued'",
            params![queue_id],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    /// Updates a download's status and optional error message.
    pub fn update_download_status(
        &self,
        id: &str,
        status: DownloadState,
        error: Option<&str>,
    ) -> Result<(), CoreError> {
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE downloads SET status = ?2, error = ?3 WHERE id = ?1",
            params![id, status.as_str(), error],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            });
        }
        Ok(())
    }

    /// Updates probe/transfer metadata and progress fields for a download.
    #[allow(clippy::too_many_arguments)]
    pub fn update_download_progress(
        &self,
        id: &str,
        final_url: Option<&str>,
        filename: Option<&str>,
        size: Option<u64>,
        bytes_done: u64,
        status: DownloadState,
        category: Option<Category>,
    ) -> Result<(), CoreError> {
        let conn = self.lock();
        conn.execute(
            r#"
UPDATE downloads
SET final_url = COALESCE(?2, final_url),
    filename = COALESCE(?3, filename),
    size = COALESCE(?4, size),
    bytes_done = ?5,
    status = ?6,
    category = COALESCE(?7, category)
WHERE id = ?1
"#,
            params![
                id,
                final_url,
                filename,
                size.map(|v| v as i64),
                bytes_done as i64,
                status.as_str(),
                category.map(Category::as_str),
            ],
        )?;
        Ok(())
    }

    /// Updates completion fields (status, finished_at, filename, final_url, size, bytes_done, checksum_actual, error).
    #[allow(clippy::too_many_arguments)]
    pub fn mark_download_finished(
        &self,
        id: &str,
        status: DownloadState,
        finished_at: i64,
        final_url: Option<&str>,
        filename: Option<&str>,
        size: Option<u64>,
        bytes_done: u64,
        checksum_actual: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), CoreError> {
        let conn = self.lock();
        conn.execute(
            r#"
UPDATE downloads
SET status = ?2,
    finished_at = ?3,
    final_url = COALESCE(?4, final_url),
    filename = COALESCE(?5, filename),
    size = COALESCE(?6, size),
    bytes_done = ?7,
    checksum_actual = ?8,
    error = ?9,
    file_missing = 0
WHERE id = ?1
"#,
            params![
                id,
                status.as_str(),
                finished_at,
                final_url,
                filename,
                size.map(|v| v as i64),
                bytes_done as i64,
                checksum_actual,
                error,
            ],
        )?;
        Ok(())
    }

    /// Resets failure/completion fields when retrying a download.
    ///
    /// When `reset_bytes` is `true` (for example after `ChecksumMismatch` or `Cancelled`),
    /// `bytes_done` is also reset to `0`.
    pub fn reset_for_retry(&self, id: &str, reset_bytes: bool) -> Result<(), CoreError> {
        let conn = self.lock();
        let sql = if reset_bytes {
            r#"
UPDATE downloads
SET status = 'queued',
    bytes_done = 0,
    error = NULL,
    finished_at = NULL,
    checksum_actual = NULL,
    file_missing = 0
WHERE id = ?1
"#
        } else {
            r#"
UPDATE downloads
SET status = 'queued',
    error = NULL,
    finished_at = NULL,
    checksum_actual = NULL,
    file_missing = 0
WHERE id = ?1
"#
        };
        let changed = conn.execute(sql, params![id])?;
        if changed == 0 {
            return Err(CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            });
        }
        Ok(())
    }

    /// Updates the `file_missing` flag on a finished download.
    pub fn set_file_missing(&self, id: &str, missing: bool) -> Result<(), CoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE downloads SET file_missing = ?2 WHERE id = ?1",
            params![id, i64::from(missing)],
        )?;
        Ok(())
    }

    /// Moves a download to another queue and places it at the end of that queue's manual order.
    pub fn move_download_to_queue(
        &self,
        download_id: &str,
        queue_id: &str,
    ) -> Result<(), CoreError> {
        let next_pos = self.next_position_in_queue(queue_id)?;
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE downloads SET queue_id = ?2, position = ?3 WHERE id = ?1",
            params![download_id, queue_id, next_pos],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound {
                kind: "download",
                id: download_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Updates a download's priority.
    pub fn set_download_priority(&self, download_id: &str, priority: i32) -> Result<(), CoreError> {
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE downloads SET priority = ?2 WHERE id = ?1",
            params![download_id, priority],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound {
                kind: "download",
                id: download_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Assigns sequential `position` values to `ordered_ids` inside `queue_id`.
    pub fn reorder_queue(&self, queue_id: &str, ordered_ids: &[String]) -> Result<(), CoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for (idx, dl_id) in ordered_ids.iter().enumerate() {
            let changed = tx.execute(
                "UPDATE downloads SET position = ?3 WHERE id = ?1 AND queue_id = ?2",
                params![dl_id, queue_id, idx as i64],
            )?;
            if changed == 0 {
                return Err(CoreError::NotFound {
                    kind: "download in queue",
                    id: dl_id.clone(),
                });
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a download row from SQLite.
    pub fn delete_download(&self, id: &str) -> Result<bool, CoreError> {
        let conn = self.lock();
        let changed = conn.execute("DELETE FROM downloads WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Updates the destination directory of a download (for example when a multi-file
    /// torrent resolves into its own `<downloads_dir>/Torrents/<name>` subfolder).
    pub fn update_download_dir(&self, id: &str, dir: &Path) -> Result<(), CoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE downloads SET dir = ?2 WHERE id = ?1",
            params![id, dir.to_string_lossy().as_ref()],
        )?;
        Ok(())
    }

    /// Updates `cookies_ref` for a download (for example when clearing or re-supplying cookies).
    pub fn update_download_cookies(
        &self,
        id: &str,
        cookies_ref: Option<&str>,
        had_cookies: bool,
    ) -> Result<(), CoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE downloads SET cookies_ref = ?2, had_cookies = ?3 WHERE id = ?1",
            params![id, cookies_ref, i64::from(had_cookies)],
        )?;
        Ok(())
    }

    /// Updates selective file IDs (`torrent_only_files_json`) for a torrent download.
    pub fn update_download_torrent_only_files(
        &self,
        id: &str,
        only_files: Option<&[usize]>,
    ) -> Result<(), CoreError> {
        let json = only_files.map(serde_json::to_string).transpose()?;
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE downloads SET torrent_only_files_json = ?2 WHERE id = ?1",
            params![id, json],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            });
        }
        Ok(())
    }

    /// Updates per-torrent upload limit and seeding policy.
    pub fn update_download_torrent_options(
        &self,
        id: &str,
        upload_limit: Option<u64>,
        seed_policy: SeedRatioPolicy,
    ) -> Result<(), CoreError> {
        let policy_json = match seed_policy {
            SeedRatioPolicy::Default => None,
            other => Some(serde_json::to_string(&other)?),
        };
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE downloads SET torrent_upload_limit = ?2, torrent_seed_policy_json = ?3 WHERE id = ?1",
            params![id, upload_limit.map(|v| v as i64), policy_json],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            });
        }
        Ok(())
    }

    /// Persists cumulative uploaded bytes for a torrent download.
    pub fn update_download_uploaded_bytes(
        &self,
        id: &str,
        uploaded_bytes: u64,
    ) -> Result<(), CoreError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE downloads SET uploaded_bytes = ?2 WHERE id = ?1",
            params![id, uploaded_bytes as i64],
        )?;
        Ok(())
    }

    /// Persists per-download download speed cap in bytes/sec (`None` = unlimited).
    pub fn update_download_speed_limit(
        &self,
        id: &str,
        speed_limit: Option<u64>,
    ) -> Result<(), CoreError> {
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE downloads SET speed_limit = ?2 WHERE id = ?1",
            params![id, speed_limit.map(|v| v as i64)],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            });
        }
        Ok(())
    }

    // ---- Queues & Schedules ----

    /// Creates a new queue.
    pub fn insert_queue(&self, queue: &QueueRecord) -> Result<(), CoreError> {
        let conn = self.lock();
        let post_action_json = serde_json::to_string(&queue.post_action)?;
        conn.execute(
            r#"
INSERT INTO queues (id, name, max_concurrent, speed_limit, post_action_json, is_default, created_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
"#,
            params![
                queue.id,
                queue.name,
                queue.max_concurrent as i64,
                queue.speed_limit as i64,
                post_action_json,
                i64::from(queue.is_default),
                queue.created_at,
            ],
        )?;
        Ok(())
    }

    /// Fetches a queue by ID or exact name (case-insensitive fallback on name).
    pub fn get_queue(&self, id_or_name: &str) -> Result<Option<QueueRecord>, CoreError> {
        let conn = self.lock();
        let maybe_q = conn
            .query_row(
                "SELECT * FROM queues WHERE id = ?1 OR lower(name) = lower(?1)",
                params![id_or_name],
                row_to_queue_without_schedule,
            )
            .optional()?;
        match maybe_q {
            Some(mut q) => {
                q.schedule = load_schedule_for_queue(&conn, &q.id)?;
                Ok(Some(q))
            }
            None => Ok(None),
        }
    }

    /// Lists all queues with their schedules.
    pub fn list_queues(&self) -> Result<Vec<QueueRecord>, CoreError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT * FROM queues ORDER BY is_default DESC, created_at ASC, name ASC")?;
        let rows = stmt.query_map([], row_to_queue_without_schedule)?;
        let mut out = Vec::new();
        for row in rows {
            let mut q = row?;
            q.schedule = load_schedule_for_queue(&conn, &q.id)?;
            out.push(q);
        }
        Ok(out)
    }

    /// Updates mutable fields on an existing queue.
    pub fn update_queue(&self, id: &str, update: &QueueUpdate) -> Result<QueueRecord, CoreError> {
        let mut current = self.get_queue(id)?.ok_or_else(|| CoreError::NotFound {
            kind: "queue",
            id: id.to_owned(),
        })?;

        if let Some(name) = &update.name {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(CoreError::InvalidArgument(
                    "queue name cannot be empty".to_owned(),
                ));
            }
            current.name = trimmed.to_owned();
        }
        if let Some(max_c) = update.max_concurrent {
            if max_c == 0 {
                return Err(CoreError::InvalidArgument(
                    "max_concurrent must be at least 1".to_owned(),
                ));
            }
            current.max_concurrent = max_c;
        }
        if let Some(limit) = update.speed_limit {
            current.speed_limit = limit;
        }
        if let Some(action) = &update.post_action {
            current.post_action = action.clone();
        }

        let conn = self.lock();
        let post_action_json = serde_json::to_string(&current.post_action)?;
        conn.execute(
            r#"
UPDATE queues
SET name = ?2, max_concurrent = ?3, speed_limit = ?4, post_action_json = ?5
WHERE id = ?1
"#,
            params![
                current.id,
                current.name,
                current.max_concurrent as i64,
                current.speed_limit as i64,
                post_action_json,
            ],
        )?;
        Ok(current)
    }

    /// Deletes a non-default queue, reassigning any downloads in it to `default`.
    pub fn delete_queue(&self, id: &str) -> Result<(), CoreError> {
        let Some(queue) = self.get_queue(id)? else {
            return Err(CoreError::NotFound {
                kind: "queue",
                id: id.to_owned(),
            });
        };
        if queue.is_default || queue.id == DEFAULT_QUEUE_ID {
            return Err(CoreError::InvalidState(
                "cannot delete the default queue".to_owned(),
            ));
        }

        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE downloads SET queue_id = ?2 WHERE queue_id = ?1",
            params![queue.id, DEFAULT_QUEUE_ID],
        )?;
        tx.execute("DELETE FROM queues WHERE id = ?1", params![queue.id])?;
        tx.commit()?;
        Ok(())
    }

    /// Upserts the schedule for a queue.
    pub fn upsert_schedule(&self, schedule: &QueueSchedule) -> Result<(), CoreError> {
        schedule.validate()?;
        let conn = self.lock();
        conn.execute(
            r#"
INSERT INTO schedules (id, queue_id, enabled, days_mask, start_minute, stop_minute)
VALUES (?1, ?2, ?3, ?4, ?5, ?6)
ON CONFLICT(queue_id) DO UPDATE SET
    enabled = excluded.enabled,
    days_mask = excluded.days_mask,
    start_minute = excluded.start_minute,
    stop_minute = excluded.stop_minute
"#,
            params![
                schedule.id,
                schedule.queue_id,
                i64::from(schedule.enabled),
                i64::from(schedule.days_mask),
                i64::from(schedule.start_minute),
                i64::from(schedule.stop_minute),
            ],
        )?;
        Ok(())
    }

    /// Deletes the schedule for a queue, if any.
    pub fn delete_schedule(&self, queue_id: &str) -> Result<(), CoreError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM schedules WHERE queue_id = ?1",
            params![queue_id],
        )?;
        Ok(())
    }

    // ---- Settings ----

    /// Loads persisted settings merged over `defaults`.
    pub fn load_settings(&self, defaults: &Settings) -> Result<Settings, CoreError> {
        let conn = self.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(json) => {
                let mut loaded: Settings = serde_json::from_str(&json)?;
                // Fill in any missing category directory entries from defaults.
                for (cat, dir) in &defaults.category_dirs {
                    loaded
                        .category_dirs
                        .entry(*cat)
                        .or_insert_with(|| dir.clone());
                }
                Ok(loaded)
            }
            None => Ok(defaults.clone()),
        }
    }

    /// Persists the full settings struct.
    pub fn save_settings(&self, settings: &Settings) -> Result<(), CoreError> {
        let conn = self.lock();
        let json = serde_json::to_string(settings)?;
        conn.execute(
            r#"
INSERT INTO settings (key, value) VALUES ('app_settings', ?1)
ON CONFLICT(key) DO UPDATE SET value = excluded.value
"#,
            params![json],
        )?;
        Ok(())
    }

    // ---- Routing Rules ----

    /// Lists all routing rules ordered by priority descending, creation time ascending.
    pub fn list_routing_rules(&self) -> Result<Vec<RoutingRule>, CoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM routing_rules ORDER BY priority DESC, created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_routing_rule)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Fetches a routing rule by ID.
    pub fn get_routing_rule(&self, id: &str) -> Result<Option<RoutingRule>, CoreError> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT * FROM routing_rules WHERE id = ?1",
                params![id],
                row_to_routing_rule,
            )
            .optional()?;
        Ok(row)
    }

    /// Inserts a new routing rule row.
    pub fn insert_routing_rule(&self, rule: &RoutingRule) -> Result<(), CoreError> {
        let conn = self.lock();
        conn.execute(
            r#"
INSERT INTO routing_rules (
    id, name, enabled, priority, domain_pattern, filename_pattern,
    target_dir, target_queue_id, speed_limit_bps, created_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
"#,
            params![
                rule.id,
                rule.name,
                i64::from(rule.enabled),
                rule.priority,
                rule.domain_pattern,
                rule.filename_pattern,
                rule.target_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                rule.target_queue_id,
                rule.speed_limit_bps.map(|v| v as i64),
                rule.created_at,
            ],
        )?;
        Ok(())
    }

    /// Updates an existing routing rule row.
    pub fn update_routing_rule(&self, rule: &RoutingRule) -> Result<(), CoreError> {
        let conn = self.lock();
        let changed = conn.execute(
            r#"
UPDATE routing_rules
SET name = ?2,
    enabled = ?3,
    priority = ?4,
    domain_pattern = ?5,
    filename_pattern = ?6,
    target_dir = ?7,
    target_queue_id = ?8,
    speed_limit_bps = ?9
WHERE id = ?1
"#,
            params![
                rule.id,
                rule.name,
                i64::from(rule.enabled),
                rule.priority,
                rule.domain_pattern,
                rule.filename_pattern,
                rule.target_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                rule.target_queue_id,
                rule.speed_limit_bps.map(|v| v as i64),
            ],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound {
                kind: "routing_rule",
                id: rule.id.clone(),
            });
        }
        Ok(())
    }

    /// Deletes a routing rule by ID.
    pub fn delete_routing_rule(&self, id: &str) -> Result<bool, CoreError> {
        let conn = self.lock();
        let changed = conn.execute("DELETE FROM routing_rules WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn configure_connection(conn: &Connection) -> Result<(), CoreError> {
    conn.execute_batch(
        r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;
"#,
    )?;
    Ok(())
}

fn run_migrations(conn: &mut Connection) -> Result<(), CoreError> {
    conn.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    applied_at INTEGER NOT NULL
);
"#,
    )?;

    let current: u32 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?;

    for migration in MIGRATIONS {
        if migration.version > current {
            let tx = conn.transaction()?;
            tx.execute_batch(migration.sql)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![migration.version, migration.name, unix_now_secs()],
            )?;
            tx.commit()?;
            info!(
                version = migration.version,
                name = migration.name,
                "applied SQLite migration"
            );
        }
    }
    Ok(())
}

fn ensure_default_queue(conn: &Connection) -> Result<(), CoreError> {
    conn.execute(
        r#"
INSERT OR IGNORE INTO queues (
    id, name, max_concurrent, speed_limit, post_action_json, is_default, created_at
) VALUES (?1, 'Default', 3, 0, '{"type":"none"}', 1, ?2)
"#,
        params![DEFAULT_QUEUE_ID, unix_now_secs()],
    )?;
    Ok(())
}

fn load_schedule_for_queue(
    conn: &Connection,
    queue_id: &str,
) -> Result<Option<QueueSchedule>, CoreError> {
    let sched = conn
        .query_row(
            "SELECT id, queue_id, enabled, days_mask, start_minute, stop_minute FROM schedules WHERE queue_id = ?1",
            params![queue_id],
            |row| {
                Ok(QueueSchedule {
                    id: row.get(0)?,
                    queue_id: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? != 0,
                    days_mask: row.get::<_, i64>(3)? as u8,
                    start_minute: row.get::<_, i64>(4)? as u16,
                    stop_minute: row.get::<_, i64>(5)? as u16,
                })
            },
        )
        .optional()?;
    Ok(sched)
}

fn row_to_queue_without_schedule(row: &rusqlite::Row<'_>) -> rusqlite::Result<QueueRecord> {
    let post_action_json: String = row.get("post_action_json")?;
    let post_action: PostAction = serde_json::from_str(&post_action_json).unwrap_or_default();
    Ok(QueueRecord {
        id: row.get("id")?,
        name: row.get("name")?,
        max_concurrent: (row.get::<_, i64>("max_concurrent")?).max(1) as usize,
        speed_limit: (row.get::<_, i64>("speed_limit")?).max(0) as u64,
        post_action,
        is_default: row.get::<_, i64>("is_default")? != 0,
        created_at: row.get("created_at")?,
        schedule: None,
    })
}

fn row_to_download(row: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadRecord> {
    let status_str: String = row.get("status")?;
    let status = DownloadState::from_str(&status_str).unwrap_or(DownloadState::Failed);
    let cat_str: String = row.get("category")?;
    let category = Category::from_str(&cat_str).unwrap_or(Category::Other);
    let headers_json: String = row.get("headers_json")?;
    let headers: Vec<(String, String)> = serde_json::from_str(&headers_json).unwrap_or_default();
    let mirror_urls_json: String = row
        .get::<_, Option<String>>("mirror_urls_json")?
        .unwrap_or_else(|| "[]".to_owned());
    let mirror_urls: Vec<String> = serde_json::from_str(&mirror_urls_json).unwrap_or_default();
    let ytdlp_format: Option<String> = row.get("ytdlp_format")?;
    let torrent_only_files: Option<Vec<usize>> = row
        .get::<_, Option<String>>("torrent_only_files_json")?
        .and_then(|raw| serde_json::from_str(&raw).ok());
    let torrent_upload_limit: Option<u64> = row
        .get::<_, Option<i64>>("torrent_upload_limit")?
        .map(|v| v.max(0) as u64);
    let torrent_seed_policy: SeedRatioPolicy = row
        .get::<_, Option<String>>("torrent_seed_policy_json")?
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let uploaded_bytes: u64 = row
        .get::<_, Option<i64>>("uploaded_bytes")?
        .unwrap_or(0)
        .max(0) as u64;
    let speed_limit: Option<u64> = row
        .get::<_, Option<i64>>("speed_limit")?
        .map(|v| v.max(0) as u64);
    let dir_str: String = row.get("dir")?;
    let size_opt: Option<i64> = row.get("size")?;

    Ok(DownloadRecord {
        id: row.get("id")?,
        url: row.get("url")?,
        final_url: row.get("final_url")?,
        filename: row.get("filename")?,
        dir: PathBuf::from(dir_str),
        size: size_opt.map(|v| v.max(0) as u64),
        bytes_done: (row.get::<_, i64>("bytes_done")?).max(0) as u64,
        status,
        error: row.get("error")?,
        created_at: row.get("created_at")?,
        finished_at: row.get("finished_at")?,
        queue_id: row.get("queue_id")?,
        category,
        referrer: row.get("referrer")?,
        cookies_ref: row.get("cookies_ref")?,
        had_cookies: row.get::<_, i64>("had_cookies")? != 0,
        headers,
        user_agent: row.get("user_agent")?,
        checksum_expected: row.get("checksum_expected")?,
        checksum_actual: row.get("checksum_actual")?,
        priority: row.get("priority")?,
        position: row.get("position")?,
        file_missing: row.get::<_, i64>("file_missing")? != 0,
        mirror_urls,
        ytdlp_format,
        torrent_only_files,
        torrent_upload_limit,
        torrent_seed_policy,
        uploaded_bytes,
        speed_limit,
    })
}

fn row_to_routing_rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoutingRule> {
    let target_dir = row
        .get::<_, Option<String>>("target_dir")?
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let speed_limit_bps = row
        .get::<_, Option<i64>>("speed_limit_bps")?
        .and_then(|v| (v > 0).then_some(v as u64));

    Ok(RoutingRule {
        id: row.get("id")?,
        name: row.get("name")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        priority: row.get("priority")?,
        domain_pattern: row.get("domain_pattern")?,
        filename_pattern: row.get("filename_pattern")?,
        target_dir,
        target_queue_id: row.get("target_queue_id")?,
        speed_limit_bps,
        created_at: row.get("created_at")?,
    })
}

/// Current Unix timestamp in seconds.
#[must_use]
pub fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn migrates_empty_db_and_seeds_default_queue() {
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir.path().join("photon.db");

        let db = Database::open(&db_path).expect("open db");
        assert_eq!(db.schema_version().expect("version"), LATEST_SCHEMA_VERSION);

        let queues = db.list_queues().expect("list queues");
        assert_eq!(queues.len(), 1);
        assert_eq!(queues[0].id, DEFAULT_QUEUE_ID);
        assert!(queues[0].is_default);

        // Re-opening is idempotent.
        drop(db);
        let db2 = Database::open(&db_path).expect("reopen db");
        assert_eq!(
            db2.schema_version().expect("version"),
            LATEST_SCHEMA_VERSION
        );
        assert_eq!(db2.list_queues().expect("list queues").len(), 1);
    }
}
