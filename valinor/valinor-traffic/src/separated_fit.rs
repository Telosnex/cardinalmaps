//! Fitting the separated model (see [`crate::separated`]) on bus stretches.
//!
//! Per road class and group of time bins, a weighted least-squares regression (weight:
//! passages; no intercept) of a bus's seconds over a stretch on the stretch's
//! [`Features`]: its default time, its traffic signals by the crossing road's class, its stop
//! signs, and its bus stops by kind. A feature that is zero on every row of a group is left out
//! of that group's fit, and gets a coefficient of 0.
//!
//! The bus-stop terms can instead be fixed at known per-stop seconds
//! ([`crate::stop_effects::StopSeconds`]): a row's [`Observation::fixed_s`] then holds what its
//! stops cost, which comes off the response before the fit, and its stop features are 0, so the
//! other terms are fitted on the rest. The regression's free stop terms take time that goes with
//! stopping streets (busier, slower ones) as well as the stops' own cost; fixed, the running
//! time factor and control delays keep it.
//!
//! Groups are each road class's single bins (day type and hour), its day types over all hours,
//! and all its bins together ([`GroupKey`]); [`fit_groups`] fits those with enough rows.
//!
//! The fit goes through the normal equations, accumulated in one pass over the rows and solved
//! by a Cholesky factorization after scaling each column to a unit diagonal. That squares the
//! system's condition number, which is harmless for a handful of features of similar scale,
//! and keeps memory flat however many rows there are. A system whose features are linearly
//! dependent (beyond the dropped all-zero ones) is reported as singular rather than solved.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::separated::Coefficients;
use crate::time_bin::{DayType, TimeBin};

/// How many features a stretch has (the length of [`Features::as_array`]).
pub const FEATURE_COUNT: usize = 8;

/// Where the bus-stop features start in [`Features::as_array`].
const FIRST_STOP_FEATURE: usize = 4;

/// The fewest rows a group must have to be fitted, as in the prototype.
pub const MIN_GROUP_ROWS: usize = 200;

/// A fit failed.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum FitError {
    /// The kept features are linearly dependent (or nearly so), so the fit has no unique
    /// solution.
    #[error("solve a singular system (feature {feature} depends on the ones before it)")]
    Singular { feature: usize },
    /// The group's rows have no length, so there is no per-kilometer bus-stop effect.
    #[error("spread bus-stop seconds over a group with no length")]
    NoLength,
    /// A row's weight, response, or a feature wasn't finite, or the weight wasn't positive.
    #[error("add a row with a weight of {weight}, a response of {y}, or a non-finite feature")]
    InvalidRow { weight: f64, y: f64 },
}

/// What the regression knows about a stretch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Features {
    /// Seconds over the stretch at the tiles' default speeds.
    pub default_s: f64,
    /// Traffic signals where the crossing road is below secondary.
    pub signals_minor: f64,
    /// Traffic signals where the crossing road is secondary or bigger.
    pub signals_major: f64,
    pub stop_signs: f64,
    pub stops_mid_block: f64,
    pub stops_near_side: f64,
    pub stops_far_side: f64,
    /// Bus stops of other kinds, including ones that are both near and far side.
    pub stops_other: f64,
}

impl Features {
    /// The features as regression columns; the bus stops come last, from
    /// [`FIRST_STOP_FEATURE`].
    #[inline]
    pub const fn as_array(&self) -> [f64; FEATURE_COUNT] {
        [
            self.default_s,
            self.signals_minor,
            self.signals_major,
            self.stop_signs,
            self.stops_mid_block,
            self.stops_near_side,
            self.stops_far_side,
            self.stops_other,
        ]
    }
}

/// One stretch in one time bin.
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub road_class: String,
    pub bin: TimeBin,
    /// How many bus passages the time is over (the row's weight).
    pub passages: f64,
    /// The bus's mean seconds over the stretch (the response).
    pub seconds: f64,
    pub length_m: f64,
    pub features: Features,
    /// Seconds of the response taken as known and left out of the fit (fixed bus-stop terms);
    /// 0 for a free fit.
    pub fixed_s: f64,
}

