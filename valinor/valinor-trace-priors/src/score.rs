//! How well priors predict held-out driving.
//!
//! # The score
//!
//! For each held-out unit and hour (a cell as reported, a road class, an hour of the week) with
//! typical ratio `y` (from [`crate::pace`]) over `km` kilometres, and a prediction `p` of the
//! ratio, the score is the kilometre-weighted relative RMS error of travel time:
//!
//! ```text
//! sqrt( Σ km (p / y − 1)² / Σ km )
//! ```
//!
//! It is the trial's error (`learn.py`: relative error of the predicted pace against the held-out
//! hour's pace), weighted by kilometres instead of equally by unit, because a priors file serves
//! driving, and kilometres are what an hour's typical ratio is sure of. The trial also removed the
//! held-out data's own sampling noise; rows have no sessions to estimate it from, so this score
//! keeps it. It is the same for every file scored on the same rows, so comparisons stand,
//! but the number itself runs higher than the trial's.
//!
//! # A file's prediction
//!
//! What costing serves: `valinor_sif`'s own evaluation of the file
//! ([`SpeedProfile::ratio`]: the grid, blended between neighbouring districts and faded into the
//! polygon regions or default speeds at the edge of what it covers, else the polygon regions,
//! else 1) at the centre of the row's cell, as the hour's mean time factor.

use valhalla_graphtile::RoadClass as TileClass;
use valinor_sif::speed_profile::{Row, SpeedProfile};
use valinor_trace_report::{Cell, RoadClass};

use crate::model::HourObs;

/// A running sum of squared relative errors.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ErrorSum {
    squares: f64,
    km: f64,
}

impl ErrorSum {
    /// Adds an hour: a prediction against what was observed, over kilometres.
    #[inline]
    pub fn add(&mut self, predicted: f64, observed: f64, km: f64) {
        let e = predicted / observed - 1.0;
        self.squares += km * e * e;
        self.km += km;
    }

    /// Adds another sum.
    #[inline]
    pub fn merge(&mut self, other: &Self) {
        self.squares += other.squares;
        self.km += other.km;
    }

    /// The kilometres scored.
    #[inline]
    #[must_use]
    pub const fn km(&self) -> f64 {
        self.km
    }

    /// The kilometre-weighted relative RMS error, or `None` with nothing scored.
    #[inline]
    #[must_use]
    pub fn relative_rms(&self) -> Option<f64> {
        (self.km > 0.0).then(|| (self.squares / self.km).sqrt())
    }
}

/// The ratio of travel time to default travel time a file predicts for a cell, class, and hour
/// (see "A file's prediction"): the mean over the hour of the time factor, from the speed ratio
/// at a quarter past and a quarter to, which is exact for a time-preserving profile (pace linear
/// between hour centres).
#[must_use]
pub fn predict(profile: &SpeedProfile, cell: Cell, class: RoadClass, hour: u8) -> f64 {
    let (lon, lat) = cell.centre();
    let row = Row::from(TileClass::from(class));
    let start = u32::from(hour) * 3600;
    let at = |s: u32| 1.0 / f64::from(profile.ratio(row, lon, lat, Some(start + s)));
    f64::midpoint(at(900), at(2700))
}

/// A file's error on held-out hours.
#[must_use]
pub fn score(profile: &SpeedProfile, held_out: &[(Cell, RoadClass, HourObs)]) -> ErrorSum {
    let mut sum = ErrorSum::default();
    for &(cell, class, o) in held_out {
        sum.add(predict(profile, cell, class, o.hour), o.ratio, o.km);
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_relative_and_weighted_by_km() {
        let mut s = ErrorSum::default();
        assert_eq!(s.relative_rms(), None);
        s.add(1.1, 1.0, 3.0);
        s.add(1.0, 1.0, 1.0);
        assert!((s.relative_rms().expect("scored") - (0.03f64 / 4.0).sqrt()).abs() < 1e-12);
        let mut t = ErrorSum::default();
        t.merge(&s);
        assert_eq!(t, s);
    }
}
