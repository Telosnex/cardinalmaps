//! `valinor-server`: Valhalla's HTTP API, served by `valinor-router` behind axum.
//!
//! ```text
//! valinor-server --config <valhalla.json> [--tiles <tarball-or-dir>...] [--listen <addr:port>]
//! ```
//!
//! It serves Valhalla's paths at the root (`/route`, `/locate`, `/status`, and so on),
//! with `GET ?json=` and POST, as mainline's httpd does; see [`app`] for the details.
//! `GET /status` is the health check. Logging follows `RUST_LOG`.
//! It writes no files.
//! With `--transit-build`, it also plans public transit at `/transit/...`; see [`transit`].
//! With `--speed-profile`, auto costing takes the speeds tiles lack from a regional speed
//! profile, and `valinor_control_delays` takes a region's own control delays where the profile
//! has them (a Valinor extension; see `valinor_sif::speed_profile`).
//! With `--control-scales`, auto costing's `valinor_control_delays` scales its delays per
//! approach (a Valinor extension; see `valinor_sif::control_scales`); the file must belong to
//! the tiles, which start-up checks.

use anyhow::{Context, bail};
use clap::Parser;
use core::num::NonZeroUsize;
use core::time::Duration;
use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use tracing::{info, warn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};
use valinor_router::{Router, RouterConfig};
use valinor_sif::{ControlScales, SpeedProfile};
use valinor_transit_plan::{ServiceLimits, StreetConfig, StreetPlanner, TransitBuild};

mod app;
#[cfg(test)]
mod tests;
mod transit;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    /// A mainline `valhalla.json`, for the stages' configuration
    /// (actions, service limits, defaults, and search parameters).
    #[arg(env, long)]
    config: PathBuf,

    /// The tile sets: mainline tile extracts (`.tar`) or tile directories, from one build.
    /// Without any, the config's `mjolnir.tile_extract`,
    /// relative to the config file's directory.
    #[arg(long, num_args = 1..)]
    tiles: Vec<PathBuf>,

    /// A regional speed profile (`valinor_sif::speed_profile`'s JSON), for auto costing to take
    /// the speeds tiles lack from, by road class and time of week, and where a region carries
    /// them, the control delays of `valinor_control_delays` (a Valinor extension).
    /// Without one, speeds are mainline's and control delays the compiled-in table's.
    #[arg(env, long)]
    speed_profile: Option<PathBuf>,

    /// Per-approach scales on the control delays of auto's `valinor_control_delays`
    /// (`valinor_sif::control_scales`' JSON, a Valinor extension), written for these tiles:
    /// start-up fails if they don't match. Without them, the delays are the table's.
    #[arg(env, long)]
    control_scales: Option<PathBuf>,

    /// The address to listen on.
    #[arg(env, long, default_value = "0.0.0.0:8002")]
    listen: SocketAddr,

    /// How many requests to route at once (default: one per core).
    /// Each has its own path search storage; more requests wait.
    #[arg(env, long)]
    workers: Option<NonZeroUsize>,

    /// How long a request may take, waiting for a worker included, before it is a 504.
    #[arg(env, long, default_value = "60")]
    timeout_seconds: u64,

    /// The largest request body, in bytes (larger ones are a 413).
    #[arg(env, long, default_value = "16777216")]
    max_body_bytes: usize,

    /// A transit build directory (`valinor-transit-build`), to serve `/transit/...`.
    /// Without one, those paths are unknown, as any others are.
    #[arg(env, long)]
    transit_build: Option<PathBuf>,

    /// The feeds to load from the build, comma-separated by ID
    /// (default: every feed that compiled; an empty value means the same).
    #[arg(env, long, default_value = "")]
    transit_feeds: FeedList,

    /// The shared secret for feeding GTFS-RT to `PUT /transit/feeds/...`.
    /// Without one, real-time data can't be ingested and transit serves the schedule.
    #[arg(env, long)]
    transit_ingest_token: Option<String>,

    /// The longest access or egress leg a transit query may ask for, in seconds
    /// (longer ones are a 400), as Valhalla's service limits bound its other work.
    #[arg(env, long, default_value = "3600")]
    transit_max_walk_seconds: u32,
}

/// A comma-separated list of feed IDs; an empty value is no feeds at all, so no subset.
#[derive(Clone, Debug, Default)]
struct FeedList(Vec<String>);

impl FeedList {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn as_slice(&self) -> &[String] {
        &self.0
    }
}

impl FromStr for FeedList {
    type Err = core::convert::Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(Self(
            text.split(',')
                .filter(|feed| !feed.is_empty())
                .map(str::to_owned)
                .collect(),
        ))
    }
}

/// The tile sets to open: `--tiles`, or else the config's `mjolnir.tile_extract`
/// resolved against the config's directory.
fn tile_sets(cli: &Cli, config: &RouterConfig) -> anyhow::Result<Vec<PathBuf>> {
    if !cli.tiles.is_empty() {
        return Ok(cli.tiles.clone());
    }
    let directory = cli.config.parent().unwrap_or(Path::new("."));
    match config.tile_extract_in(directory) {
        Some(extract) => Ok(vec![extract]),
        None => bail!(
            "no tiles: pass --tiles, or name mjolnir.tile_extract in {}",
            cli.config.display()
        ),
    }
}

