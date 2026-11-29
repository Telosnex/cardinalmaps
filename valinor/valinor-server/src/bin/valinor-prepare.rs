//! Assembles a transit build's prepared files, then exits.
//!
//! `valinor-server --transit-build DIR --transit-feeds ...` makes them on its first start if
//! they are missing. This does that step alone, so it can run where there is memory to spare,
//! and the files can be copied to the server.
//!
//! ```text
//! valinor-prepare BUILD_DIR [FEEDS_FILE] [--tiles TILE_DIR]
//! ```
//!
//! `FEEDS_FILE` lists feed IDs one per line; without it, every compiled feed is prepared.
//! Use the same feeds as the server: a file's name includes the feed set.
//!
//! Without `--tiles`: the transfer tables, which need only the build. With `--tiles`, also the
//! stop attachments, which read the street tile of every stop.

use anyhow::Context;
use std::path::PathBuf;
use std::time::Instant;
use valinor_transit_plan::{StreetConfig, StreetPlanner, TransitBuild};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let usage = "usage: valinor-prepare BUILD_DIR [FEEDS_FILE] [--tiles TILE_DIR]";
    let mut positional = Vec::new();
    let mut tiles = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--tiles" {
            tiles = Some(PathBuf::from(args.next().context(usage)?));
        } else {
            positional.push(PathBuf::from(arg));
        }
    }
    let directory = positional.first().context(usage)?.clone();
    let feeds = match positional.get(1) {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("read {}", path.display()))?;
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
    let build = TransitBuild::load(&directory, feeds.as_deref())
        .with_context(|| format!("prepare {}", directory.display()))?;
    println!(
        "transfer tables of {} feeds ready in {:.0}s: tiles read {:?}, absent {:?}",
        feeds
            .as_ref()
            .map_or_else(|| "all".to_owned(), |f| f.len().to_string()),
        started.elapsed().as_secs_f64(),
        build.report.tiles_read,
        build.report.tiles_absent,
    );
    if let Some(tiles) = tiles {
        let started = Instant::now();
        let planner = StreetPlanner::from_build(build, &[tiles], StreetConfig::default())
            .context("open the build over the tiles")?;
        planner
            .prepare_attachments(&directory.join("prepared"))
            .context("prepare stop attachments")?;
        println!(
            "stop attachments ready in {:.0}s",
            started.elapsed().as_secs_f64()
        );
    }
    Ok(())
}