/// One value of a grouping dimension, or all of them.
///
/// Ordered with every single value before [`Scope::All`], as the prototype's output is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope<T> {
    One(T),
    All,
}

impl<T: Copy> Scope<T> {
    /// The single value, or `None` for [`Scope::All`] (as [`crate::separated::SeparatedFit`]
    /// takes it).
    #[inline]
    pub const fn one(self) -> Option<T> {
        match self {
            Self::One(v) => Some(v),
            Self::All => None,
        }
    }
}

/// A group of rows the regression is fitted on: a road class, and a bin, a day type's bins,
/// or all bins.
///
/// Ordered by class, then day type (weekday, Saturday, Sunday, all), then hour (0 to 23,
/// all).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GroupKey {
    pub road_class: String,
    pub day: Scope<DayType>,
    pub hour: Scope<u8>,
}

impl GroupKey {
    /// The three groups a row in `bin` of `road_class` belongs to, from the narrowest.
    #[must_use]
    pub fn of(road_class: &str, bin: TimeBin) -> [Self; 3] {
        let key = |day, hour| Self {
            road_class: road_class.to_owned(),
            day,
            hour,
        };
        [
            key(Scope::One(bin.day_type()), Scope::One(bin.hour())),
            key(Scope::One(bin.day_type()), Scope::All),
            key(Scope::All, Scope::All),
        ]
    }
}

/// Accumulated normal equations for a weighted least-squares fit with no intercept.
#[derive(Clone, Debug, PartialEq)]
pub struct WeightedLeastSquares<const N: usize> {
    /// `X^T W X`.
    xtwx: [[f64; N]; N],
    /// `X^T W y`.
    xtwy: [f64; N],
    /// Whether each column has a nonzero value on any row.
    nonzero: [bool; N],
    rows: usize,
}

impl<const N: usize> Default for WeightedLeastSquares<N> {
    fn default() -> Self {
        Self {
            xtwx: [[0.0; N]; N],
            xtwy: [0.0; N],
            nonzero: [false; N],
            rows: 0,
        }
    }
}

/// How small a pivot may get, relative to the scaled unit diagonal, before the system counts
/// as singular.
///
/// About where a column's independent part is a millionth of its length (the pivot is its
/// squared share), well above rounding noise from the normal equations.
const PIVOT_TOLERANCE: f64 = 1e-12;

impl<const N: usize> WeightedLeastSquares<N> {
    /// Adds a row with response `y` and features `x`, weighted by `weight`.
    ///
    /// # Errors
    ///
    /// [`FitError::InvalidRow`] if the weight isn't positive and finite, or the response or a
    /// feature isn't finite; the row is then left out.
    pub fn add(&mut self, weight: f64, y: f64, x: &[f64; N]) -> Result<(), FitError> {
        if !(weight.is_finite() && weight > 0.0 && y.is_finite() && x.iter().all(|v| v.is_finite()))
        {
            return Err(FitError::InvalidRow { weight, y });
        }
        for (i, &xi) in x.iter().enumerate() {
            if xi == 0.0 {
                continue;
            }
            self.nonzero[i] = true;
            let wx = weight * xi;
            self.xtwy[i] += wx * y;
            for (cell, &xj) in self.xtwx[i].iter_mut().zip(x) {
                *cell += wx * xj;
            }
        }
        self.rows += 1;
        Ok(())
    }

    /// How many rows were added.
    #[inline]
    pub const fn rows(&self) -> usize {
        self.rows
    }

