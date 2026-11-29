//! Prototype pipeline for traffic speeds from historical GTFS-realtime vehicle positions.
//!
//! - `profile-feed` measures a feed's conventions, for the stages below that take
//!   `--feed-profile` ([`profile_feed`]).
//! - `match-shapes` matches each bus shape to the routing graph ([`match_shapes`]).
//! - `project-pings` places stops and vehicle reports along their trip's shape
//!   ([`project_pings`]).
//! - `travel-times` turns placed reports into per-edge travel times by time bin, with dwell
//!   taken out and near-side signal delay kept ([`travel_times`]).
//! - `ratios` turns those into congestion ratios per 200 m stretch and time bin ([`ratios`]).
//! - `passages` keeps every run's passage of every stretch instead, raw, one file per day, or
//!   of every road segment shared by the shapes along it (`--units road`) ([`passages`]).
//! - `write-speeds` writes a copy of a tile set with predicted speeds from them
//!   ([`write_speeds`]).
//! - `fit-separated` fits the separated model's regression on bus stretches
//!   ([`fit_separated`]), and `write-separated` writes a copy of a tile set with speeds from it
//!   ([`write_separated`]).
//! - `control-facts` classifies the controlled nodes bus shapes pass as auto costing's
//!   `valinor_control_delays` does ([`control_facts`]).

mod control_facts;
mod fit_separated;
mod match_shapes;
mod passages;
mod profile_feed;
mod project_pings;
mod ratios;
mod tile_facts;
mod travel_times;
mod write_separated;
mod write_speeds;

