use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;
use rusty_s3::Credentials;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use url::Url;

use trace_ingest::api::{AppState, Limits, router};
use trace_ingest::clock::SystemClock;
use trace_ingest::flush::{Flusher, MIN_UPLOADS_PER_PART, Policy};
use trace_ingest::serve::{ServerLimits, serve};
use trace_ingest::spool::Spool;
use trace_ingest::store::{BucketUrlStyle, S3Store};

/// How often the flusher looks at the pools and retries failed writes.
const TICK: Duration = Duration::from_secs(10);
/// How long shutdown gives the flusher's last pass, after requests are drained.
const FLUSH_ON_SHUTDOWN: Duration = Duration::from_secs(25);

/// Receives trace reports for traffic priors and stores their rows, pooled, by week.
#[derive(Debug, Parser)]
#[command(
    version,
    after_help = "Object storage credentials are read from AWS_ACCESS_KEY_ID and \
                  AWS_SECRET_ACCESS_KEY (and AWS_SESSION_TOKEN, if set)."
)]
struct Args {
    /// The address to listen on.
    #[arg(long, env = "TRACE_INGEST_BIND", default_value = "127.0.0.1:8080")]
    bind: String,

    /// The spool directory, on a persistent volume. Accepted uploads wait here until they are
    /// written; it must not be backed up or copied.
    #[arg(long, env = "TRACE_INGEST_SPOOL")]
    spool: PathBuf,

    /// The S3-compatible endpoint, such as `https://s3.example.com`.
    #[arg(long, env = "TRACE_INGEST_S3_ENDPOINT")]
    s3_endpoint: Url,

    /// The bucket parts are written to.
    #[arg(long, env = "TRACE_INGEST_S3_BUCKET")]
    s3_bucket: String,

    /// The bucket's region ("auto" for Tigris).
    #[arg(long, env = "TRACE_INGEST_S3_REGION", default_value = "auto")]
    s3_region: String,

    /// How the bucket is named in URLs.
    #[arg(long, env = "TRACE_INGEST_S3_URL_STYLE", value_enum, default_value_t = BucketUrlStyle::Path)]
    s3_url_style: BucketUrlStyle,

    /// The fewest uploads a part holds (provisional), except a closed week's leftovers.
    /// At least 2.
    #[arg(long, env = "TRACE_INGEST_MIN_UPLOADS_PER_PART",
          default_value_t = MIN_UPLOADS_PER_PART, value_parser = at_least_two)]
    min_uploads_per_part: usize,

    /// The time of day, as HH:MM in UTC, that the week's pools that meet the minimum are
    /// written at, once a day. (A week's leftovers are written when it ends, Monday 00:00 UTC.)
    #[arg(long, env = "TRACE_INGEST_FLUSH_AT", default_value = "00:00", value_parser = time_of_day)]
    flush_at: u64,

    /// About the most spooled bytes in one part; larger pools are split.
    #[arg(long, env = "TRACE_INGEST_MAX_PART_BYTES", default_value_t = 128 << 20,
          value_parser = clap::value_parser!(u64).range(1..))]
    max_part_bytes: u64,

    /// Uploads read and spooled at once; more wait.
    #[arg(long, env = "TRACE_INGEST_CONCURRENCY", default_value_t = 8,
          value_parser = at_least_one)]
    concurrency: usize,

    /// Connections open at once; more wait to be accepted.
    #[arg(long, env = "TRACE_INGEST_MAX_CONNECTIONS", default_value_t = 256,
          value_parser = at_least_one)]
    max_connections: usize,

    /// How long a client may take to send an upload's body, in seconds.
    #[arg(long, env = "TRACE_INGEST_BODY_TIMEOUT", default_value_t = 60,
          value_parser = clap::value_parser!(u64).range(1..))]
    body_timeout: u64,
}

fn at_least(n: usize, text: &str) -> Result<usize, String> {
    match text.parse::<usize>() {
        Ok(value) if value >= n => Ok(value),
        _ => Err(format!("must be a whole number of at least {n}")),
    }
}

