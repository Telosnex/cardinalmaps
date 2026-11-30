//! The nightly job, start to end: read the rows, fit, write the file, and check it.
//!
//! [`run`] is deterministic: the same part files, seeds, and [`JobConfig`] give the same file,
//! byte for byte. The run date is a setting, never the clock.
//!
//! # The check before publishing
//!
//! Rows filed in the run's week on one local day, and rows filed in the week before on one day,
//! are set aside and never learned from in this run ([`crate::weeks::holdout_day`] picks the day,
//! turning from week to week). The new file, and the file in service if given, are scored on them
//! ([`crate::score`]), and the new file passes if it scores no worse.
//!
//! What is held out is a whole session or none of it, nearly: a session is one upload, so all
//! its rows are filed in one week, and a day of the check runs from 04:00 to 04:00 local time
//! ([`crate::weeks::check_day`]), so only a session driven across 04:00 is split, its rows
//! before 04:00 held out and those after learned (or the other way round). Few drives are under
//! way then, and a split session only lends the new file a little of its own noise. A session
//! filed in the week after it was driven (a Sunday night drive uploaded on Monday, say) belongs
//! to its filing week's held-out day: the day is a day of the hour of week, whatever the week.
//!
//! Two weeks, not just the newest, so that the file in service hasn't learned from the rows it
//! is scored on: a file made earlier in this week, or late in the last, held out the same days,
//! and every row filed in this week arrived after any file of the last week was made. That holds
//! while the file in service is under a week old; [`Check::current_published`] says when it is
//! older. Under [`MIN_CHECK_KM`] of held-out driving, the check doesn't run.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::json;
use thiserror::Error;
use tracing::info;
use valinor_sif::speed_profile::{
    GridProblem, PointerError, SpeedProfile, SpeedProfileError, SpeedProfilePointer,
};
use valinor_trace_report::{CalendarDate, ControlRow, IsoWeek, RoutingRelease, SpeedRow, Weekday};

use crate::constants::{
    GROUP_CARRY, HALF_LIFE_WEEKS, K_CONTROL_APPROACHES, K_CURVE_HOUR_KM, K_REGION_KM, K_SEED_KM,
    MIN_CHECK_KM, MIN_DIFFERENCE, MIN_REGION_GROUP_KM, RETENTION_WEEKS, round,
};
use crate::controls::multipliers;
use crate::observe::{Totals, Variant};
use crate::output::{Written, grid};
use crate::pace::{CAPPED_SPREAD, FULL_SPREAD, REJECT_SPREAD};
use crate::read::{ReadError, accepts_release, list_parts, read_part};
use crate::score::score;
use crate::seed::Seed;
use crate::shrink::{KChoice, KEstimate, curves, estimate_k, fit_all, region_group_km};
use crate::weeks::{age, check_day, decay_weight, holdout_day, week_number};

/// What a run reads and how.
#[derive(Clone, Debug)]
pub struct JobConfig {
    /// The mirror of the bucket: the directory holding `trace-priors/rows/`.
    pub rows: PathBuf,
    /// The date the job runs for: the file's `published` date, and the week rows age from.
    pub run_date: CalendarDate,
    /// Weeks of rows read, the run's own week included.
    pub retention_weeks: u32,
    /// Weeks for a week's rows to count half as much.
    pub half_life_weeks: f64,
    /// Seed profiles (the bus-based priors), with names for the file's source description;
    /// the first covering a region and group wins.
    pub seeds: Vec<(String, SpeedProfile)>,
    /// The file in service, for the check before publishing.
    pub current: Option<SpeedProfile>,
    /// `k` for tiles and districts, in kilometres, instead of estimating it: for evaluations
    /// that hold data out themselves (the file then says `k` wasn't estimated).
    pub fixed_k: Option<(f64, f64)>,
}

impl JobConfig {
    /// A run with the default constants, no seed, and nothing in service.
    #[must_use]
    pub fn new(rows: PathBuf, run_date: CalendarDate) -> Self {
        Self {
            rows,
            run_date,
            retention_weeks: RETENTION_WEEKS,
            half_life_weeks: HALF_LIFE_WEEKS,
            seeds: Vec::new(),
            current: None,
            fixed_k: None,
        }
    }
}

