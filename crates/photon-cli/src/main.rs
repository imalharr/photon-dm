//! Command-line frontend for the Photon download manager.

use std::path::PathBuf;
use std::process::ExitCode;
use std::str::FromStr;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use indicatif::{ProgressBar, ProgressStyle};
use photon_core::{
    AddDownloadRequest, CoreConfig, CoreEvent, DAYS_ALL, DownloadFilter, DownloadState, Manager,
    PostAction, QueueUpdate, default_core_config, default_downloads_dir, format_hhmm,
    parse_days_mask, parse_hhmm,
};
use photon_engine::{
    DEFAULT_MAX_CONNECTIONS, DownloadConfig, DownloadError, DownloadHandle, DownloadStatus,
    Downloader, HostLimitStore, MAX_CONNECTIONS_LIMIT, ProgressEvent, inspect_part,
};
use tracing_subscriber::EnvFilter;

const MIB: f64 = 1024.0 * 1024.0;
const KIB: f64 = 1024.0;

#[derive(Debug, Parser)]
#[command(
    name = "photon",
    version,
    about = "Multi-connection HTTP(S) download manager",
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// URL to download (automatically resumes if a matching .part and sidecar exist).
    url: Option<String>,

    /// Output directory for the downloaded file.
    #[arg(short = 'o', long = "output", value_name = "DIR", default_value = ".")]
    output: PathBuf,

    /// Maximum number of concurrent connections (1..=32).
    #[arg(
        short = 'c',
        long = "connections",
        value_name = "CONNECTIONS",
        default_value_t = DEFAULT_MAX_CONNECTIONS,
        value_parser = parse_connections
    )]
    connections: usize,

    /// Extra HTTP header in "Key: Value" format (repeatable).
    #[arg(long = "header", value_name = "K: V", value_parser = parse_header)]
    headers: Vec<(String, String)>,

    /// Speed limit in bytes/sec (supports K/M/G suffixes; 0 means unlimited).
    #[arg(
        short = 'l',
        long = "limit",
        value_name = "RATE",
        default_value_t = 0,
        value_parser = parse_rate
    )]
    limit: u64,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Resume an interrupted download from its .part file.
    Resume {
        /// Path to the .part file to resume.
        part_file: PathBuf,

        /// Maximum number of concurrent connections if the download must restart (1..=32).
        #[arg(
            short = 'c',
            long = "connections",
            value_name = "CONNECTIONS",
            value_parser = parse_connections
        )]
        connections: Option<usize>,

        /// Extra HTTP header in "Key: Value" format (repeatable; overrides headers saved in sidecar).
        #[arg(long = "header", value_name = "K: V", value_parser = parse_header)]
        headers: Vec<(String, String)>,

        /// Speed limit in bytes/sec (supports K/M/G suffixes; 0 means unlimited).
        #[arg(
            short = 'l',
            long = "limit",
            value_name = "RATE",
            default_value_t = 0,
            value_parser = parse_rate
        )]
        limit: u64,
    },
    /// Inspect a .part file and its .part.photon sidecar state.
    Inspect {
        /// Path to the .part file to inspect.
        part_file: PathBuf,
    },
    /// Show or clear learned per-host connection limits.
    Limits {
        /// Clear the learned limit for a specific host, or omit value with --clear-all.
        #[arg(long = "clear", value_name = "HOST")]
        clear_host: Option<String>,

        /// Clear all learned per-host connection limits.
        #[arg(long = "clear-all")]
        clear_all: bool,
    },
    /// Add a download to the core database (embedded mode).
    Add {
        /// HTTP(S) URL to queue.
        url: String,

        /// Destination directory override (defaults to category folder).
        #[arg(short = 'o', long = "dir", value_name = "DIR")]
        dir: Option<PathBuf>,

        /// Target queue ID or name (defaults to 'default').
        #[arg(short = 'q', long = "queue", value_name = "QUEUE")]
        queue: Option<String>,

        /// Optional filename hint.
        #[arg(long = "filename", value_name = "NAME")]
        filename: Option<String>,

        /// Expected checksum (sha256:<hex>, sha1:<hex>, or md5:<hex>).
        #[arg(long = "checksum", value_name = "SPEC")]
        checksum: Option<String>,

        /// Scheduling priority (higher runs first).
        #[arg(long = "priority", default_value_t = 0)]
        priority: i32,

        /// Extra HTTP header in "Key: Value" format (repeatable).
        #[arg(long = "header", value_name = "K: V", value_parser = parse_header)]
        headers: Vec<(String, String)>,

        /// Optional HTTP Referer header.
        #[arg(long = "referrer", value_name = "URL")]
        referrer: Option<String>,

        /// Run the embedded scheduler and wait until this download finishes.
        #[arg(long = "wait")]
        wait: bool,

        /// Override SQLite database path (or set PHOTON_DB_PATH).
        #[arg(long = "db", value_name = "PATH")]
        db: Option<PathBuf>,
    },
    /// List downloads stored in the core database.
    List {
        /// Filter by queue ID or name.
        #[arg(short = 'q', long = "queue", value_name = "QUEUE")]
        queue: Option<String>,

        /// Filter by status (queued, downloading, paused, completed, verified, checksum_mismatch, failed, cancelled, auth_required).
        #[arg(short = 's', long = "status", value_name = "STATUS")]
        status: Option<String>,

        /// Override SQLite database path (or set PHOTON_DB_PATH).
        #[arg(long = "db", value_name = "PATH")]
        db: Option<PathBuf>,
    },
    /// Manage download queues and weekly schedules.
    Queue {
        #[command(subcommand)]
        action: QueueCommand,
    },
}