/// `HH:MM`, as seconds after midnight.
fn time_of_day(text: &str) -> Result<u64, String> {
    let parsed = text.split_once(':').and_then(|(h, m)| {
        let two_digits = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit());
        if !two_digits(h) || !two_digits(m) {
            return None;
        }
        let (h, m): (u64, u64) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60).then_some(h * 3600 + m * 60)
    });
    parsed.ok_or_else(|| "must be a time of day, HH:MM, such as 03:30".to_owned())
}

fn at_least_one(text: &str) -> Result<usize, String> {
    at_least(1, text)
}

fn at_least_two(text: &str) -> Result<usize, String> {
    at_least(2, text)
}

/// SIGINT or SIGTERM. As a container's PID 1, the service gets no default handling of either.
async fn shutdown_signal() {
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut term) => {
                term.recv().await;
            }
            Err(e) => {
                error!("listen for SIGTERM: {e}");
                core::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = terminate => {}
    }
    info!("shutting down");
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_ansi(std::io::stdout().is_terminal())
        .init();
    let args = Args::parse();
    let credentials = Credentials::from_env()
        .context("AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY must be set")?;
    let store = S3Store::new(
        args.s3_endpoint.clone(),
        args.s3_url_style,
        args.s3_bucket.clone(),
        args.s3_region.clone(),
        credentials,
    )?;
    let opened = Spool::open(&args.spool).context("open the spool")?;
    let pooled: usize = opened.spool.pools().iter().map(|p| p.entries.len()).sum();
    info!(
        "spool open: {pooled} entries pooled, {} sealed batches to write",
        opened.sealed.len()
    );
    if opened.failed > 0 {
        warn!(
            "the spool's failed/ holds {} batches that can't be read",
            opened.failed
        );
    }
    for version in &opened.other_versions {
        warn!(
            "the spool holds {version}/, of another schema version, which this build leaves alone"
        );
    }
    let policy = Policy {
        min_uploads: args.min_uploads_per_part,
        flush_at: args.flush_at,
        max_part_bytes: args.max_part_bytes,
    };
    let spool = Arc::new(opened.spool);
    let clock = Arc::new(SystemClock);
    let flusher = Flusher::new(
        spool.clone(),
        store,
        clock.clone(),
        policy,
        opened.sealed,
        Instant::now(),
    );
    let (stop_flusher, stopped) = watch::channel(false);
    let flushing = tokio::spawn(flusher.run(TICK, async move {
        let mut stopped = stopped;
        let _ = stopped.wait_for(|stop| *stop).await;
    }));
    let listener = TcpListener::bind(&args.bind)
        .await
        .with_context(|| format!("listen on {}", args.bind))?;
    info!(
        "listening on {} (bucket {}, {policy:?})",
        args.bind, args.s3_bucket
    );
    let limits = Limits {
        concurrency: args.concurrency,
        body_timeout: Duration::from_secs(args.body_timeout),
    };
    let server_limits = ServerLimits {
        max_connections: args.max_connections,
        ..ServerLimits::default()
    };
    serve(
        listener,
        router(AppState::new(spool, clock), limits),
        server_limits,
        shutdown_signal(),
    )
    .await;
    // Requests are drained: the flusher tries the batches already sealed once more.
    let _ = stop_flusher.send(true);
    match tokio::time::timeout(FLUSH_ON_SHUTDOWN, flushing).await {
        Ok(Ok(report)) => info!(
            "stopped: {} parts written at shutdown, {} left sealed for the next start",
            report.written, report.retrying
        ),
        Ok(Err(e)) => error!("the flusher stopped: {e}"),
        Err(_) => warn!("the flusher's last pass is unfinished; the spool keeps its batches"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_day() {
        assert_eq!(time_of_day("00:00"), Ok(0));
        assert_eq!(time_of_day("03:30"), Ok(3 * 3600 + 30 * 60));
        assert_eq!(time_of_day("23:59"), Ok(86_340));
        for bad in [
            "24:00", "12:60", "3:30", "03:3", "0330", "", "-1:00", "03:30:00",
        ] {
            assert!(time_of_day(bad).is_err(), "{bad}");
        }
    }
}
