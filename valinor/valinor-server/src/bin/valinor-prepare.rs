//! Assembles a transit build's prepared transfer tables, then exits.
//!
//! `valinor-server --transit-build DIR --transit-feeds ...` assembles them on its first open
//! if they are missing. This does that step alone, without street tiles, so it can run on a
//! machine with enough memory and the tables can be copied to the server.
//!
//! ```text
//! valinor-prepare BUILD_DIR [FEEDS_FILE]
//! ```
//!
//! `FEEDS_FILE` lists feed IDs one per line; without it, every compiled feed is prepared.
//! Use the same feeds as the server: a table's file name includes the feed set.

use anyhow::Context;
use std::path::PathBuf;
use std::time::Instant;
use valinor_transit_plan::TransitBuild;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let directory = PathBuf::from(
        args.next()
            .context("usage: valinor-prepare BUILD_DIR [FEEDS_FILE]")?,
    );
    let feeds = match args.next() {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("read {}", PathBuf::from(&path).display()))?;
            Some(
                text.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            )
        }
        None => None,
    };
    let started = Instant::now();
    let report = TransitBuild::prepare(&directory, feeds.as_deref())
        .with_context(|| format!("prepare {}", directory.display()))?;
    println!(
        "prepared {} feeds in {:.0}s: tiles read {:?}, absent {:?}",
        feeds
            .as_ref()
            .map_or_else(|| "all".to_owned(), |f| f.len().to_string()),
        started.elapsed().as_secs_f64(),
        report.tiles_read,
        report.tiles_absent,
    );
    Ok(())
}
