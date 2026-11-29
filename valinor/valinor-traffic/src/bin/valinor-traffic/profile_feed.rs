//! `profile-feed`: measures a vehicle-positions feed against its static feed and infers the
//! conventions later stages follow (see `valinor_traffic::feed_profile`).
//!
//! Writes:
//! - `feed_profile.json`: the conventions, the notes behind them, and every measurement; give it
//!   to `project-pings`, `travel-times`, and `passages` as `--feed-profile`;
//! - `feed_profile.txt`: the same, for reading.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use valinor_traffic::feed_profile::{Profiler, summary};
use valinor_traffic::gtfs::FeedSet;
use valinor_traffic::vehicle_positions::read_raw;

pub(crate) fn run(gtfs: &[PathBuf], out: &Path, positions: &[PathBuf]) -> anyhow::Result<()> {
    let set = FeedSet::read(gtfs).context("reading the GTFS feed")?;
    let mut profiler = Profiler::new(&set);
    for path in positions {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| anyhow!("no file name in {}", path.display()))?;
        let rows = read_raw(path).with_context(|| format!("reading {}", path.display()))?;
        tracing::info!("{name}: {} rows", rows.len());
        profiler.add_day(name, &rows);
    }
    let profile = profiler.finish();
    std::fs::create_dir_all(out)?;
    let json = serde_json::to_string_pretty(&profile)?;
    std::fs::write(out.join("feed_profile.json"), json + "\n")?;
    let text = summary(&profile);
    std::fs::write(out.join("feed_profile.txt"), &text)?;
    print!("{text}");
    Ok(())
}
