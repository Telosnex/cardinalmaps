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
//! - `motorway-speeds` turns road-segment passages into mainline motorway car speeds by
//!   congestion ratio, for `write-separated --motorway-speeds` ([`motorway_speeds`]).
//! - `edge-context` computes the context prior's features for every edge of a tile set
//!   ([`edge_context`]), and `fit-context` fits the context correction to the separated prior on
//!   bus stretches ([`fit_context`]), for `write-separated --context`.
//! - `control-facts` classifies the controlled nodes bus shapes pass as auto costing's
//!   `valinor_control_delays` does ([`control_facts`]).
//! - `control-scales` estimates per-approach scales on that table's delays from passages, for
//!   the running inputs and `valinor-server --control-scales` ([`control_scales`]), and
//!   `stamp-control-scales` ties such a file to the tiles written with them.

mod context_graph;
mod control_facts;
mod control_scales;
mod edge_context;
mod fit_context;
mod fit_separated;
mod match_shapes;
mod motorway_speeds;
mod passages;
mod profile_check;
mod profile_feed;
mod project_pings;
mod ramp_caps;
mod ratios;
mod speed_profile;
mod stop_effects;
mod tile_facts;
mod travel_times;
mod write_separated;
mod write_speeds;

use std::num::NonZeroUsize;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use valinor_traffic::predicted::StoreTolerance;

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
        /// Fix the bus-stop terms at the `--stop-s-*` seconds per stop (by default the
        /// cross-route measurement) instead of fitting them: they come off each stretch's
        /// seconds, and the other terms are fitted on the rest.
        #[arg(long)]
        fixed_stop_seconds: bool,
        #[command(flatten)]
        stop_seconds: stop_effects::StopSecondsArgs,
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
    /// Per-approach scales on costing's control-delay table: the share of it each controlled
    /// approach bears, from passages, shrunk toward 1 by a weight chosen out of sample.
    ControlScales {
        /// The tile directory `control-facts` ran on (its graph IDs are the file's keys).
        #[arg(long)]
        tiles: PathBuf,
        /// `match-shapes`' `shape_edges.csv`.
        #[arg(long)]
        shape_edges: PathBuf,
        /// Default speeds by edge (`edge_id,speed_kph`), for the running floor.
        #[arg(long)]
        bus_edge_speeds: PathBuf,
        /// `control-facts`' output.
        #[arg(long)]
        control_facts: PathBuf,
        /// The fitted table (`slot,group,delay_s`) the running inputs take out.
        #[arg(long)]
        control_delays: PathBuf,
        /// `passages`' output directory (`stretches.parquet` and `passages/<day>.parquet`).
        #[arg(long)]
        passages: PathBuf,
        /// The agency's time zone, for passages' local dates (week parity).
        #[arg(long)]
        time_zone: String,
        /// Local dates to leave out (holidays), repeatable.
        #[arg(long = "exclude-date")]
        exclude_dates: Vec<jiff::civil::Date>,
        /// A shrinkage weight in passages, instead of the out-of-sample choice.
        #[arg(long)]
        shrinkage: Option<f64>,
        /// Where to write `control_scales.json`, `scales.csv`, and `report.txt`.
        #[arg(long)]
        out: PathBuf,
    },
    /// Record in a `control-scales` file the hashes of the tiles holding its approaches, as the
    /// tiles written with the scaled running inputs have them, so a server refuses the scales
    /// with other speeds.
    StampControlScales {
        /// `control-scales`' `control_scales.json`.
        #[arg(long)]
        scales: PathBuf,
        /// The tile directory `write-separated` wrote with the scaled running inputs.
        #[arg(long)]
        tiles: PathBuf,
        /// Where to write the stamped file.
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
        /// How closely each edge's stored profile must follow the speeds written, as a share
        /// of the speed (at least half a km/h): where plain compression rings further from
        /// them, or below 1 km/h, the stored coefficients are corrected
        /// (`predicted::fit_for_storage`). 0 stores plain compression.
        #[arg(long, default_value_t = StoreTolerance::DEFAULT.relative)]
        store_tolerance: f64,
        /// Make every hour's mean time, as routing decodes the profile, the hour's own:
        /// buckets linear in pace between hours with each hour's mean pace its own, and
        /// stored coefficients corrected for compression's smoothing. Off by default, which
        /// interpolates speed between hour centers and compresses it as it is (biased fast in
        /// time where an hour is slower than its neighbours).
        #[arg(long)]
        time_preserving_profiles: bool,
        #[command(flatten)]
        motorway: write_separated::MotorwayArgs,
        #[command(flatten)]
        context: write_separated::ContextArgs,
        /// How the bus-stop effect comes off covered edges' bus times: `per-stop`, what the
        /// scheduled stops of the shapes on each edge cost a bus (`--stop-effects`), or
        /// `per-km`, the fit's `bus_stop_s_per_km` on every covered kilometer (as before).
        #[arg(long, value_enum, default_value_t = write_separated::BusStopCorrection::PerStop)]
        bus_stop_correction: write_separated::BusStopCorrection,
        /// `stop-effects`' table, for `--bus-stop-correction per-stop`: it must come from the
        /// stretches `--ratios`' bus speeds were pooled from.
        #[arg(long)]
        stop_effects: Option<PathBuf>,
        /// The new tile directory (must not exist).
        #[arg(long)]
        out: PathBuf,
    },
    /// Write the priors-only model as a regional speed profile for costing
    /// (`valinor_sif::speed_profile`) instead of baking it into tiles.
    SpeedProfile(speed_profile::Args),
    /// Per edge and time bin, the pace scheduled bus stops add to `ratios`' bus time, by the
    /// shapes that stop there, for `write-separated --stop-effects`.
    StopEffects(stop_effects::Args),
    /// Car speeds on mainline motorway edges from road-keyed passages, by bus congestion
    /// ratio (`valinor_traffic::motorway`), for `write-separated --motorway-speeds`.
    MotorwaySpeeds(motorway_speeds::Args),
    /// The context prior's features for every edge of a tile set, over a window along its
    /// street, for `write-separated --context`.
    EdgeContext(edge_context::Args),
    /// Fit the context correction to the separated prior on bus stretches, for
    /// `write-separated --context-fit`.
    FitContext(fit_context::Args),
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
            fixed_stop_seconds,
            stop_seconds,
            out,
        } => fit_separated::run(
            &tiles,
            &shape_edges,
            &stops,
            &stretches,
            fixed_stop_seconds.then(|| stop_seconds.seconds()).as_ref(),
            &out,
        ),
        Command::ControlFacts {
            tiles,
            shape_edges,
            out,
        } => control_facts::run(&tiles, &shape_edges, &out),
        Command::StampControlScales { scales, tiles, out } => {
            control_scales::stamp(&scales, &tiles, &out)
        }
        Command::ControlScales {
            tiles,
            shape_edges,
            bus_edge_speeds,
            control_facts,
            control_delays,
            passages,
            time_zone,
            exclude_dates,
            shrinkage,
            out,
        } => control_scales::run(&control_scales::Options {
            tiles: &tiles,
            shape_edges: &shape_edges,
            bus_edge_speeds: &bus_edge_speeds,
            control_facts: &control_facts,
            control_delays: &control_delays,
            passages: &passages,
            time_zone: &time_zone,
            exclude_dates: &exclude_dates,
            shrinkage,
            out: &out,
        }),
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
            motorway,
            context,
            bus_stop_correction,
            stop_effects,
            store_tolerance,
            time_preserving_profiles,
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
            motorway: &motorway,
            context: &context,
            bus_stop_correction,
            stop_effects: stop_effects.as_deref(),
            store_tolerance: (store_tolerance > 0.0).then_some(StoreTolerance {
                relative: store_tolerance,
                ..StoreTolerance::DEFAULT
            }),
            time_preserving: time_preserving_profiles,
            out: &out,
        }),
        Command::SpeedProfile(args) => speed_profile::run(&args),
        Command::StopEffects(args) => stop_effects::run(&args),
        Command::MotorwaySpeeds(args) => motorway_speeds::run(&args),
        Command::EdgeContext(args) => edge_context::run(&args),
        Command::FitContext(args) => fit_context::run(&args),
    }
}
