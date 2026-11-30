//! Converts the bus trial's per-session rows (`valinor-traffic/eval/trace_priors/prep.py`'s
//! `session_rows.parquet`) into the stored Parquet layout the job reads, to run the job on bus
//! data. Not part of the job: an evaluation aid.
//!
//! Each session row becomes the row a phone would have stored: its signalled and unsignalled
//! parts merged (the phone's key has no signal flag), its default speed its metres over its
//! default seconds, its pace bin from its clamped running
//! seconds over its default seconds, its hour of week moved to start on Sunday (the trial's
//! started on Monday), and its week the ISO week of its day (the trial's day 0 is Monday
//! 2026-09-07, so its weeks are ISO weeks). Bus-lane rows are left out, as in the trial. Rows a
//! phone couldn't send (failing `SpeedRow::check`, mostly short rows whose whole seconds fall out
//! of their bins) are dropped and counted.
//!
//! ```sh
//! cargo run --release -p valinor-trace-priors --example bus_trial_rows -- \
//!     SESSION_ROWS.parquet OUT_DIR [all|even|odd]
//! ```
//!
//! `even` or `odd` keeps only the trial's weeks of that parity (its `week`, day / 7), the two
//! folds of `learn.py` and `district.py`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::Path;

use anyhow::{Context, Result, bail};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float64Type, Int8Type, Int16Type, Int64Type, UInt32Type};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use valinor_trace_report::storage::{ObjectKey, PartName, Released, write_parquet};
use valinor_trace_report::{
    CalendarDate, Cell, DefaultKph, DistrictIndex, HourOfWeek, IsoWeek, PaceBin, RoadClass,
    RoutingRelease, SpeedRow, Table, TileId,
};

/// The trial's day 0 (`common.DAY0`), a Monday, as days since 1970-01-01.
const DAY0: i64 = 20_703;
/// The routing release every converted row names: a stand-in, the trial's first day. The bus
/// passages were matched to the King County tiles of that autumn, which have no release name of
/// their own; the job only counts rows by release.
const TRIAL_RELEASE: &str = "2026-09-07";

/// The trial's class codes (`common.CLASSES`).
const CLASSES: [RoadClass; 8] = RoadClass::ALL;

fn civil_from_days(z: i64) -> Option<CalendarDate> {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    CalendarDate::new(
        u16::try_from(y).ok()?,
        u8::try_from(m).ok()?,
        u8::try_from(d).ok()?,
    )
}

/// A phone row's key within a session.
type Key = (i16, i16, i64, i64, i8, i8);

#[derive(Default)]
struct Sums {
    metres: f64,
    seconds: f64,
    default_s: f64,
}

#[derive(Default)]
struct Counts {
    rows: u64,
    lane: u64,
    other_fold: u64,
    bad: u64,
    written: u64,
}

fn whole(x: f64) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "non-negative; float to int casts saturate, and checks refuse the large"
    )]
    let w = x.round().max(0.0) as u32;
    w
}

