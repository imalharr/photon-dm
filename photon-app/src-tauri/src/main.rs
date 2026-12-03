//! Entry point for the Photon desktop application.

use photon_app_lib::commands::extract_cli_urls;
use photon_core::{IpcRequest, default_socket_path, try_forward_to_running_instance};
use tracing_subscriber::EnvFilter;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("photon-app {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "Photon Desktop Download Manager {}",
            env!("CARGO_PKG_VERSION")
        );
        println!("Usage: photon-app [OPTIONS] [URL...]");
        println!("Options:");
        println!("  -V, --version    Print version and exit");
        println!("  -h, --help       Print this help message");
        return;
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    let cli_urls = extract_cli_urls(&args);

    // Single-instance check via photon-core local Unix-socket IPC.
    if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        let sock = default_socket_path();
        let mut requests: Vec<IpcRequest> = cli_urls
            .iter()
            .map(|url| IpcRequest::AddDownload {
                url: url.clone(),
                referrer: None,
                cookies: None,
                headers: Vec::new(),
                filename_hint: None,
                size_hint: None,
                user_agent: None,
                dir: None,
                queue_id: None,
                checksum: None,
                mime_type: None,
                ytdlp_format: None,
            })
            .collect();
        requests.push(IpcRequest::Focus);

        if let Ok(Some(_)) = rt.block_on(try_forward_to_running_instance(&sock, &requests)) {
            return;
        }
    }

    photon_app_lib::run(cli_urls);
}
