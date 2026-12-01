//! `valinor-trace-priors`: the nightly job of traffic priors from users' driving.
//! See the crate's README.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::Parser;
use tracing::warn;
use valinor_sif::speed_profile::SpeedProfile;
use valinor_trace_priors::constants::{HALF_LIFE_WEEKS, RETENTION_WEEKS};
use valinor_trace_priors::publish::{Published, publish};
use valinor_trace_priors::weeks::days_since_epoch;
use valinor_trace_priors::{JobConfig, run};
use valinor_trace_report::CalendarDate;

/// Prints a line to standard output, ignoring a closed pipe (`| head`, say): the files are
/// written by then, and the exit status still says what happened.
macro_rules! say {
    ($($arg:tt)*) => {{
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

/// [`say!`] to standard error.
macro_rules! warn_user {
    ($($arg:tt)*) => {{
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

/// Exit status when the new file scores worse than the file in service.
const REFUSED: u8 = 2;

/// Reads stored trace rows from a local mirror of the bucket and writes a priors file
/// (`<date>.json`) and, if it scores no worse than the file in service, `latest.json`.
#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    /// The mirror of the bucket: the directory holding `trace-priors/rows/`.
    #[arg(long)]
    rows: PathBuf,
    /// The date the job runs for (YYYY-MM-DD): the file's date, and the week rows age from.
    #[arg(long)]
    date: CalendarDate,
    /// Where to write `<date>.json` and `latest.json`.
    #[arg(long)]
    output: PathBuf,
    /// A speed profile to seed curve regions from (the bus-based priors: polygons or a grid);
    /// repeatable, the first covering a region and group winning.
    #[arg(long)]
    seed: Vec<PathBuf>,
    /// The priors file in service, for the check before publishing.
    #[arg(long)]
    current: Option<PathBuf>,
    /// Weeks of rows read, the run's own week included.
    #[arg(long, default_value_t = RETENTION_WEEKS)]
    retention_weeks: u32,
    /// Weeks for a week's rows to count half as much.
    #[arg(long, default_value_t = HALF_LIFE_WEEKS)]
    half_life_weeks: f64,
    /// The tiles' `k` in kilometres, with `--k-district-km`, instead of estimating `k` (for
    /// evaluations that hold data out themselves).
    #[arg(long, requires = "k_district_km")]
    k_tile_km: Option<f64>,
    /// The districts' `k` in kilometres, with `--k-tile-km`.
    #[arg(long, requires = "k_tile_km")]
    k_district_km: Option<f64>,
}

fn read_profile(path: &Path) -> Result<SpeedProfile> {
    SpeedProfile::read(path).with_context(|| format!("read the speed profile {}", path.display()))
}

fn main() -> Result<ExitCode> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let mut config = JobConfig::new(cli.rows, cli.date);
    config.retention_weeks = cli.retention_weeks;
    config.half_life_weeks = cli.half_life_weeks;
    config.fixed_k = cli.k_tile_km.zip(cli.k_district_km);
    for path in &cli.seed {
        // The name alone, so the file doesn't depend on where the seed was kept.
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        config.seeds.push((name, read_profile(path)?));
    }
    config.current = cli.current.as_deref().map(read_profile).transpose()?;
    let out = run(&config)?;
    let check = &out.check;
    if let Some(published) = check.current_published {
        let age = days_since_epoch(cli.date) - days_since_epoch(published);
        if age > 7 {
            warn!(
                published = %published,
                "the file in service is {age} days old: it may have learned from the held-out rows"
            );
        }
    }
    match (check.new, check.current) {
        (None, _) => say!(
            "check: not run, only {:.1} km held out; publishing",
            check.held_out_km
        ),
        (Some(new), None) => say!(
            "check: the new file scores {new:.4} on {:.1} km held out, nothing to compare; \
             publishing",
            check.held_out_km
        ),
        (Some(new), Some(current)) => say!(
            "check: the new file scores {new:.4}, the file in service {current:.4}, on {:.1} km \
             held out",
            check.held_out_km
        ),
    }
    match publish(&out, &cli.output)? {
        Published::Refused(path) => {
            warn_user!(
                "refusing to publish: the new file scores worse than the file in service; \
                 wrote it as {} for inspection, and left {} and latest.json alone",
                path.display(),
                out.file_name
            );
            Ok(ExitCode::from(REFUSED))
        }
        Published::Published(path) => {
            say!(
                "published {} ({:?}); latest.json names it",
                path.display(),
                out.written
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}