    /// The coefficients minimizing the weighted squared error, with 0 for columns that are
    /// zero on every row. With no rows (or only zero columns), all 0.
    ///
    /// # Errors
    ///
    /// [`FitError::Singular`] if the nonzero columns are linearly dependent, or nearly so.
    pub fn solve(&self) -> Result<[f64; N], FitError> {
        let kept: Vec<usize> = (0..N).filter(|&i| self.nonzero[i]).collect();
        let size = kept.len();
        // Every kept column has a positive diagonal: some row has a nonzero value there, and
        // weights are positive. Scaling to a unit diagonal makes the pivot tolerance relative.
        let scale: Vec<f64> = kept
            .iter()
            .map(|&i| self.xtwx[i][i].sqrt().recip())
            .collect();
        let mut lower = vec![vec![0.0; size]; size];
        let mut rhs = vec![0.0; size];
        for (r, &i) in kept.iter().enumerate() {
            rhs[r] = self.xtwy[i] * scale[r];
            for (c, &j) in kept.iter().enumerate() {
                lower[r][c] = self.xtwx[i][j] * scale[r] * scale[c];
            }
        }
        let dot = |u: &[f64], v: &[f64]| -> f64 { u.iter().zip(v).map(|(p, q)| p * q).sum() };
        // Cholesky, in place in the lower triangle: the matrix is L L^T.
        for j in 0..size {
            let pivot = lower[j][j] - dot(&lower[j][..j], &lower[j][..j]);
            // Not `pivot > tolerance` negated, so that NaN counts as singular too.
            if pivot.is_nan() || pivot <= PIVOT_TOLERANCE {
                return Err(FitError::Singular { feature: kept[j] });
            }
            let diag = pivot.sqrt();
            lower[j][j] = diag;
            for i in j + 1..size {
                let off = lower[i][j] - dot(&lower[i][..j], &lower[j][..j]);
                lower[i][j] = off / diag;
            }
        }
        // Forward (L z = b), then back (L^T x = z) substitution, in place in `rhs`.
        for i in 0..size {
            rhs[i] = (rhs[i] - dot(&lower[i][..i], &rhs[..i])) / lower[i][i];
        }
        for i in (0..size).rev() {
            let later: f64 = (i + 1..size).map(|p| lower[p][i] * rhs[p]).sum();
            rhs[i] = (rhs[i] - later) / lower[i][i];
        }
        let mut coef = [0.0; N];
        for (r, &i) in kept.iter().enumerate() {
            coef[i] = rhs[r] * scale[r];
        }
        Ok(coef)
    }
}

/// The running sums for one group.
#[derive(Clone, Debug, Default)]
struct GroupSums {
    wls: WeightedLeastSquares<FEATURE_COUNT>,
    /// Per feature, the weighted sum over rows (for the bus-stop effect per kilometer).
    weighted_features: [f64; FEATURE_COUNT],
    weighted_km: f64,
    /// The weighted sum of rows' fixed seconds (for the bus-stop effect per kilometer).
    weighted_fixed_s: f64,
}

impl GroupSums {
    fn add(&mut self, o: &Observation) -> Result<(), FitError> {
        let x = o.features.as_array();
        if !o.fixed_s.is_finite() {
            return Err(FitError::InvalidRow {
                weight: o.passages,
                y: o.fixed_s,
            });
        }
        // `seconds - 0.0` is `seconds`, so a free fit is unchanged by the subtraction.
        self.wls.add(o.passages, o.seconds - o.fixed_s, &x)?;
        for (s, v) in self.weighted_features.iter_mut().zip(x) {
            *s += o.passages * v;
        }
        self.weighted_km += o.passages * o.length_m / 1000.0;
        self.weighted_fixed_s += o.passages * o.fixed_s;
        Ok(())
    }

    /// The regression's coefficient per feature, and the model's coefficients from them.
    fn coefficients(&self) -> Result<([f64; FEATURE_COUNT], Coefficients), FitError> {
        let coef = self.wls.solve()?;
        if self.weighted_km.is_nan() || self.weighted_km <= 0.0 {
            return Err(FitError::NoLength);
        }
        // The passage-weighted seconds the bus-stop terms predict, over the passage-weighted
        // kilometers: sum_r w_r (x_r . c) over the stop features is c . sum_r w_r x_r.
        let mut stop_s: f64 = (FIRST_STOP_FEATURE..FEATURE_COUNT)
            .map(|i| coef[i] * self.weighted_features[i])
            .sum();
        // Fixed stop terms count as the bus-stop effect too. Only added when there are any,
        // so that a free fit's -0.0 stays as it was.
        if self.weighted_fixed_s != 0.0 {
            stop_s += self.weighted_fixed_s;
        }
        Ok((
            coef,
            Coefficients {
                time_factor: coef[0],
                signal_minor_s: coef[1],
                signal_major_s: coef[2],
                stop_sign_s: coef[3],
                bus_stop_s_per_km: stop_s / self.weighted_km,
            },
        ))
    }
}

