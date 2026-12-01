//! Stored rows, added up: pace histograms by cell, class, and hour, and control totals by
//! tile, control, movement, and hour, and from them each unit's hours ([`HourObs`]) at every
//! level of area.
//!
//! # Folds
//!
//! To estimate `k` by holding data out (see [`crate::shrink`]), speed rows are kept in two
//! folds by the parity of their week: rows have no session or device, and a week is the only
//! thing that keeps all of one session's rows together (the ingest service files a session's
//! rows in the week they arrived). A fold of whole weeks therefore never splits a session
//! between learning and scoring, and scoring against other weeks is what a priors file is for.
//! This is the trial's split (`learn.py`, by calendar week parity).
//!
//! # Determinism
//!
//! Totals are added in the order rows are read (parts in key order, rows in file order), and
//! every level above a cell is added up in key order, so the same files always give the same
//! sums, bit for bit. Hash maps only hold totals; nothing iterates over one in hash order.

use std::collections::{BTreeMap, HashMap};

use valinor_trace_report::{
    Cell, Control, ControlRow, CurveRegion, DistrictIndex, Movement, RoadClass, SpeedRow, TileId,
};

use crate::model::HourObs;
use crate::pace::PaceHistogram;

/// Which rows a computation uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Rows of weeks of one parity (0 even, 1 odd).
    Fold(usize),
    /// Every row learned from.
    All,
}

/// A speed key without its default-speed and pace bins: the unit and the hour.
type UnitHour = (Cell, RoadClass, u8);

/// Speed and control rows, added up.
#[derive(Clone, Debug, Default)]
pub struct Totals {
    speed: HashMap<UnitHour, [PaceHistogram; 2]>,
    controls: HashMap<(TileId, Control, Movement, u8), ControlSums>,
    /// Rows set aside for the check before publishing, not learned from.
    held_out: HashMap<UnitHour, PaceHistogram>,
}

/// A control key's totals, weighted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ControlSums {
    /// Approaches.
    pub count: f64,
    /// Seconds queued on them.
    pub queued_seconds: f64,
}

/// A unit's hours, by area level.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Units {
    pub global: BTreeMap<RoadClass, Vec<HourObs>>,
    pub regions: BTreeMap<(CurveRegion, RoadClass), Vec<HourObs>>,
    pub tiles: BTreeMap<(TileId, RoadClass), Vec<HourObs>>,
    pub districts: BTreeMap<((TileId, DistrictIndex), RoadClass), Vec<HourObs>>,
}

/// Kilometres in a unit's hours.
#[must_use]
pub fn km_of(obs: &[HourObs]) -> f64 {
    obs.iter().map(|o| o.km).sum()
}

/// Each hour's typical ratio, for every hour of a unit that has driving.
fn hours_of(hours: &BTreeMap<u8, PaceHistogram>) -> Vec<HourObs> {
    hours
        .iter()
        .filter_map(|(&hour, h)| {
            h.typical_ratio().map(|ratio| HourObs {
                hour,
                ratio,
                km: h.km(),
            })
        })
        .collect()
}

/// Groups histograms by unit, then hour, into hours.
fn units_of<K: Ord + Copy>(
    histograms: BTreeMap<(K, u8), PaceHistogram>,
) -> BTreeMap<K, Vec<HourObs>> {
    let mut by_unit: BTreeMap<K, BTreeMap<u8, PaceHistogram>> = BTreeMap::new();
    for ((unit, hour), h) in histograms {
        by_unit.entry(unit).or_default().insert(hour, h);
    }
    by_unit
        .into_iter()
        .map(|(unit, hours)| (unit, hours_of(&hours)))
        .filter(|(_, hours)| !hours.is_empty())
        .collect()
}

fn add_to<K: Ord>(map: &mut BTreeMap<K, PaceHistogram>, key: K, h: &PaceHistogram) {
    map.entry(key).or_default().merge(h);
}

impl Totals {
    /// Adds a speed row to be learned from, its kilometres weighted, in its week's fold.
    #[inline]
    pub fn add_speed(&mut self, row: &SpeedRow, weight: f64, fold: usize) {
        let key = (row.cell, row.class, row.hour_of_week.into_inner());
        self.speed.entry(key).or_default()[fold].add_row(row, weight);
    }

    /// Sets a speed row aside for the check before publishing.
    #[inline]
    pub fn hold_out(&mut self, row: &SpeedRow) {
        let key = (row.cell, row.class, row.hour_of_week.into_inner());
        self.held_out.entry(key).or_default().add_row(row, 1.0);
    }

    /// Adds a control row, weighted, to its tile (controls are written by tile).
    #[inline]
    pub fn add_control(&mut self, row: &ControlRow, weight: f64) {
        let key = (
            row.cell.tile(),
            row.control,
            row.movement,
            row.hour_of_week.into_inner(),
        );
        let sums = self.controls.entry(key).or_default();
        sums.count += f64::from(row.count) * weight;
        sums.queued_seconds += f64::from(row.queued_seconds) * weight;
    }