#[derive(Debug, Subcommand)]
enum QueueCommand {
    /// List all queues and their schedules.
    List {
        /// Override SQLite database path (or set PHOTON_DB_PATH).
        #[arg(long = "db", value_name = "PATH")]
        db: Option<PathBuf>,
    },
    /// Create a new queue.
    Create {
        /// Unique queue name.
        name: String,

        /// Maximum concurrent downloads in this queue.
        #[arg(long = "max-concurrent", default_value_t = 3)]
        max_concurrent: usize,

        /// Per-queue speed cap in bytes/sec (supports K/M/G suffixes; 0 = unlimited).
        #[arg(long = "speed-limit", default_value_t = 0, value_parser = parse_rate)]
        speed_limit: u64,

        /// Override SQLite database path (or set PHOTON_DB_PATH).
        #[arg(long = "db", value_name = "PATH")]
        db: Option<PathBuf>,
    },
    /// Update an existing queue.
    Update {
        /// Queue ID or name.
        queue: String,

        /// New maximum concurrent downloads.
        #[arg(long = "max-concurrent")]
        max_concurrent: Option<usize>,

        /// New per-queue speed cap (supports K/M/G suffixes; 0 = unlimited).
        #[arg(long = "speed-limit", value_parser = parse_rate)]
        speed_limit: Option<u64>,

        /// Post-completion action: none, notify, suspend, poweroff, command.
        #[arg(long = "post-action")]
        post_action: Option<String>,

        /// Shell command when --post-action=command.
        #[arg(long = "command")]
        command: Option<String>,

        /// Override SQLite database path (or set PHOTON_DB_PATH).
        #[arg(long = "db", value_name = "PATH")]
        db: Option<PathBuf>,
    },
    /// Delete a non-default queue.
    Delete {
        /// Queue ID or name.
        queue: String,

        /// Override SQLite database path (or set PHOTON_DB_PATH).
        #[arg(long = "db", value_name = "PATH")]
        db: Option<PathBuf>,
    },
    /// Configure or clear a queue's weekly schedule.
    Schedule {
        /// Queue ID or name.
        queue: String,

        /// Comma-separated days (mon,tue,wed,thu,fri,sat,sun, all, weekdays, weekends).
        #[arg(long = "days")]
        days: Option<String>,

        /// Start time in HH:MM (24-hour local time).
        #[arg(long = "start", default_value = "00:00")]
        start: String,

        /// Stop time in HH:MM (24-hour local time, up to 24:00).
        #[arg(long = "stop", default_value = "24:00")]
        stop: String,

        /// Save schedule in disabled state.
        #[arg(long = "disable")]
        disable: bool,

        /// Remove the schedule from this queue.
        #[arg(long = "clear")]
        clear: bool,

        /// Override SQLite database path (or set PHOTON_DB_PATH).
        #[arg(long = "db", value_name = "PATH")]
        db: Option<PathBuf>,
    },
}