/// One group's fit.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupFit {
    pub key: GroupKey,
    /// How many rows the group has.
    pub rows: usize,
    pub coefficients: Result<Coefficients, FitError>,
    /// The regression's coefficient per feature ([`Features::as_array`]'s order), where
    /// the fit succeeded: what predicts a stretch's seconds as `columns . features` (plus its
    /// [`Observation::fixed_s`]).
    pub columns: Option<[f64; FEATURE_COUNT]>,
}

/// Fits every group (see [`GroupKey`]) with at least `min_rows` rows, in [`GroupKey`] order.
///
/// # Errors
///
/// [`FitError::InvalidRow`] at the first row with a non-finite value or a non-positive
/// weight. A group's own failure (a singular system) is in its [`GroupFit::coefficients`].
pub fn fit_groups<'a>(
    observations: impl IntoIterator<Item = &'a Observation>,
    min_rows: usize,
) -> Result<Vec<GroupFit>, FitError> {
    let mut groups: BTreeMap<GroupKey, GroupSums> = BTreeMap::new();
    for o in observations {
        for key in GroupKey::of(&o.road_class, o.bin) {
            groups.entry(key).or_default().add(o)?;
        }
    }
    Ok(groups
        .into_iter()
        .filter(|(_, s)| s.wls.rows() >= min_rows)
        .map(|(key, s)| {
            let fitted = s.coefficients();
            GroupFit {
                key,
                rows: s.wls.rows(),
                columns: fitted.as_ref().ok().map(|(c, _)| *c),
                coefficients: fitted.map(|(_, c)| c),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9 * (1.0 + b.abs())
    }

    #[test]
    fn exact_fit_recovers_coefficients() {
        let truth = [2.0, -1.0, 0.5];
        let mut wls = WeightedLeastSquares::<3>::default();
        for (i, w) in (0u32..).zip([1.0, 3.0, 10.0, 2.0, 7.0]) {
            let t = f64::from(i);
            let x = [1.0 + t, t * t - 2.0, (t * 0.7).sin()];
            let y: f64 = x.iter().zip(truth).map(|(a, b)| a * b).sum();
            wls.add(w, y, &x).unwrap();
        }
        let c = wls.solve().unwrap();
        for (a, b) in c.iter().zip(truth) {
            assert!(close(*a, b), "{c:?}");
        }
    }

    #[test]
    fn weights_shift_the_fit() {
        // One feature fixed at 1: the fit is the weighted mean of y.
        let mut wls = WeightedLeastSquares::<1>::default();
        wls.add(1.0, 10.0, &[1.0]).unwrap();
        wls.add(3.0, 20.0, &[1.0]).unwrap();
        assert!(close(wls.solve().unwrap()[0], 17.5));
    }

    #[test]
    fn least_squares_matches_a_hand_solution() {
        // y = b x with no intercept, unweighted: b = sum(xy) / sum(x^2) = (1 + 4 + 9.3) / 14.
        let mut wls = WeightedLeastSquares::<1>::default();
        for (x, y) in [(1.0, 1.0), (2.0, 2.0), (3.0, 3.1)] {
            wls.add(1.0, y, &[x]).unwrap();
        }
        assert!(close(wls.solve().unwrap()[0], 14.3 / 14.0));
    }

    #[test]
    fn all_zero_columns_are_dropped() {
        let mut wls = WeightedLeastSquares::<3>::default();
        for t in 0..4 {
            let t = f64::from(t);
            wls.add(1.0, 3.0 * (t + 1.0) + 2.0 * t, &[t + 1.0, 0.0, t])
                .unwrap();
        }
        let c = wls.solve().unwrap();
        assert!(close(c[0], 3.0) && c[1] == 0.0 && close(c[2], 2.0), "{c:?}");
    }

    #[test]
    fn no_rows_fit_to_zero() {
        assert_eq!(WeightedLeastSquares::<2>::default().solve(), Ok([0.0, 0.0]));
    }

    #[test]
    fn dependent_columns_are_singular() {
        // The third column is the sum of the first two.
        let mut wls = WeightedLeastSquares::<3>::default();
        for t in 0..5 {
            let t = f64::from(t);
            wls.add(1.0 + t, t, &[t, 1.0, t + 1.0]).unwrap();
        }
        assert_eq!(wls.solve(), Err(FitError::Singular { feature: 2 }));
        // As are two identical columns, and a column scaled by a large factor.
        let mut wls = WeightedLeastSquares::<2>::default();
        for t in 0..5 {
            let t = f64::from(t);
            wls.add(1.0, t, &[t + 1.0, 1e6 * (t + 1.0)]).unwrap();
        }
        assert_eq!(wls.solve(), Err(FitError::Singular { feature: 1 }));
    }

    #[test]
    fn badly_scaled_but_independent_columns_solve() {
        let truth = [1e-4, 3.0];
        let mut wls = WeightedLeastSquares::<2>::default();
        for t in 0..6 {
            let t = f64::from(t);
            let x = [1e5 * (t + 1.0), (t * 1.3).cos()];
            wls.add(1.0, x[0] * truth[0] + x[1] * truth[1], &x).unwrap();
        }
        let c = wls.solve().unwrap();
        assert!(close(c[0], truth[0]) && close(c[1], truth[1]), "{c:?}");
    }

    #[test]
    fn invalid_rows_are_refused() {
        let mut wls = WeightedLeastSquares::<1>::default();
        assert!(wls.add(0.0, 1.0, &[1.0]).is_err());
        assert!(wls.add(-1.0, 1.0, &[1.0]).is_err());
        assert!(wls.add(f64::NAN, 1.0, &[1.0]).is_err());
        assert!(wls.add(1.0, f64::INFINITY, &[1.0]).is_err());
        assert!(wls.add(1.0, 1.0, &[f64::NAN]).is_err());
        assert_eq!(wls.rows(), 0);
    }

    fn obs(class: &str, day: DayType, hour: u8, f: Features, seconds: f64) -> Observation {
        Observation {
            road_class: class.to_owned(),
            bin: TimeBin::from_parts(day, hour).unwrap(),
            passages: 10.0 + f64::from(hour),
            seconds,
            length_m: 200.0,
            features: f,
            fixed_s: 0.0,
        }
    }

    /// Rows whose seconds follow `c` exactly (with bus stops at 5 s mid-block, 8 s near side,
    /// 6 s far side, and 4 s other), varied enough to separate every feature.
    fn exact_rows(
        class: &str,
        day: DayType,
        hour: u8,
        n: u32,
        coefficients: &Coefficients,
    ) -> Vec<Observation> {
        let c = coefficients;
        (0..n)
            .map(|i| {
                let t = f64::from(i);
                let features = Features {
                    default_s: 15.0 + (t * 0.37).sin() * 5.0,
                    signals_minor: f64::from(i % 2 == 0),
                    signals_major: f64::from(i % 3 == 0),
                    stop_signs: f64::from(i % 5 == 1),
                    stops_mid_block: f64::from(i % 4 == 2),
                    stops_near_side: f64::from(i % 7 == 3),
                    stops_far_side: f64::from(i % 6 == 4),
                    stops_other: f64::from(i % 11 == 5),
                };
                let seconds = c.time_factor * features.default_s
                    + c.signal_minor_s * features.signals_minor
                    + c.signal_major_s * features.signals_major
                    + c.stop_sign_s * features.stop_signs
                    + 5.0 * features.stops_mid_block
                    + 8.0 * features.stops_near_side
                    + 6.0 * features.stops_far_side
                    + 4.0 * features.stops_other;
                obs(class, day, hour, features, seconds)
            })
            .collect()
    }

    const C: Coefficients = Coefficients {
        time_factor: 1.3,
        signal_minor_s: 9.0,
        signal_major_s: 17.0,
        stop_sign_s: 11.0,
        bus_stop_s_per_km: 0.0,
    };

    #[test]
    fn groups_are_bins_day_types_and_overall_in_order() {
        let mut rows = exact_rows("Primary", DayType::Weekday, 8, 60, &C);
        rows.extend(exact_rows("Primary", DayType::Weekday, 17, 60, &C));
        rows.extend(exact_rows("Primary", DayType::Sunday, 8, 60, &C));
        rows.extend(exact_rows("Arterial", DayType::Saturday, 3, 60, &C));
        let fits = fit_groups(&rows, 60).unwrap();
        let keys: Vec<(String, Option<DayType>, Option<u8>, usize)> = fits
            .iter()
            .map(|f| {
                (
                    f.key.road_class.clone(),
                    f.key.day.one(),
                    f.key.hour.one(),
                    f.rows,
                )
            })
            .collect();
        let s = |v: &str| v.to_owned();
        assert_eq!(
            keys,
            vec![
                (s("Arterial"), Some(DayType::Saturday), Some(3), 60),
                (s("Arterial"), Some(DayType::Saturday), None, 60),
                (s("Arterial"), None, None, 60),
                (s("Primary"), Some(DayType::Weekday), Some(8), 60),
                (s("Primary"), Some(DayType::Weekday), Some(17), 60),
                (s("Primary"), Some(DayType::Weekday), None, 120),
                (s("Primary"), Some(DayType::Sunday), Some(8), 60),
                (s("Primary"), Some(DayType::Sunday), None, 60),
                (s("Primary"), None, None, 180),
            ]
        );
        // Small groups are left out.
        let fits = fit_groups(&rows, 61).unwrap();
        assert_eq!(
            fits.len(),
            2,
            "only Primary weekday and overall have > 60 rows"
        );
    }

    #[test]
    fn group_fit_recovers_coefficients_and_stop_effect() {
        let rows = exact_rows("Primary", DayType::Weekday, 8, 80, &C);
        let fits = fit_groups(&rows, 1).unwrap();
        let c = fits[0].coefficients.as_ref().unwrap();
        assert!(close(c.time_factor, C.time_factor), "{c:?}");
        assert!(close(c.signal_minor_s, C.signal_minor_s), "{c:?}");
        assert!(close(c.signal_major_s, C.signal_major_s), "{c:?}");
        assert!(close(c.stop_sign_s, C.stop_sign_s), "{c:?}");
        // The bus-stop seconds the rows carry, over their kilometers (equal weights here).
        let stop_s: f64 = rows
            .iter()
            .map(|o| {
                let f = &o.features;
                5.0 * f.stops_mid_block
                    + 8.0 * f.stops_near_side
                    + 6.0 * f.stops_far_side
                    + 4.0 * f.stops_other
            })
            .sum();
        let km: f64 = rows.iter().map(|o| o.length_m / 1000.0).sum();
        assert!(close(c.bus_stop_s_per_km, stop_s / km), "{c:?}");
        // The per-feature columns predict each row's seconds exactly.
        let cols = fits[0].columns.unwrap();
        assert!(close(cols[4], 5.0) && close(cols[5], 8.0) && close(cols[7], 4.0));
        for o in &rows {
            let p: f64 = cols
                .iter()
                .zip(o.features.as_array())
                .map(|(a, b)| a * b)
                .sum();
            assert!(close(p, o.seconds), "{p} {}", o.seconds);
        }
    }

    #[test]
    fn stop_effect_is_passage_weighted() {
        // Two rows, each exactly fit: one 0.2 km stretch with a 5 s mid-block stop and 10
        // passages, one 0.4 km stretch with none and 30 passages: 50 s over 14 km.
        let mk = |passages, length_m, mid: f64, default_s: f64| Observation {
            road_class: "Primary".to_owned(),
            bin: TimeBin::from_parts(DayType::Weekday, 8).unwrap(),
            passages,
            seconds: default_s + 5.0 * mid,
            length_m,
            features: Features {
                default_s,
                stops_mid_block: mid,
                ..Features::default()
            },
            fixed_s: 0.0,
        };
        let rows = [mk(10.0, 200.0, 1.0, 20.0), mk(30.0, 400.0, 0.0, 40.0)];
        let fits = fit_groups(&rows, 1).unwrap();
        let c = fits[0].coefficients.as_ref().unwrap();
        assert!(
            close(c.time_factor, 1.0) && c.signal_minor_s == 0.0,
            "{c:?}"
        );
        assert!(close(c.bus_stop_s_per_km, 50.0 / 14.0), "{c:?}");
    }

    #[test]
    fn fixed_stop_seconds_come_off_before_the_fit() {
        // Rows whose stops cost 5 s mid-block and so on (as `exact_rows`): with those seconds
        // fixed and the stop features zeroed, the other terms come out the same, and the
        // bus-stop effect per km is the fixed seconds over the kilometers.
        let free = exact_rows("Primary", DayType::Weekday, 8, 80, &C);
        let fixed: Vec<Observation> = free
            .iter()
            .map(|o| {
                let f = o.features;
                Observation {
                    fixed_s: 5.0 * f.stops_mid_block
                        + 8.0 * f.stops_near_side
                        + 6.0 * f.stops_far_side
                        + 4.0 * f.stops_other,
                    features: Features {
                        stops_mid_block: 0.0,
                        stops_near_side: 0.0,
                        stops_far_side: 0.0,
                        stops_other: 0.0,
                        ..f
                    },
                    ..o.clone()
                }
            })
            .collect();
        let a = fit_groups(&free, 1).unwrap()[0]
            .coefficients
            .clone()
            .unwrap();
        let b = fit_groups(&fixed, 1).unwrap()[0]
            .coefficients
            .clone()
            .unwrap();
        assert!(close(a.time_factor, b.time_factor), "{a:?} {b:?}");
        assert!(close(a.signal_major_s, b.signal_major_s), "{a:?} {b:?}");
        assert!(
            close(a.bus_stop_s_per_km, b.bus_stop_s_per_km),
            "{a:?} {b:?}"
        );
        // The effect per km is the fixed seconds as given: half of them, half of it.
        let half: Vec<Observation> = fixed
            .iter()
            .map(|o| Observation {
                fixed_s: 0.5 * o.fixed_s,
                ..o.clone()
            })
            .collect();
        let h = fit_groups(&half, 1).unwrap()[0]
            .coefficients
            .clone()
            .unwrap();
        assert!(
            close(h.bus_stop_s_per_km, 0.5 * b.bus_stop_s_per_km),
            "{h:?} {b:?}"
        );
        // A non-finite fixed term is an invalid row.
        let mut bad = fixed.clone();
        bad[0].fixed_s = f64::NAN;
        assert!(matches!(
            fit_groups(&bad, 1),
            Err(FitError::InvalidRow { .. })
        ));
    }

    #[test]
    fn a_singular_group_is_reported_and_others_still_fit() {
        // On Sunday every signal crosses a major road and every stretch also has a stop sign,
        // so the two can't be told apart; on weekdays they can.
        let mut rows = exact_rows("Primary", DayType::Weekday, 8, 40, &C);
        rows.extend(
            exact_rows("Primary", DayType::Sunday, 8, 40, &C)
                .into_iter()
                .map(|mut o| {
                    o.features.stop_signs = o.features.signals_major;
                    o
                }),
        );
        let fits = fit_groups(&rows, 1).unwrap();
        let get = |day| {
            fits.iter()
                .find(|f| f.key.day == day && f.key.hour == Scope::One(8))
                .unwrap()
        };
        assert!(get(Scope::One(DayType::Weekday)).coefficients.is_ok());
        assert_eq!(
            get(Scope::One(DayType::Sunday)).coefficients,
            Err(FitError::Singular { feature: 3 })
        );
    }

    #[test]
    fn no_length_is_an_error() {
        let mut o = exact_rows("Primary", DayType::Weekday, 8, 20, &C);
        for r in &mut o {
            r.length_m = 0.0;
        }
        let fits = fit_groups(&o, 1).unwrap();
        assert_eq!(fits[0].coefficients, Err(FitError::NoLength));
    }

    #[test]
    fn an_invalid_row_fails_the_fit() {
        let mut o = exact_rows("Primary", DayType::Weekday, 8, 5, &C);
        o[2].passages = 0.0;
        assert!(matches!(
            fit_groups(&o, 1),
            Err(FitError::InvalidRow { weight, .. }) if weight == 0.0
        ));
    }
}