    /// The speed histograms of a variant, in key order.
    fn sorted_speed(&self, variant: Variant) -> Vec<(UnitHour, PaceHistogram)> {
        let mut all: Vec<(UnitHour, PaceHistogram)> = self
            .speed
            .iter()
            .map(|(&k, folds)| {
                let h = match variant {
                    Variant::Fold(f) => folds[f],
                    Variant::All => {
                        let mut h = folds[0];
                        h.merge(&folds[1]);
                        h
                    }
                };
                (k, h)
            })
            .filter(|(_, h)| h.km() > 0.0)
            .collect();
        all.sort_by_key(|&(k, _)| k);
        all
    }

    /// Every unit's hours at every level of area, for a variant.
    ///
    /// A district's hours come from its own rows; a tile's from its own rows (those reported by
    /// tile) and all its districts'; a curve region's from its tiles'; the global ones from
    /// every region's. Each level's typical ratios are computed from the added histograms, not
    /// averaged from the level below, so one slow drive alone in a district's hour is still
    /// one slow drive among many in its tile's.
    #[must_use]
    pub fn units(&self, variant: Variant) -> Units {
        let mut districts = BTreeMap::new();
        let mut tiles = BTreeMap::new();
        let mut regions = BTreeMap::new();
        let mut global = BTreeMap::new();
        for ((cell, class, hour), h) in self.sorted_speed(variant) {
            if let Cell::District(tile, district) = cell {
                add_to(&mut districts, (((tile, district), class), hour), &h);
            }
            add_to(&mut tiles, ((cell.tile(), class), hour), &h);
            add_to(&mut regions, ((cell.curve_region(), class), hour), &h);
            add_to(&mut global, (class, hour), &h);
        }
        Units {
            global: units_of(global),
            regions: units_of(regions),
            tiles: units_of(tiles),
            districts: units_of(districts),
        }
    }

    /// The held-out hours, by cell as reported, in key order.
    #[must_use]
    pub fn held_out(&self) -> Vec<(Cell, RoadClass, HourObs)> {
        let mut out: Vec<_> = self
            .held_out
            .iter()
            .filter_map(|(&(cell, class, hour), h)| {
                h.typical_ratio().map(|ratio| {
                    (
                        cell,
                        class,
                        HourObs {
                            hour,
                            ratio,
                            km: h.km(),
                        },
                    )
                })
            })
            .collect();
        out.sort_by_key(|&(cell, class, o)| (cell, class, o.hour));
        out
    }

    /// The control totals, in key order.
    #[must_use]
    pub fn controls(&self) -> BTreeMap<(TileId, Control, Movement, u8), ControlSums> {
        self.controls.iter().map(|(&k, &v)| (k, v)).collect()
    }
}

#[cfg(test)]
mod tests {
    use valinor_trace_report::{DefaultKph, HourOfWeek, PaceBin};

    use super::*;

    fn row(cell: Cell, pace_bin: u8, metres: u32, seconds: u32) -> SpeedRow {
        SpeedRow {
            cell,
            class: RoadClass::Primary,
            default_kph: DefaultKph::try_new(56).expect("a speed"),
            hour_of_week: HourOfWeek::try_new(41).expect("hour"),
            pace_bin: PaceBin::try_new(pace_bin).expect("bin"),
            metres,
            seconds,
        }
    }

    #[test]
    fn levels_add_up_from_their_cells() {
        let tile = TileId::try_new(792_230).expect("tile");
        let district = Cell::District(tile, DistrictIndex::try_new(6).expect("district"));
        let mut t = Totals::default();
        // 1000 m at 54.5 km/h is 66 s: 80 s is a ratio of 1.21 (bin 1).
        t.add_speed(&row(district, 1, 1000, 80), 1.0, 0);
        t.add_speed(&row(Cell::Tile(tile), 1, 2000, 160), 0.5, 1);
        let all = t.units(Variant::All);
        assert_eq!(all.districts.len(), 1);
        let d = &all.districts[&(
            (tile, DistrictIndex::try_new(6).expect("d")),
            RoadClass::Primary,
        )];
        assert!((km_of(d) - 1.0).abs() < 1e-12);
        let tiles = &all.tiles[&(tile, RoadClass::Primary)];
        assert!((km_of(tiles) - 2.0).abs() < 1e-12);
        assert_eq!(
            all.regions.keys().copied().collect::<Vec<_>>(),
            [(tile.curve_region(), RoadClass::Primary)]
        );
        // Folds split by week parity; the district has no odd-week rows.
        let odd = t.units(Variant::Fold(1));
        assert!(odd.districts.is_empty());
        assert!((km_of(&odd.tiles[&(tile, RoadClass::Primary)]) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn controls_add_up_by_tile() {
        let tile = TileId::try_new(792_230).expect("tile");
        let mut t = Totals::default();
        for cell in [
            Cell::Tile(tile),
            Cell::District(tile, DistrictIndex::try_new(3).expect("d")),
        ] {
            t.add_control(
                &ControlRow {
                    cell,
                    control: Control::Signal,
                    movement: Movement::Left,
                    hour_of_week: HourOfWeek::try_new(41).expect("hour"),
                    count: 2,
                    queued_seconds: 40,
                },
                0.5,
            );
        }
        let c = t.controls();
        assert_eq!(c.len(), 1);
        let sums = c.values().next().expect("one");
        assert!((sums.count - 2.0).abs() < 1e-12);
        assert!((sums.queued_seconds - 40.0).abs() < 1e-12);
    }
}
