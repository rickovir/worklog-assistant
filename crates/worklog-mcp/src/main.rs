//! `worklog-mcp`: the MCP server over stdio (ADR-0021).
//!
//! The client starts it, talks JSON-RPC over stdin and stdout, and closes stdin to stop
//! it. Stdout carries protocol messages only; everything else goes to stderr.
#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::Duration;

use rmcp::ServiceExt;
use rmcp::service::{QuitReason, ServerInitializeError};
use rmcp::transport::stdio;
use tracing_subscriber::EnvFilter;
use worklog_mcp::server::WorklogServer;
use worklog_mcp::{Command, Config, SERVER_VERSION, Source, parse_args};

/// Only this crate's own events, which hold counts and durations. Fixed, not from
/// `RUST_LOG`: `rmcp` logs rejected arguments at `warn` and whole responses at `trace`, and
/// clients keep a server's stderr in log files.
const LOG_FILTER: &str = "off,worklog_mcp=info";

fn main() -> ExitCode {
    let appdata = std::env::var_os("APPDATA");
    match parse_args(std::env::args_os().skip(1), appdata.as_deref()) {
        Ok(Command::Version) => {
            println!("worklog-mcp {SERVER_VERSION}");
            ExitCode::SUCCESS
        }
        Ok(Command::Serve(config)) => run(config),
        Err(err) => {
            eprintln!("worklog-mcp: {err}");
            ExitCode::from(2)
        }
    }
}

fn run(config: Config) -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(EnvFilter::new(LOG_FILTER))
        .init();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(error = %err, "could not start");
            return ExitCode::FAILURE;
        }
    };
    let code = runtime.block_on(serve(config));
    // A read of stdin cannot be cancelled: do not wait for one if serving ended for
    // another reason than the end of stdin.
    runtime.shutdown_timeout(Duration::from_secs(1));
    code
}

/// Serves until stdin closes.
async fn serve(config: Config) -> ExitCode {
    let exposure = config.exposure;
    tracing::info!(
        version = SERVER_VERSION,
        window_titles = exposure.window_titles,
        notes = exposure.notes,
        development_activity = exposure.development_activity,
        "started"
    );
    let server = WorklogServer::new(Source::new(config.db_path, exposure));
    // Errors are logged without their text, which can hold the client's message.
    let service = match server.serve(stdio()).await {
        Ok(service) => service,
        Err(ServerInitializeError::ConnectionClosed(_)) => {
            tracing::info!("stopped before the handshake");
            return ExitCode::SUCCESS;
        }
        Err(_) => {
            tracing::error!("the handshake failed");
            return ExitCode::FAILURE;
        }
    };
    match service.waiting().await {
        Ok(QuitReason::Closed | QuitReason::Cancelled) => {
            tracing::info!("stopped");
            ExitCode::SUCCESS
        }
        Ok(_) | Err(_) => {
            tracing::error!("stopped unexpectedly");
            ExitCode::FAILURE
        }
    }
}