/// Opens transit, if a build was given, over the same tile sets as the router.
fn open_transit(cli: &Cli, tiles: &[PathBuf]) -> anyhow::Result<Option<transit::Transit>> {
    let Some(path) = cli.transit_build.as_deref() else {
        return Ok(None);
    };
    let feeds = (!cli.transit_feeds.is_empty()).then_some(cli.transit_feeds.as_slice());
    let build = TransitBuild::load(path, feeds)
        .with_context(|| format!("load the transit build {}", path.display()))?;
    // Absent tiles are expected for a device's partial download, not for a server.
    info!(
        "transit build {}: walking {} tiles read, {} absent, cycling {} read, {} absent",
        path.display(),
        build.report.tiles_read[0],
        build.report.tiles_absent[0],
        build.report.tiles_read[1],
        build.report.tiles_absent[1]
    );
    if build.report.tiles_absent.iter().any(|&absent| absent > 0) {
        warn!("some transfer tiles the loaded feeds need are absent: their stops have no walks");
    }
    let config = StreetConfig {
        limits: ServiceLimits {
            max_walk_seconds: cli.transit_max_walk_seconds,
            ..ServiceLimits::default()
        },
        ..StreetConfig::default()
    };
    let planner =
        StreetPlanner::from_build(build, tiles, config).context("open transit over the tiles")?;
    info!(
        "transit: {} feeds, from {}",
        planner.state().feeds().len(),
        path.display()
    );
    Ok(Some(transit::Transit::new(
        planner,
        cli.transit_ingest_token.clone(),
    )))
}

fn open(cli: &Cli) -> anyhow::Result<(Router, usize, Vec<PathBuf>)> {
    let json = std::fs::read_to_string(&cli.config)
        .with_context(|| format!("read {}", cli.config.display()))?;
    let mut config = RouterConfig::from_valhalla_json(&json)
        .with_context(|| format!("parse {}", cli.config.display()))?;
    if let Some(workers) = cli.workers {
        config.workspaces = workers;
    }
    let workers = config.workspaces.get();
    if let Some(path) = &cli.speed_profile {
        let started = std::time::Instant::now();
        let profile = SpeedProfile::read(path).context("load the speed profile")?;
        let delays: Vec<&str> = profile.regions_with_control_delays().collect();
        info!(
            "speed profile {} (version {}): regions {}; control delays from {} (loaded in \
             {:.1} ms)",
            path.display(),
            profile.version(),
            profile.region_names().collect::<Vec<_>>().join(", "),
            if delays.is_empty() {
                "the compiled-in table everywhere".to_owned()
            } else {
                format!(
                    "regions {} (the compiled-in table elsewhere)",
                    delays.join(", ")
                )
            },
            started.elapsed().as_secs_f64() * 1000.0
        );
        config.thor.speed_profile = Some(Arc::new(profile));
    }
    let scales = match &cli.control_scales {
        Some(path) => {
            let started = std::time::Instant::now();
            let scales = Arc::new(ControlScales::read(path).context("load the control scales")?);
            info!(
                "control scales {}: {} approaches for tile build {} (loaded in {:.1} ms)",
                path.display(),
                scales.len(),
                scales.tile_build_id(),
                started.elapsed().as_secs_f64() * 1000.0
            );
            config.thor.control_scales = Some(Arc::clone(&scales));
            Some(scales)
        }
        None => None,
    };
    let tiles = tile_sets(cli, &config)?;
    let router = Router::open(config, &tiles).context("open the tiles")?;
    if let Some(scales) = scales {
        let started = std::time::Instant::now();
        scales
            .verify(
                &router.tiles(),
                u64::from(router.tiles().build_id().value()),
            )
            .context("check the control scales against the tiles")?;
        info!(
            "control scales match the tiles (checked in {:.1} ms)",
            started.elapsed().as_secs_f64() * 1000.0
        );
        if !scales.has_tile_hashes() {
            warn!(
                "the control scales list no tile hashes, so nothing checks that these tiles' \
                 speeds were written with them (valinor-traffic stamp-control-scales)"
            );
        }
    }
    info!(
        "opened {} tiles of build {} from {}",
        router.tiles().tile_ids().count(),
        router.tiles().build_id().value(),
        tiles
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok((router, workers, tiles))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                // Colors only for a terminal, not in a container's log.
                .with_ansi(std::io::stderr().is_terminal())
                .with_writer(std::io::stderr)
                .with_filter(EnvFilter::from_default_env()),
        )
        .init();

    let (router, workers, tiles) = open(&cli)?;
    let transit = open_transit(&cli, &tiles)?;
    let state = Arc::new(
        app::AppState::new(router, workers, Duration::from_secs(cli.timeout_seconds))
            .with_transit(transit),
    );
    let listener = tokio::net::TcpListener::bind(cli.listen)
        .await
        .with_context(|| format!("listen on {}", cli.listen))?;
    info!("listening on {} with {workers} workers", cli.listen);
    axum::serve(listener, app::app(state, cli.max_body_bytes))
        .with_graceful_shutdown(shutdown())
        .await
        .context("serve")
}

/// Resolves on Ctrl-C or SIGTERM (what Kubernetes sends), for a graceful shutdown.
async fn shutdown() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            core::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => core::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = core::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => info!("Ctrl-C received; shutting down"),
        () = terminate => info!("SIGTERM received; shutting down"),
    }
}