use std::num::NonZeroUsize;
use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "Traffic speeds from historical GTFS-realtime vehicle positions (prototype)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Measure a vehicle-positions feed against its static feed, and infer the conventions
    /// (stop sequence at a stop, where dwell comes from) the later stages follow.
    ProfileFeed {
        /// An unpacked static GTFS feed; repeat it for several versions of one agency's feed
        /// (each realtime trip resolves to the version in force on its service date).
        #[arg(long, required = true)]
        gtfs: Vec<PathBuf>,
        /// Where to write `feed_profile.json` and `feed_profile.txt`.
        #[arg(long)]
        out: PathBuf,
        /// gtfsrt.io vehicle-positions Parquet files, one per day (a few days are enough).
        #[arg(required = true)]
        positions: Vec<PathBuf>,
    },
    /// Match each bus shape to the routing graph.
    MatchShapes {
        /// An unpacked static GTFS feed; repeat it for several versions of one agency's feed
        /// (each realtime trip resolves to the version in force on its service date).
        #[arg(long, required = true)]
        gtfs: Vec<PathBuf>,
        /// The tile set's `valhalla.json` (for its `meili` section).
        #[arg(long)]
        valhalla_json: PathBuf,
        /// The tile directory.
        #[arg(long)]
        tiles: PathBuf,
        /// Where to write the outputs.
        #[arg(long)]
        out: PathBuf,
        /// Only these shapes (repeatable).
        #[arg(long = "shape")]
        shapes: Vec<String>,
        /// Worker threads (default: all cores).
        #[arg(long)]
        threads: Option<NonZeroUsize>,
        /// How many problem shapes go in the `GeoJSON` file.
        #[arg(long, default_value_t = 40)]
        worst: usize,
    },
    /// Place each trip's stops, and each vehicle report, along the trip's shape.
    ProjectPings {
        /// An unpacked static GTFS feed; repeat it for several versions of one agency's feed
        /// (each realtime trip resolves to the version in force on its service date).
        #[arg(long, required = true)]
        gtfs: Vec<PathBuf>,
        /// `profile-feed`'s `feed_profile.json`, for the feed's conventions.
        #[arg(long)]
        feed_profile: PathBuf,
        /// Where to write `stops.parquet` and `pings/<day>.parquet`.
        #[arg(long)]
        out: PathBuf,
        /// gtfsrt.io vehicle-positions Parquet files, one per day, named by day.
        #[arg(required = true)]
        positions: Vec<PathBuf>,
    },
    /// Per-edge travel times by time bin, with dwell taken out.
    TravelTimes {
        /// `match-shapes`' `shape_edges.csv`.
        #[arg(long)]
        shape_edges: PathBuf,
        /// `project-pings`' output directory.
        #[arg(long)]
        projected: PathBuf,
        /// `profile-feed`'s `feed_profile.json`, for the feed's conventions.
        #[arg(long)]
        feed_profile: PathBuf,
        /// The agency's time zone, for time bins.
        #[arg(long)]
        time_zone: String,
        /// Where to write the outputs.
        #[arg(long)]
        out: PathBuf,
    },
    /// Congestion ratios per 200 m stretch and time bin, and per edge.
    Ratios {
        /// `match-shapes`' `shape_edges.csv`.
        #[arg(long)]
        shape_edges: PathBuf,
        /// `travel-times`' output directory.
        #[arg(long)]
        travel_times: PathBuf,
        /// `scripts/bus-lane-ways.sh` output, to mark stretches where buses have a lane of
        /// their own.
        #[arg(long)]
        bus_lane_ways: Option<PathBuf>,
        /// Where to write the outputs.
        #[arg(long)]
        out: PathBuf,
    },
    /// Every run's passage of every stretch it covers whole, raw, one file per day.
    Passages {
        /// `match-shapes`' `shape_edges.csv`.
        #[arg(long)]
        shape_edges: PathBuf,
        /// `project-pings`' output directory.
        #[arg(long)]
        projected: PathBuf,
        /// `profile-feed`'s `feed_profile.json`, for the feed's conventions.
        #[arg(long)]
        feed_profile: PathBuf,
        /// The agency's time zone, for the passages' local weekday and hour.
        #[arg(long)]
        time_zone: String,
        /// `scripts/bus-lane-ways.sh` output, to break stretches where buses have a lane of
        /// their own (as `ratios` does; give it the same list).
        #[arg(long)]
        bus_lane_ways: Option<PathBuf>,
        /// Days processed at once (default: the cores, at most 8; each holds a day's
        /// passages in memory).
        #[arg(long)]
        threads: Option<NonZeroUsize>,
        /// What passages are over: each shape's stretches, or road segments shared by every
        /// shape along them.
        #[arg(long, value_enum, default_value_t = passages::Units::Stretch)]
        units: passages::Units,
        /// Where to write the outputs.
        #[arg(long)]
        out: PathBuf,
    },
    /// Write a copy of a tile set with predicted speeds from the ratios.
    WriteSpeeds {
        /// The tile directory to start from (left untouched).
        #[arg(long)]
        tiles: PathBuf,
        /// `ratios`' output directory.
        #[arg(long)]
        ratios: PathBuf,
        /// The agency's static GTFS feed, whose stops bound the area that gets speeds.
        #[arg(long)]
        gtfs: PathBuf,
        /// How far past the stops' bounding box to go, in degrees.
        #[arg(long, default_value_t = 0.02)]
        margin_deg: f64,
        /// Seconds of free-flow delay to add to each edge ending at a traffic signal, beyond
        /// what costing already charges there (0 for none).
        #[arg(long, default_value_t = 0.0, conflicts_with = "signal_profiles")]
        signal_delay_s: f64,
        /// `travel-times`' `signals.csv`: add the bus-measured night delay at signals on
        /// each edge's road class instead of a fixed delay.
        #[arg(long)]
        signal_profiles: Option<PathBuf>,
        /// With `--signal-profiles`, which kinds of signals to measure (comma-separated:
        /// `lone`, `stop_nearby`, `signal_nearby`, `both`); all of them when empty.
        #[arg(long, value_delimiter = ',')]
        signal_settings: Vec<String>,
        /// With `--signal-profiles`, the seconds costing already charges at a signal, taken
        /// off the measured delay.
        #[arg(long, default_value_t = 2.0)]
        costing_signal_s: f64,
        /// The new tile directory (must not exist).
        #[arg(long)]
        out: PathBuf,
    },
    /// Fit the separated model's regression on bus stretches: per road class and time bin,
    /// for `write-separated --fit`.
    FitSeparated {
        /// The tile directory (read only), for edges' default speeds and crossing roads.
        #[arg(long)]
        tiles: PathBuf,
        /// `match-shapes`' `shape_edges.csv`.
        #[arg(long)]
        shape_edges: PathBuf,
        /// `travel-times`' `stops.csv`.
        #[arg(long)]
        stops: PathBuf,
        /// `ratios`' `stretch_ratios.parquet`.
        #[arg(long)]
        stretches: PathBuf,
        /// Where to write the regression table (CSV).
        #[arg(long)]
        out: PathBuf,
    },
    /// Classify each controlled node bus shapes pass as costing's control delays do.
    ControlFacts {
        #[arg(long)]
        tiles: PathBuf,
        #[arg(long)]
        shape_edges: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Write a copy of a tile set with predicted speeds from the separated model: bus times
    /// less the bus-stop effect where buses were seen, the class's running pace plus control
    /// delays elsewhere.
    WriteSeparated {
        /// The tile directory to start from (left untouched).
        #[arg(long)]
        tiles: PathBuf,
        /// `ratios`' output directory (for `edge_ratios.parquet`'s bus speeds).
        #[arg(long)]
        ratios: PathBuf,
        /// The regression table: per road class, day type, and hour.
        #[arg(long)]
        fit: PathBuf,
        /// The agency's static GTFS feed, whose stops bound the area that gets speeds.
        #[arg(long)]
        gtfs: PathBuf,
        /// How far past the stops' bounding box to go, in degrees.
        #[arg(long, default_value_t = 0.02)]
        margin_deg: f64,
        /// Road classes that take a plain factor on their default speed where buses weren't
        /// seen, instead of the regression (comma-separated, as in the tiles: `Motorway`).
        #[arg(long, value_delimiter = ',', default_value = "Motorway")]
        factor_classes: Vec<String>,
        /// On covered edges, fill bins buses didn't measure from the prior at the edge's own
        /// level (`separated::fill_with_level`) instead of the prior as it is. Off by default:
        /// per-edge levels are noisy where the prior puts a signal's delay on one short edge
        /// and bus times spread it over a stretch.
        #[arg(long)]
        edge_level: bool,
        /// Write running speeds only, for auto costing's `valinor_control_delays`: no control
        /// delay on uncovered edges, and costing's light time not taken off. Pair it with
        /// `--ratios` whose bus speeds have the fitted control delays taken out.
        #[arg(long)]
        running_speed: bool,
        /// Ignore the buses seen on each edge: every edge takes its class's prior by bin
        /// (missing hours interpolated from neighbouring ones), as if no bus covered it.
        #[arg(long)]
        priors_only: bool,
        /// With `--priors-only`, road classes that get no speeds and keep the tile's default
        /// (comma-separated, as in the tiles; empty for none). Bus stretches on service roads
        /// are transit centers and bus-only links, not the driveways and parking aisles most
        /// car service roads are.
        #[arg(long, value_delimiter = ',', default_value = "ServiceOther")]
        default_classes: Vec<String>,
        /// The new tile directory (must not exist).
        #[arg(long)]
        out: PathBuf,
    },
}