fn parse_connections(raw: &str) -> Result<usize, String> {
    let n: usize = raw
        .parse()
        .map_err(|_| format!("invalid connection count '{raw}'"))?;
    if n == 0 || n > MAX_CONNECTIONS_LIMIT {
        return Err(format!(
            "connections must be between 1 and {MAX_CONNECTIONS_LIMIT}"
        ));
    }
    Ok(n)
}

fn parse_header(raw: &str) -> Result<(String, String), String> {
    let Some((key, value)) = raw.split_once(':') else {
        return Err(format!("header '{raw}' must be in 'Key: Value' format"));
    };
    let key = key.trim();
    let value = value.trim();
    if key.is_empty() {
        return Err(format!("header '{raw}' has an empty name"));
    }
    Ok((key.to_owned(), value.to_owned()))
}

fn parse_rate(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("speed limit cannot be empty".to_owned());
    }
    let upper = trimmed.to_ascii_uppercase();
    let (num_str, mult) = if let Some(s) = upper.strip_suffix('K') {
        (s, 1024u64)
    } else if let Some(s) = upper.strip_suffix('M') {
        (s, 1024 * 1024)
    } else if let Some(s) = upper.strip_suffix('G') {
        (s, 1024 * 1024 * 1024)
    } else {
        (upper.as_str(), 1)
    };
    let val: u64 = num_str
        .trim()
        .parse()
        .map_err(|_| format!("invalid speed limit '{raw}'"))?;
    val.checked_mul(mult)
        .ok_or_else(|| format!("speed limit '{raw}' is too large"))
}