/// A failure of the job.
#[derive(Debug, Error)]
pub enum JobError {
    /// The rows couldn't be read.
    #[error(transparent)]
    Read(#[from] ReadError),
    /// A part file is filed in a week after the run's.
    #[error(
        "read {key}: it is filed in {week}, after the run date's week {run_week} \
         (is the run date right?)"
    )]
    FutureWeek {
        key: String,
        week: IsoWeek,
        run_week: IsoWeek,
    },
    /// The settings are out of range.
    #[error("run the job: {0}")]
    Config(String),
    /// Nothing to write, or a value out of range.
    #[error("build the priors file's grid: {0}")]
    Grid(#[from] GridProblem),
    /// The file couldn't be written or read back.
    #[error("write the priors file: {0}")]
    Profile(#[from] SpeedProfileError),
    /// The pointer to the file couldn't be made.
    #[error("write the pointer to the priors file: {0}")]
    Pointer(#[from] PointerError),
}

/// The result of the check before publishing.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    /// Kilometres of held-out driving.
    pub held_out_km: f64,
    /// The new file's score, if the check ran.
    pub new: Option<f64>,
    /// The file in service's score, if the check ran and one was given.
    pub current: Option<f64>,
    /// The file in service's date, if it has one.
    pub current_published: Option<CalendarDate>,
}

impl Check {
    /// Whether the check ran.
    #[must_use]
    pub fn ran(&self) -> bool {
        self.new.is_some()
    }

    /// Whether the new file may be published: it scores no worse than the file in service,
    /// or there is nothing to compare.
    #[must_use]
    pub fn passes(&self) -> bool {
        match (self.new, self.current) {
            (Some(new), Some(current)) => new <= current,
            _ => true,
        }
    }
}

/// What a run made.
#[derive(Clone, Debug)]
pub struct JobOutput {
    /// The dated file's name, `<date>.json`.
    pub file_name: String,
    /// The dated file.
    pub json: String,
    /// The pointer to write as `latest.json` if the check passes.
    pub pointer: SpeedProfilePointer,
    /// The check before publishing.
    pub check: Check,
    /// What went into the grid.
    pub written: Written,
}

/// A day's name, for the source description.
const fn day_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Sunday => "sunday",
        Weekday::Monday => "monday",
        Weekday::Tuesday => "tuesday",
        Weekday::Wednesday => "wednesday",
        Weekday::Thursday => "thursday",
        Weekday::Friday => "friday",
        Weekday::Saturday => "saturday",
    }
}

/// The week before a week.
fn previous_week(week: IsoWeek) -> Option<IsoWeek> {
    let (year, w) = (week.year(), week.week());
    if w > 1 {
        IsoWeek::new(year, w - 1)
    } else {
        let year = year.checked_sub(1)?;
        IsoWeek::new(year, 53).or_else(|| IsoWeek::new(year, 52))
    }
}

/// A `k` choice for the source description, rounded.
fn k_json(k: &KChoice) -> serde_json::Value {
    json!({
        "km": k.km,
        "estimated": k.estimated,
        "candidates": k.candidates.iter().map(|&(k, e)| json!([k, round(e)])).collect::<Vec<_>>(),
        "scored_km": round(k.scored_km),
    })
}