#[expect(clippy::too_many_lines, reason = "one match arm per subcommand")]
fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    match Cli::parse().command {
        Command::ProfileFeed {
            gtfs,
            out,
            positions,
        } => profile_feed::run(&gtfs, &out, &positions),
        Command::MatchShapes {
            gtfs,
            valhalla_json,
            tiles,
            out,
            shapes,
            threads,
            worst,
        } => match_shapes::run(&gtfs, &valhalla_json, tiles, &out, &shapes, threads, worst),
        Command::ProjectPings {
            gtfs,
            feed_profile,
            out,
            positions,
        } => project_pings::run(&gtfs, &feed_profile, &out, &positions),
        Command::TravelTimes {
            shape_edges,
            projected,
            feed_profile,
            time_zone,
            out,
        } => travel_times::run(&shape_edges, &projected, &feed_profile, &time_zone, &out),
        Command::Ratios {
            shape_edges,
            travel_times,
            bus_lane_ways,
            out,
        } => ratios::run(&shape_edges, &travel_times, bus_lane_ways.as_deref(), &out),
        Command::Passages {
            shape_edges,
            projected,
            feed_profile,
            time_zone,
            bus_lane_ways,
            threads,
            units,
            out,
        } => passages::run(
            &shape_edges,
            &projected,
            &feed_profile,
            &time_zone,
            bus_lane_ways.as_deref(),
            threads,
            units,
            &out,
        ),
        Command::WriteSpeeds {
            tiles,
            ratios,
            gtfs,
            margin_deg,
            signal_delay_s,
            signal_profiles,
            signal_settings,
            costing_signal_s,
            out,
        } => {
            let delay = match signal_profiles {
                Some(path) => {
                    write_speeds::night_signal_delays(&path, &signal_settings, costing_signal_s)?
                }
                None => write_speeds::SignalDelay::Fixed(signal_delay_s),
            };
            write_speeds::run(&tiles, &ratios, &gtfs, margin_deg, &delay, &out)
        }
        Command::FitSeparated {
            tiles,
            shape_edges,
            stops,
            stretches,
            out,
        } => fit_separated::run(&tiles, &shape_edges, &stops, &stretches, &out),
        Command::ControlFacts {
            tiles,
            shape_edges,
            out,
        } => control_facts::run(&tiles, &shape_edges, &out),
        Command::WriteSeparated {
            tiles,
            ratios,
            fit,
            gtfs,
            margin_deg,
            factor_classes,
            edge_level,
            running_speed,
            priors_only,
            default_classes,
            out,
        } => write_separated::run(&write_separated::Options {
            tiles: &tiles,
            ratios: &ratios,
            fit: &fit,
            gtfs: &gtfs,
            margin_deg,
            factor_classes: &factor_classes,
            edge_level,
            running_speed,
            priors_only,
            default_classes: &default_classes,
            out: &out,
        }),
    }
}