#[tokio::main]
async fn main() -> ExitCode {
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();

    match cli.command {
        Some(Command::Inspect { part_file }) => run_inspect(part_file),
        Some(Command::Limits {
            clear_host,
            clear_all,
        }) => run_limits(clear_host, clear_all),
        Some(Command::Add {
            url,
            dir,
            queue,
            filename,
            checksum,
            priority,
            headers,
            referrer,
            wait,
            db,
        }) => {
            run_core_add(
                url, dir, queue, filename, checksum, priority, headers, referrer, wait, db,
            )
            .await
        }
        Some(Command::List { queue, status, db }) => run_core_list(queue, status, db),
        Some(Command::Queue { action }) => run_core_queue(action),
        Some(Command::Resume {
            part_file,
            connections,
            headers,
            limit,
        }) => {
            let output_dir = part_file
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map_or_else(|| PathBuf::from("."), PathBuf::from);
            let mut config = DownloadConfig {
                output_dir,
                speed_limit: limit,
                ..DownloadConfig::default()
            };
            if let Some(saved) = inspect_part(&part_file).config {
                config.max_connections = saved.max_connections.clamp(1, MAX_CONNECTIONS_LIMIT);
                if saved.min_segment_size > 0 {
                    config.min_segment_size = saved.min_segment_size;
                }
                if !saved.user_agent.is_empty() {
                    config.user_agent = saved.user_agent;
                }
                if saved.timeout_ms > 0 {
                    config.timeout = Duration::from_millis(saved.timeout_ms);
                }
                config.extra_headers = saved.extra_headers;
            }
            if let Some(conns) = connections {
                config.max_connections = conns;
            }
            if !headers.is_empty() {
                config.extra_headers = headers;
            }
            let downloader = match Downloader::new(config) {
                Ok(d) => d,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let handle = downloader.resume(&part_file);
            drive_download(handle).await
        }
        None => {
            let Some(url) = cli.url else {
                eprintln!("error: missing <URL> or subcommand (try 'photon --help')");
                return ExitCode::FAILURE;
            };
            let config = DownloadConfig {
                max_connections: cli.connections,
                extra_headers: cli.headers,
                output_dir: cli.output,
                speed_limit: cli.limit,
                ..DownloadConfig::default()
            };
            let downloader = match Downloader::new(config) {
                Ok(d) => d,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let handle = downloader.start(url);
            drive_download(handle).await
        }
    }
}

fn run_limits(clear_host: Option<String>, clear_all: bool) -> ExitCode {
    let store = HostLimitStore::open(None);
    if clear_all {
        if let Err(err) = store.clear_all() {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
        println!("Cleared all learned host connection limits.");
        return ExitCode::SUCCESS;
    }
    if let Some(host) = clear_host {
        match store.clear_host(&host) {
            Ok(true) => println!("Cleared learned connection limit for {host}."),
            Ok(false) => println!("No learned connection limit stored for {host}."),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }

    let entries = store.all();
    if let Some(path) = store.path() {
        println!("Store: {}", path.display());
    }
    if entries.is_empty() {
        println!("No learned per-host connection limits.");
    } else {
        for (host, limit) in entries {
            println!("  {host}: {limit}");
        }
    }
    ExitCode::SUCCESS
}

fn run_inspect(part_file: PathBuf) -> ExitCode {
    let info = inspect_part(&part_file);
    println!("Part file:  {}", info.part_path.display());
    println!("Sidecar:    {}", info.sidecar_path.display());
    println!("Resumable:  {}", if info.resumable { "yes" } else { "no" });
    if let Some(reason) = &info.reason {
        println!("Reason:     {reason}");
    }
    if let Some(url) = &info.url {
        println!("URL:        {url}");
    }
    if let Some(final_url) = &info.final_url
        && info.url.as_deref() != Some(final_url.as_str())
    {
        println!("Final URL:  {final_url}");
    }
    match info.total_size {
        Some(total) if total > 0 => {
            let pct = (info.bytes_done as f64 / total as f64 * 100.0).min(100.0);
            println!(
                "Progress:   {} / {} bytes ({pct:.1}%)",
                info.bytes_done, total
            );
        }
        Some(0) => {
            println!("Progress:   0 / 0 bytes (100.0%)");
        }
        None => {
            println!("Progress:   {} / ? bytes", info.bytes_done);
        }
        _ => {}
    }
    if info.clamped_to_part_len {
        println!("Note:       part file was shorter than sidecar; progress clamped to file length");
    }
    if let Some(etag) = &info.etag {
        println!("ETag:       {etag}");
    }
    if let Some(lm) = &info.last_modified {
        println!("Modified:   {lm}");
    }
    if !info.segments.is_empty() {
        println!("Segments:   {}", info.segments.len());
        for seg in &info.segments {
            match (seg.end, seg.len()) {
                (Some(end), Some(len)) => {
                    println!(
                        "  [{}] {}..={}  ({} / {} bytes)",
                        seg.id,
                        seg.start,
                        end,
                        seg.bytes_done(),
                        len
                    );
                }
                _ => {
                    println!(
                        "  [{}] {}..  ({} bytes)",
                        seg.id,
                        seg.start,
                        seg.bytes_done()
                    );
                }
            }
        }
    }
    ExitCode::SUCCESS
}

async fn drive_download(handle: DownloadHandle) -> ExitCode {
    let started = Instant::now();
    let controller = handle.controller();
    let mut progress_rx = handle.progress();

    let bar = ProgressBar::new_spinner();
    let style = ProgressStyle::with_template("{spinner:.cyan} {msg}")
        .unwrap_or_else(|_| ProgressStyle::default_spinner());
    bar.set_style(style);
    bar.enable_steady_tick(Duration::from_millis(120));
    bar.set_message("Probing URL...");

    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);

    let mut cancelled_by_user = false;
    let mut progress_open = true;
    let mut printed_restart = false;
    let mut finish_fut = Box::pin(handle.await_finish());

    let result = loop {
        tokio::select! {
            res = &mut finish_fut => {
                break res;
            }
            changed = progress_rx.changed(), if progress_open => {
                if changed.is_ok() {
                    let snapshot = progress_rx.borrow().clone();
                    if !printed_restart && let Some(reason) = &snapshot.restarted_reason {
                        bar.println(format!("Restarting download from scratch: {reason}"));
                        printed_restart = true;
                    }
                    update_bar(&bar, &snapshot);
                } else {
                    progress_open = false;
                }
            }
            sig = &mut ctrl_c, if !cancelled_by_user => {
                cancelled_by_user = true;
                if sig.is_ok() {
                    bar.set_message("Cancelling download and removing .part file...");
                    controller.cancel();
                }
            }
        }
    };

    let elapsed = started.elapsed();

    match result {
        Ok(path) => {
            let final_snapshot = progress_rx.borrow().clone();
            let avg_bps = if elapsed.as_secs_f64() > 0.0 {
                final_snapshot.bytes_done as f64 / elapsed.as_secs_f64()
            } else {
                0.0
            };
            bar.finish_and_clear();
            println!(
                "Downloaded {} ({:.2} MiB) in {:.2}s (avg {})",
                path.display(),
                final_snapshot.bytes_done as f64 / MIB,
                elapsed.as_secs_f64(),
                format_speed(avg_bps),
            );
            ExitCode::SUCCESS
        }
        Err(DownloadError::Cancelled) => {
            bar.finish_and_clear();
            eprintln!("Download cancelled.");
            ExitCode::from(130)
        }
        Err(err) => {
            bar.finish_and_clear();
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn update_bar(bar: &ProgressBar, event: &ProgressEvent) {
    let name = event.filename.as_deref().unwrap_or("file");
    let done_mib = event.bytes_done as f64 / MIB;
    let speed = format_speed(event.speed_bps);
    let conns = event.active_connections();

    match event.status {
        DownloadStatus::Probing => {
            bar.set_message("Probing URL...");
        }
        DownloadStatus::Restarted => {
            let reason = event
                .restarted_reason
                .as_deref()
                .unwrap_or("remote file changed");
            bar.set_message(format!("Restarting ({reason})..."));
        }
        DownloadStatus::Downloading => {
            if let Some(total) = event.total {
                let pct = if total > 0 {
                    (event.bytes_done as f64 / total as f64 * 100.0).min(100.0)
                } else {
                    100.0
                };
                let total_mib = total as f64 / MIB;
                let eta = format_eta(total.saturating_sub(event.bytes_done), event.speed_bps);
                bar.set_message(format!(
                    "{name} | {pct:5.1}% | {done_mib:.2} / {total_mib:.2} MiB | {speed} | ETA {eta} | {conns} conn"
                ));
            } else {
                bar.set_message(format!(
                    "{name} | --.-% | {done_mib:.2} / ? MiB | {speed} | ETA --:-- | {conns} conn"
                ));
            }
        }
        DownloadStatus::Completed => {
            bar.set_message(format!("{name} | 100.0% | {done_mib:.2} MiB | Done"));
        }
        DownloadStatus::Paused => {
            bar.set_message(format!("{name} | Paused at {done_mib:.2} MiB"));
        }
        DownloadStatus::Cancelled => {
            bar.set_message(format!("{name} | Cancelled"));
        }
        DownloadStatus::Failed => {
            bar.set_message(format!("{name} | Failed"));
        }
    }
}

fn format_speed(bps: f64) -> String {
    if bps >= MIB {
        format!("{:.2} MiB/s", bps / MIB)
    } else if bps >= KIB {
        format!("{:.1} KiB/s", bps / KIB)
    } else {
        format!("{bps:.0} B/s")
    }
}

fn format_eta(remaining_bytes: u64, speed_bps: f64) -> String {
    if remaining_bytes == 0 {
        return "00:00".to_owned();
    }
    if speed_bps <= 1.0 {
        return "--:--".to_owned();
    }
    let secs = (remaining_bytes as f64 / speed_bps).round() as u64;
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem_secs = secs % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{rem_secs:02}")
    } else {
        format!("{mins:02}:{rem_secs:02}")
    }
}

fn build_core_config(db_override: Option<PathBuf>, start_scheduler: bool) -> CoreConfig {
    let mut cfg = default_core_config();
    let effective_db = db_override.or_else(|| {
        std::env::var("PHOTON_DB_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
    });
    if let Some(db_path) = effective_db {
        let data_dir = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), PathBuf::from);
        cfg = CoreConfig::in_dirs(data_dir, default_downloads_dir());
        cfg.db_path = db_path;
    }
    cfg.start_scheduler = start_scheduler;
    cfg
}

#[allow(clippy::too_many_arguments)]
async fn run_core_add(
    url: String,
    dir: Option<PathBuf>,
    queue: Option<String>,
    filename: Option<String>,
    checksum: Option<String>,
    priority: i32,
    headers: Vec<(String, String)>,
    referrer: Option<String>,
    wait: bool,
    db: Option<PathBuf>,
) -> ExitCode {
    let cfg = build_core_config(db, wait);
    let manager = match Manager::new(cfg) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut events = manager.subscribe();
    let record = match manager.add_download(AddDownloadRequest {
        url,
        dir,
        filename_hint: filename,
        queue_id: queue,
        referrer,
        headers,
        checksum_expected: checksum,
        priority,
        ..AddDownloadRequest::default()
    }) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("error: {err}");
            manager.shutdown();
            return ExitCode::FAILURE;
        }
    };

    if !wait {
        println!(
            "Queued {} (queue: {}, category: {}, dir: {})",
            record.id,
            record.queue_id,
            record.category,
            record.dir.display()
        );
        manager.shutdown();
        return ExitCode::SUCCESS;
    }

    println!("Added {} (waiting for completion...)", record.id);
    let target_id = record.id.clone();

    let final_record = loop {
        if let Ok(Some(cur)) = manager.get_download(&target_id)
            && matches!(
                cur.status,
                DownloadState::Completed
                    | DownloadState::Verified
                    | DownloadState::ChecksumMismatch
                    | DownloadState::Failed
                    | DownloadState::Cancelled
                    | DownloadState::AuthRequired
            )
        {
            break cur;
        }
        match events.recv().await {
            Ok(CoreEvent::DownloadUpdated { download }) if download.id == target_id => {
                if matches!(
                    download.status,
                    DownloadState::Completed
                        | DownloadState::Verified
                        | DownloadState::ChecksumMismatch
                        | DownloadState::Failed
                        | DownloadState::Cancelled
                        | DownloadState::AuthRequired
                ) {
                    break download;
                }
            }
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                eprintln!("error: event stream closed unexpectedly");
                manager.shutdown();
                return ExitCode::FAILURE;
            }
        }
    };

    manager.shutdown();
    let name = final_record
        .filename
        .as_deref()
        .unwrap_or(final_record.url.as_str());
    println!(
        "{} | {} | {} | {}",
        final_record.id,
        final_record.status,
        name,
        final_record.dir.display()
    );
    if let Some(err) = &final_record.error {
        eprintln!("error: {err}");
    }
    if matches!(
        final_record.status,
        DownloadState::Completed | DownloadState::Verified
    ) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn run_core_list(
    queue: Option<String>,
    status: Option<String>,
    db: Option<PathBuf>,
) -> ExitCode {
    let cfg = build_core_config(db, false);
    let manager = match Manager::new(cfg) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let queue_id = match queue {
        Some(qref) => match manager.get_queue(&qref) {
            Ok(Some(q)) => Some(q.id),
            Ok(None) => {
                eprintln!("error: queue '{qref}' not found");
                return ExitCode::FAILURE;
            }
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let parsed_status = match status {
        Some(raw) => match DownloadState::from_str(&raw) {
            Ok(s) => Some(s),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let downloads = match manager.list(DownloadFilter {
        queue_id,
        status: parsed_status,
        category: None,
    }) {
        Ok(list) => list,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if downloads.is_empty() {
        println!("No downloads.");
        return ExitCode::SUCCESS;
    }

    for dl in downloads {
        let name = dl.filename.as_deref().unwrap_or(dl.url.as_str());
        let missing_tag = if dl.file_missing { " [missing]" } else { "" };
        let size_str = match dl.size {
            Some(total) => format!("{}/{}", dl.bytes_done, total),
            None => format!("{}/?", dl.bytes_done),
        };
        println!(
            "{} | {:<17} | {:<11} | {:<12} | {} | {}{}",
            dl.id, dl.status, dl.category, size_str, dl.queue_id, name, missing_tag
        );
    }
    ExitCode::SUCCESS
}

fn run_core_queue(action: QueueCommand) -> ExitCode {
    match action {
        QueueCommand::List { db } => {
            let manager = match Manager::new(build_core_config(db, false)) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let queues = match manager.list_queues() {
                Ok(q) => q,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            for q in queues {
                let default_tag = if q.is_default { " (default)" } else { "" };
                let limit_str = if q.speed_limit == 0 {
                    "unlimited".to_owned()
                } else {
                    format_speed(q.speed_limit as f64)
                };
                let sched_str = match &q.schedule {
                    Some(s) if s.enabled => format!(
                        "schedule={}-{} mask={:#04x}",
                        format_hhmm(s.start_minute),
                        format_hhmm(s.stop_minute),
                        s.days_mask
                    ),
                    Some(_) => "schedule=disabled".to_owned(),
                    None => "schedule=none".to_owned(),
                };
                println!(
                    "{} | {}{} | max_concurrent={} | limit={} | {}",
                    q.id, q.name, default_tag, q.max_concurrent, limit_str, sched_str
                );
            }
            ExitCode::SUCCESS
        }
        QueueCommand::Create {
            name,
            max_concurrent,
            speed_limit,
            db,
        } => {
            let manager = match Manager::new(build_core_config(db, false)) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            match manager.create_queue(name, max_concurrent, speed_limit, PostAction::None) {
                Ok(q) => {
                    println!("Created queue '{}' ({})", q.name, q.id);
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        QueueCommand::Update {
            queue,
            max_concurrent,
            speed_limit,
            post_action,
            command,
            db,
        } => {
            let parsed_action = match post_action.as_deref() {
                None => None,
                Some("none") => Some(PostAction::None),
                Some("notify") => Some(PostAction::Notify),
                Some("suspend") => Some(PostAction::Suspend),
                Some("poweroff" | "power_off") => Some(PostAction::PowerOff),
                Some("command" | "run_command") => {
                    let Some(cmd) = command.filter(|c| !c.trim().is_empty()) else {
                        eprintln!("error: --command is required when --post-action=command");
                        return ExitCode::FAILURE;
                    };
                    Some(PostAction::RunCommand { command: cmd })
                }
                Some(other) => {
                    eprintln!(
                        "error: unknown post-action '{other}' (expected none, notify, suspend, poweroff, or command)"
                    );
                    return ExitCode::FAILURE;
                }
            };
            let manager = match Manager::new(build_core_config(db, false)) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            match manager.update_queue(
                &queue,
                QueueUpdate {
                    name: None,
                    max_concurrent,
                    speed_limit,
                    post_action: parsed_action,
                },
            ) {
                Ok(q) => {
                    println!(
                        "Updated queue '{}' (max_concurrent={}, speed_limit={})",
                        q.name, q.max_concurrent, q.speed_limit
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        QueueCommand::Delete { queue, db } => {
            let manager = match Manager::new(build_core_config(db, false)) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            match manager.delete_queue(&queue) {
                Ok(()) => {
                    println!("Deleted queue '{queue}'.");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        QueueCommand::Schedule {
            queue,
            days,
            start,
            stop,
            disable,
            clear,
            db,
        } => {
            let manager = match Manager::new(build_core_config(db, false)) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if clear {
                match manager.clear_queue_schedule(&queue) {
                    Ok(q) => {
                        println!("Cleared schedule for queue '{}'.", q.name);
                        return ExitCode::SUCCESS;
                    }
                    Err(err) => {
                        eprintln!("error: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            }

            let days_mask = match days {
                Some(raw) => match parse_days_mask(&raw) {
                    Ok(m) => m,
                    Err(err) => {
                        eprintln!("error: {err}");
                        return ExitCode::FAILURE;
                    }
                },
                None => DAYS_ALL,
            };
            let start_min = match parse_hhmm(&start, false) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let stop_min = match parse_hhmm(&stop, true) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };

            match manager.set_queue_schedule(&queue, !disable, days_mask, start_min, stop_min) {
                Ok(q) => {
                    println!(
                        "Updated schedule for queue '{}' ({}-{}, enabled={})",
                        q.name,
                        format_hhmm(start_min),
                        format_hhmm(stop_min),
                        !disable
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}