fn flush(
    session: &mut BTreeMap<Key, Sums>,
    weeks: &mut BTreeMap<IsoWeek, Vec<Released<SpeedRow>>>,
    counts: &mut Counts,
) -> Result<()> {
    let release: RoutingRelease = TRIAL_RELEASE.parse()?;
    for ((day, how, tile, cell, class, _default_speed_bin), s) in std::mem::take(session) {
        let date = civil_from_days(DAY0 + i64::from(day)).context("a date")?;
        let tile_id = TileId::try_new(u32::try_from(tile)?)?;
        let district = DistrictIndex::try_new(u8::try_from(cell - tile * 16)?)?;
        let hour = HourOfWeek::try_new(u8::try_from((i64::from(how) + 24) % 168)?)?;
        let ratio = if s.default_s > 0.0 {
            (s.seconds / s.default_s).max(1.0)
        } else {
            counts.bad += 1;
            continue;
        };
        // The row's default speed: its metres over its default seconds, to whole km/h (a row
        // of several segments takes their length-weighted harmonic mean, so its default time
        // stays its own).
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 1 to 255"
        )]
        let kph = (3.6 * s.metres / s.default_s).round().clamp(1.0, 255.0) as u8;
        let row = SpeedRow {
            cell: Cell::District(tile_id, district),
            class: CLASSES[usize::try_from(class)?],
            default_kph: DefaultKph::try_new(kph)?,
            hour_of_week: hour,
            pace_bin: PaceBin::of_ratio(ratio).context("a pace bin")?,
            metres: whole(s.metres),
            seconds: whole(s.seconds),
        };
        if row.check().is_err() {
            counts.bad += 1;
            continue;
        }
        weeks.entry(date.iso_week()).or_default().push(Released {
            routing_release: release,
            row,
        });
        counts.written += 1;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let (Some(input), Some(out)) = (args.get(1), args.get(2)) else {
        bail!("usage: bus_trial_rows SESSION_ROWS.parquet OUT_DIR [all|even|odd]");
    };
    let fold = match args.get(3).map(String::as_str) {
        None | Some("all") => None,
        Some("even") => Some(0),
        Some("odd") => Some(1),
        Some(other) => bail!("the fold {other:?} isn't all, even, or odd"),
    };
    let file = File::open(input).with_context(|| format!("open {input}"))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let columns = [
        "session",
        "day",
        "week",
        "how",
        "tile",
        "cell",
        "class_code",
        "dbin",
        "lane",
        "metres",
        "run_s_clamped",
        "default_s",
    ];
    let mask = ProjectionMask::columns(builder.parquet_schema(), columns);
    let reader = builder.with_projection(mask).build()?;
    let mut weeks: BTreeMap<IsoWeek, Vec<Released<SpeedRow>>> = BTreeMap::new();
    let mut session: BTreeMap<Key, Sums> = BTreeMap::new();
    let mut current: Option<u32> = None;
    let mut counts = Counts::default();
    for batch in reader {
        let batch = batch?;
        let col = |name: &str| batch.column_by_name(name).context(name.to_owned());
        let sessions = col("session")?.as_primitive::<UInt32Type>();
        let days = col("day")?.as_primitive::<Int16Type>();
        let trial_weeks = col("week")?.as_primitive::<Int16Type>();
        let hows = col("how")?.as_primitive::<Int16Type>();
        let tiles = col("tile")?.as_primitive::<Int64Type>();
        let cells = col("cell")?.as_primitive::<Int64Type>();
        let classes = col("class_code")?.as_primitive::<Int8Type>();
        let dbins = col("dbin")?.as_primitive::<Int8Type>();
        let lanes = col("lane")?.as_boolean();
        let metres = col("metres")?.as_primitive::<Float64Type>();
        let seconds = col("run_s_clamped")?.as_primitive::<Float64Type>();
        let defaults = col("default_s")?.as_primitive::<Float64Type>();
        for i in 0..batch.num_rows() {
            counts.rows += 1;
            let s = sessions.value(i);
            if current != Some(s) {
                if current.is_some_and(|c| c > s) {
                    bail!("the session rows aren't sorted by session");
                }
                flush(&mut session, &mut weeks, &mut counts)?;
                current = Some(s);
            }
            if lanes.value(i) {
                counts.lane += 1;
                continue;
            }
            if fold.is_some_and(|f| i32::from(trial_weeks.value(i)).rem_euclid(2) != f) {
                counts.other_fold += 1;
                continue;
            }
            let key = (
                days.value(i),
                hows.value(i),
                tiles.value(i),
                cells.value(i),
                classes.value(i),
                dbins.value(i),
            );
            let sums = session.entry(key).or_default();
            sums.metres += metres.value(i);
            sums.seconds += seconds.value(i);
            sums.default_s += defaults.value(i);
        }
    }
    flush(&mut session, &mut weeks, &mut counts)?;
    for (week, rows) in &weeks {
        // A name from the week alone, so the same input writes the same files.
        let name = format!(
            "{:016x}",
            u64::from(week.year()) * 100 + u64::from(week.week())
        );
        let key = ObjectKey::new(Table::Speed, *week, PartName::try_new(name)?);
        let path = Path::new(out).join(key.to_string());
        fs::create_dir_all(path.parent().context("a parent")?)?;
        let file = File::create(&path).with_context(|| format!("create {}", path.display()))?;
        write_parquet(*week, rows, file)?;
        println!("{key}: {} rows", rows.len());
    }
    println!(
        "{} session rows: {} in bus lanes, {} of the other fold left out; {} phone rows written, \
         {} a phone couldn't send dropped",
        counts.rows, counts.lane, counts.other_fold, counts.written, counts.bad
    );
    Ok(())
}