/// Runs the job (see the module documentation).
///
/// # Errors
///
/// Fails if the rows can't be read or a part is filed after the run's week, if the settings are
/// out of range, or if there is nothing to write (no seed, and too little driving).
#[expect(
    clippy::too_many_lines,
    reason = "the job's steps in order, each short"
)]
pub fn run(config: &JobConfig) -> Result<JobOutput, JobError> {
    if config.retention_weeks == 0 {
        return Err(JobError::Config(
            "the retention must be at least a week".to_owned(),
        ));
    }
    if !(config.half_life_weeks.is_finite() && config.half_life_weeks > 0.0) {
        return Err(JobError::Config(format!(
            "the half-life of {} weeks isn't a positive number",
            config.half_life_weeks
        )));
    }
    if let Some((tile, district)) = config.fixed_k
        && !([tile, district].iter().all(|k| k.is_finite() && *k >= 0.0))
    {
        return Err(JobError::Config(format!(
            "the fixed k of {tile} and {district} km aren't numbers of kilometres"
        )));
    }
    let run_week = config.run_date.iso_week();
    let held_weeks: Vec<(IsoWeek, Weekday)> = [Some(run_week), previous_week(run_week)]
        .into_iter()
        .flatten()
        .map(|w| (w, holdout_day(w)))
        .collect();
    let parts = list_parts(&config.rows)?;
    let mut totals = Totals::default();
    let (mut speed_rows, mut control_rows, mut held_rows) = (0u64, 0u64, 0u64);
    let mut weeks = BTreeSet::new();
    let mut releases: BTreeMap<String, [u64; 2]> = BTreeMap::new();
    for part in &parts {
        let week = part.key.week();
        let age = age(run_week, week);
        if age < 0 {
            return Err(JobError::FutureWeek {
                key: part.key.to_string(),
                week,
                run_week,
            });
        }
        if age >= i64::from(config.retention_weeks) {
            continue;
        }
        weeks.insert(week);
        let weight = decay_weight(age, config.half_life_weeks);
        let held_day = held_weeks.iter().find(|(w, _)| *w == week).map(|&(_, d)| d);
        // Rows by routing release, and whether they were learned from.
        let mut count_release = |release: RoutingRelease| {
            let name = release.to_string();
            let accepted = accepts_release(release);
            let counts = releases.entry(name).or_insert([0u64; 2]);
            counts[usize::from(!accepted)] += 1;
            accepted
        };
        match part.key.table() {
            valinor_trace_report::Table::Speed => {
                let fold = usize::from(week_number(week).rem_euclid(2) == 1);
                read_part::<SpeedRow>(part, |stored| {
                    if !count_release(stored.routing_release) {
                        return;
                    }
                    let row = stored.row;
                    if held_day == Some(check_day(row.hour_of_week)) {
                        totals.hold_out(&row);
                        held_rows += 1;
                    } else {
                        totals.add_speed(&row, weight, fold);
                        speed_rows += 1;
                    }
                })?;
            }
            valinor_trace_report::Table::Control => {
                read_part::<ControlRow>(part, |stored| {
                    if count_release(stored.routing_release) {
                        totals.add_control(&stored.row, weight);
                        control_rows += 1;
                    }
                })?;
            }
        }
    }
    info!(
        speed_rows,
        control_rows,
        held_rows,
        weeks = weeks.len(),
        "read the stored rows"
    );
    let profiles: Vec<SpeedProfile> = config.seeds.iter().map(|(_, p)| p.clone()).collect();
    let seed = Seed::of_profiles(&profiles);
    let folds = [
        totals.units(Variant::Fold(0)),
        totals.units(Variant::Fold(1)),
    ];
    let k = match config.fixed_k {
        Some((tile, district)) => KEstimate::fixed(tile, district),
        None => estimate_k([&folds[0], &folds[1]], &seed),
    };
    info!(
        tile_k = k.tile.km,
        district_k = k.district.km,
        "estimated k"
    );
    drop(folds);
    let all = totals.units(Variant::All);
    let curves = curves(&all, &seed);
    let fits = fit_all(&all, &curves, &seed, &k);
    let region_km = region_group_km(&all);
    let controls = multipliers(&totals.controls());
    let (grid, written) = grid(&curves, &fits, &seed.curves, &region_km, &controls)?;
    info!(?written, "built the grid");
    let learned_km: f64 = all.global.values().flatten().map(|o| o.km).sum::<f64>() + 0.0;
    let held_out = totals.held_out();
    let held_out_km: f64 = held_out.iter().map(|(_, _, o)| o.km).sum::<f64>() + 0.0;
    let source = json!({
        "job": "valinor-trace-priors",
        "run_date": config.run_date.to_string(),
        "weeks": {
            "first": weeks.first().map(ToString::to_string),
            "last": weeks.last().map(ToString::to_string),
            "read": weeks.len(),
            "retention": config.retention_weeks,
            "half_life": config.half_life_weeks,
        },
        "rows": {"speed": speed_rows, "control": control_rows, "held_out": held_rows},
        "routing_releases": releases
            .iter()
            .map(|(name, [accepted, refused])| (name.clone(), json!({"accepted": accepted, "refused": refused})))
            .collect::<serde_json::Map<_, _>>(),
        "km": {"learned": round(learned_km), "held_out": round(held_out_km)},
        "held_out": held_weeks
            .iter()
            .map(|(w, d)| json!({"week": w.to_string(), "day": day_name(*d)}))
            .collect::<Vec<_>>(),
        "seeds": config.seeds.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>(),
        "k_km": {"tile": k_json(&k.tile), "district": k_json(&k.district)},
        "constants": {
            "robust_spreads": [FULL_SPREAD, CAPPED_SPREAD, REJECT_SPREAD],
            "k_curve_hour_km": K_CURVE_HOUR_KM,
            "k_region_km": K_REGION_KM,
            "k_seed_km": K_SEED_KM,
            "group_carry": GROUP_CARRY,
            "min_region_group_km": MIN_REGION_GROUP_KM,
            "min_difference": MIN_DIFFERENCE,
            "k_control_approaches": K_CONTROL_APPROACHES,
        },
        "written": written,
    });
    let profile = SpeedProfile::from_grid(
        config.run_date,
        Some("Traffic priors learned from users' driving".to_owned()),
        Some(source),
        grid,
    );
    let json = profile.to_json_pretty()?;
    // Scored as written: read back, rounding and all.
    let written_profile = SpeedProfile::from_json(&json)?;
    let check = if held_out_km < MIN_CHECK_KM {
        Check {
            held_out_km,
            new: None,
            current: None,
            current_published: config.current.as_ref().and_then(SpeedProfile::published),
        }
    } else {
        Check {
            held_out_km,
            new: score(&written_profile, &held_out).relative_rms(),
            current: config
                .current
                .as_ref()
                .and_then(|c| score(c, &held_out).relative_rms()),
            current_published: config.current.as_ref().and_then(SpeedProfile::published),
        }
    };
    let file_name = format!("{}.json", config.run_date);
    Ok(JobOutput {
        pointer: SpeedProfilePointer::new(file_name.clone())?,
        file_name,
        json,
        check,
        written,
    })
}

/// The job's tests, end to end on synthetic sessions with planted priors.
#[cfg(test)]
mod tests;
