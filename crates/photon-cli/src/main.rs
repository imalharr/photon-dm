//! Command-line frontend for the Photon download manager.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use indicatif::{ProgressBar, ProgressStyle};
use photon_engine::{
    DEFAULT_MAX_CONNECTIONS, DownloadConfig, DownloadError, DownloadHandle, DownloadStatus,
    Downloader, MAX_CONNECTIONS_LIMIT, ProgressEvent, inspect_part,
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
    },
    /// Inspect a .part file and its .part.photon sidecar state.
    Inspect {
        /// Path to the .part file to inspect.
        part_file: PathBuf,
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
        Some(Command::Resume {
            part_file,
            connections,
            headers,
        }) => {
            let output_dir = part_file
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map_or_else(|| PathBuf::from("."), PathBuf::from);
            let mut config = DownloadConfig {
                output_dir,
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
