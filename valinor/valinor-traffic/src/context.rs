//! A multiplicative correction to the separated prior from static road context.
//!
//! A held-out study on bus stretches (`eval/propagation`, `ladder.py`'s "Ex5") found that the
//! prior S ([`crate::separated`]) predicts unseen routes better as
//! `S * exp(b0 + sum_j beta_j z_j)`, one `beta` for every road class and hour, with `z` five
//! standardised facts about the road and its surroundings ([`RawFeatures`]): POIs within 150 m,
//! signals per km, the share with turn lanes, the default-speed pace, and intersections within
//! 500 m. Its coefficients came out nearly the same in Seattle and Minneapolis.
//!
//! [`fit`] fits it as the study did (Gauss-Newton on squared error in seconds, weighted by
//! passages, from `beta = 0`), and [`ContextFit`] applies it to any edge's features, with the
//! factor clamped to the range the fit saw on its own rows.
//!
//! The factor can multiply all of a prior's time or only its running part
//! ([`ScaledPart`]): the study multiplied all of S (control delays and bus-stop terms too),
//! while tiles written for costing's own control delays carry running time only. Each part has
//! its own fit, on the same rows.

use core::ops::Range;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// How many context features there are.
pub const FEATURES: usize = 5;

/// The features' names, in [`RawFeatures::transformed`]'s order (as the study named them).
pub const FEATURE_NAMES: [&str; FEATURES] =
    ["poi_150", "sig_pkm", "turn_lanes", "base_pace", "inter_500"];

/// The context of a road: an edge's window or a bus stretch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawFeatures {
    /// The mean number of POIs within 150 m of points along it.
    pub poi_150: f64,
    pub signals_per_km: f64,
    /// The share of its length with turn lanes.
    pub turn_lane_share: f64,
    /// Seconds per metre at the tiles' default speeds.
    pub base_pace_s_per_m: f64,
    /// The number of intersections (nodes with 3 or more road arms) within 500 m.
    pub intersections_500: f64,
}

impl RawFeatures {
    /// The features as the model takes them: `ln(1 + x)` for the counts and rates, the share as
    /// it is, and `ln` of the pace. `None` if the pace isn't positive and finite.
    ///
    /// Counts and rates that aren't finite are taken as 0, as the study filled them.
    #[must_use]
    pub fn transformed(&self) -> Option<[f64; FEATURES]> {
        let fill = |x: f64| if x.is_finite() { x } else { 0.0 };
        let pace = self.base_pace_s_per_m;
        (pace.is_finite() && pace > 0.0).then(|| {
            [
                fill(self.poi_150).ln_1p(),
                fill(self.signals_per_km).ln_1p(),
                fill(self.turn_lane_share),
                pace.ln(),
                fill(self.intersections_500).ln_1p(),
            ]
        })
    }
}

/// Which part of a prior's time the factor multiplies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaledPart {
    /// All of it: running time, control delays, and (for buses) the bus-stop terms. The
    /// study's form.
    Whole,
    /// The running time only (the time factor times default time); delays are added as they
    /// are.
    Running,
}

/// Whether a factor was clamped to the fit's range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Clamp {
    None,
    /// Raised to the smallest factor the fit saw.
    Low,
    /// Lowered to the largest.
    High,
}

/// A fitted context correction for one [`ScaledPart`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextFit {
    pub part: ScaledPart,
    /// The features it was fitted on: `None`, stretches' own (the study's); `Some(m)`, the
    /// stretches' edges' windows reaching `m` metres beyond each end (`edge-context
    /// --window-m`), each edge's factor on its share of the prior, as applied.
    #[serde(default)]
    pub window_m: Option<f64>,
    /// [`FEATURE_NAMES`], checked when read.
    pub features: Vec<String>,
    /// The transformed features' passage-weighted means and standard deviations on the rows
    /// fitted, so that the model applies to any edge anywhere.
    pub mean: [f64; FEATURES],
    pub sd: [f64; FEATURES],
    pub intercept: f64,
    /// Per standard deviation of each feature.
    pub beta: [f64; FEATURES],
    /// The smallest and largest log factor on the rows' parts.
    pub min_log_factor: f64,
    pub max_log_factor: f64,
    pub rows: usize,
    pub passages: f64,
    pub iterations: usize,
}

/// A part of a row's prior: all of a stretch's (the study's form), or one of its edges' shares,
/// each with its own features (the per-edge form, fitted as `write-separated` applies it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FitPart {
    /// The prior's seconds the factor multiplies (an edge's may be negative, as its share of
    /// a regression can be; a row's total may not).
    pub scaled_s: f64,
    pub features: RawFeatures,
}

/// One row to fit on: a stretch in a time bin, predicted as
/// `fixed_s + sum over its parts of scaled_s * factor(features)`.
#[derive(Clone, Debug, PartialEq)]
pub struct FitRow {
    pub passages: f64,
    /// The observed mean seconds (the response).
    pub seconds: f64,
    /// The prior's seconds added as they are (0 for [`ScaledPart::Whole`]).
    pub fixed_s: f64,
    /// Its parts, as a range of the parts slice given to [`fit`].
    pub parts: Range<usize>,
}

/// A fit failed.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum ContextFitError {
    #[error("fit with no rows")]
    NoRows,
    #[error("add row {row}, which has a non-finite or non-positive value")]
    InvalidRow { row: usize },
    #[error("solve a singular system at iteration {iteration}")]
    Singular { iteration: usize },
    #[error("converge in {iterations} iterations (last step {step})")]
    NotConverged { iterations: usize, step: f64 },
}

/// The largest change in any coefficient per Gauss-Newton step, as in the study.
const MAX_STEP: f64 = 1.0;
/// Converged once no coefficient moves more than this.
const TOLERANCE: f64 = 1e-6;
/// The ridge on the normal equations, relative to their scale, as in the study.
const RIDGE: f64 = 1e-6;
/// The study stopped at 12 iterations; converged fits take about 5.
pub const MAX_ITERATIONS: usize = 100;
/// Added to each standard deviation (as in the study), so a constant feature doesn't divide
/// by zero.
const SD_EPSILON: f64 = 1e-9;

/// Solves `a x = b` for a small dense system by Gaussian elimination with partial pivoting;
/// `None` if it is singular.
fn solve<const N: usize>(mut a: [[f64; N]; N], mut b: [f64; N]) -> Option<[f64; N]> {
    for col in 0..N {
        let pivot = (col..N).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        let size = a[pivot][col].abs();
        if size.is_nan() || size <= 1e-300 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        let pivot_row = a[col];
        for row in col + 1..N {
            let f = a[row][col] / pivot_row[col];
            for (x, p) in a[row][col..].iter_mut().zip(&pivot_row[col..]) {
                *x -= f * p;
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = [0.0; N];
    for i in (0..N).rev() {
        let s: f64 = (i + 1..N).map(|k| a[i][k] * x[k]).sum();
        x[i] = (b[i] - s) / a[i][i];
    }
    x.iter().all(|v| v.is_finite()).then_some(x)
}

/// Fits the correction on `rows` (see the module documentation): standardises the transformed
/// features with their passage-weighted moments (a part weighted by its row's passages times
/// its share of the row's scaled seconds), then fits `intercept` and `beta` by Gauss-Newton on
/// `sum passages * (seconds - fixed - sum_parts scaled * exp(intercept + beta . z))^2`.
///
/// With one part per row this is the study's fit exactly. `window_m` records which features
/// the parts carry: `None` for stretches' own, `Some(m)` for edges' windows of `m` metres.
///
/// # Errors
///
/// If there are no rows, a row has no parts or a non-finite value, a non-positive weight or
/// scaled total, or a pace without a logarithm, the system is singular, or the fit doesn't
/// converge.
#[expect(
    clippy::too_many_lines,
    reason = "checks, moments, iterations: in order"
)]
pub fn fit(
    rows: &[FitRow],
    parts: &[FitPart],
    part: ScaledPart,
    window_m: Option<f64>,
) -> Result<ContextFit, ContextFitError> {
    const P: usize = FEATURES + 1;
    if rows.is_empty() {
        return Err(ContextFitError::NoRows);
    }
    let mut transformed = vec![[0.0; FEATURES]; parts.len()];
    // Each part's weight in the moments.
    let mut weight = vec![0.0; parts.len()];
    for (i, r) in rows.iter().enumerate() {
        let bad = Err(ContextFitError::InvalidRow { row: i });
        let Some(ps) = parts.get(r.parts.clone()).filter(|ps| !ps.is_empty()) else {
            return bad;
        };
        let total: f64 = ps.iter().map(|p| p.scaled_s).sum();
        // A part may be negative (an edge whose share of a regression is), not the whole.
        let ok = r.passages.is_finite()
            && r.passages > 0.0
            && r.seconds.is_finite()
            && r.fixed_s.is_finite()
            && ps.iter().all(|p| p.scaled_s.is_finite())
            && total > 0.0;
        if !ok {
            return bad;
        }
        for (k, p) in r.parts.clone().zip(ps) {
            match p.features.transformed() {
                Some(x) if x.iter().all(|v| v.is_finite()) => transformed[k] = x,
                _ => return bad,
            }
            weight[k] += r.passages * p.scaled_s / total;
        }
    }
    let w_sum: f64 = weight.iter().sum();
    let mut mean = [0.0; FEATURES];
    for (w, x) in weight.iter().zip(&transformed) {
        for j in 0..FEATURES {
            mean[j] += w * x[j] / w_sum;
        }
    }
    let mut sd = [0.0; FEATURES];
    for (w, x) in weight.iter().zip(&transformed) {
        for j in 0..FEATURES {
            sd[j] += w * (x[j] - mean[j]).powi(2) / w_sum;
        }
    }
    let sd = sd.map(|v| v.sqrt() + SD_EPSILON);
    let zs: Vec<[f64; P]> = transformed
        .iter()
        .map(|x| {
            let mut out = [1.0; P];
            for j in 0..FEATURES {
                out[j + 1] = (x[j] - mean[j]) / sd[j];
            }
            out
        })
        .collect();
    let mut coef = [0.0; P];
    let mut last_step = f64::INFINITY;
    for iteration in 1..=MAX_ITERATIONS {
        // The normal equations of the linearised problem: J^T W J step = J^T W residual, with
        // a row's J the sum over its parts of z * (the part's scaled prediction).
        let mut normal = [[0.0; P]; P];
        let mut grad = [0.0; P];
        let mut scale = 0.0;
        for r in rows {
            let mut jac = [0.0; P];
            let mut pred = 0.0;
            for k in r.parts.clone() {
                let eta: f64 = zs[k].iter().zip(&coef).map(|(p, q)| p * q).sum();
                let s = parts[k].scaled_s * eta.exp();
                pred += s;
                for (j, z) in jac.iter_mut().zip(&zs[k]) {
                    *j += z * s;
                }
            }
            let resid = r.seconds - r.fixed_s - pred;
            scale += r.passages * pred * pred;
            for (i, row) in normal.iter_mut().enumerate() {
                grad[i] += r.passages * jac[i] * resid;
                for (cell, jk) in row.iter_mut().zip(&jac) {
                    *cell += r.passages * jac[i] * jk;
                }
            }
        }
        #[expect(clippy::cast_precision_loss, reason = "a handful of coefficients")]
        let ridge = RIDGE * scale / P as f64;
        for (i, row) in normal.iter_mut().enumerate() {
            row[i] += ridge;
        }
        let step = solve(normal, grad).ok_or(ContextFitError::Singular { iteration })?;
        for (ci, si) in coef.iter_mut().zip(step) {
            *ci += si.clamp(-MAX_STEP, MAX_STEP);
        }
        last_step = step.iter().fold(0.0, |m: f64, v| m.max(v.abs()));
        if last_step < TOLERANCE {
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for k in rows.iter().flat_map(|r| r.parts.clone()) {
                let eta: f64 = zs[k].iter().zip(&coef).map(|(p, q)| p * q).sum();
                lo = lo.min(eta);
                hi = hi.max(eta);
            }
            let mut beta = [0.0; FEATURES];
            beta.copy_from_slice(&coef[1..]);
            return Ok(ContextFit {
                part,
                window_m,
                features: FEATURE_NAMES.iter().map(|s| (*s).to_owned()).collect(),
                mean,
                sd,
                intercept: coef[0],
                beta,
                min_log_factor: lo,
                max_log_factor: hi,
                rows: rows.len(),
                passages: rows.iter().map(|r| r.passages).sum(),
                iterations: iteration,
            });
        }
    }
    Err(ContextFitError::NotConverged {
        iterations: MAX_ITERATIONS,
        step: last_step,
    })
}

impl ContextFit {
    /// `intercept + beta . z` for a road's features, unclamped; `None` if they have no
    /// transform ([`RawFeatures::transformed`]).
    #[must_use]
    pub fn log_factor(&self, f: &RawFeatures) -> Option<f64> {
        let x = f.transformed()?;
        // The same arithmetic, in the same order, as the fit's (so a fitted part's factor is
        // inside the fitted range to the last bit).
        let mut z = [1.0; FEATURES + 1];
        for j in 0..FEATURES {
            z[j + 1] = (x[j] - self.mean[j]) / self.sd[j];
        }
        let coef = std::iter::once(self.intercept).chain(self.beta);
        Some(z.iter().zip(coef).map(|(p, q)| p * q).sum())
    }

    /// The factor for a road's features, clamped to the range the fit saw, and whether the
    /// clamp bound; `None` if they have no transform.
    #[must_use]
    pub fn factor(&self, f: &RawFeatures) -> Option<(f64, Clamp)> {
        let l = self.log_factor(f)?;
        let (l, clamp) = if l < self.min_log_factor {
            (self.min_log_factor, Clamp::Low)
        } else if l > self.max_log_factor {
            (self.max_log_factor, Clamp::High)
        } else {
            (l, Clamp::None)
        };
        Some((l.exp(), clamp))
    }

    /// Whether the fit is for the features this code computes.
    #[must_use]
    pub fn has_expected_features(&self) -> bool {
        self.features.iter().map(String::as_str).eq(FEATURE_NAMES)
    }
}

/// The fits for both parts, as `fit-context` writes them and `write-separated --context-fit`
/// reads them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextFits {
    pub whole: ContextFit,
    pub running: ContextFit,
}

impl ContextFits {
    /// The fit for a part.
    #[must_use]
    pub const fn get(&self, part: ScaledPart) -> &ContextFit {
        match part {
            ScaledPart::Whole => &self.whole,
            ScaledPart::Running => &self.running,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol * (1.0 + b.abs())
    }

    /// Deterministic, varied features.
    fn features(i: u32) -> RawFeatures {
        let t = f64::from(i);
        RawFeatures {
            poi_150: (t * 0.37).sin().abs() * 20.0,
            signals_per_km: (t * 0.73).cos().abs() * 6.0,
            turn_lane_share: (t * 0.11).sin().powi(2),
            base_pace_s_per_m: 0.06 + 0.06 * (t * 0.29).cos().abs(),
            intersections_500: 5.0 + (t * 0.53).sin().abs() * 80.0,
        }
    }

    /// Rows of `per_row` parts each whose seconds follow a known correction exactly.
    fn exact(part: ScaledPart, truth: &ContextFit, per_row: u32) -> (Vec<FitRow>, Vec<FitPart>) {
        let (mut rows, mut parts) = (Vec::new(), Vec::new());
        for i in 0..400u32 {
            let fixed_s = match part {
                ScaledPart::Whole => 0.0,
                ScaledPart::Running => 3.0 + f64::from(i % 5),
            };
            let first = parts.len();
            let mut seconds = fixed_s;
            for k in 0..per_row {
                let f = features(i * per_row + k);
                let scaled_s = 20.0 + f64::from((i + k) % 17);
                seconds += scaled_s * truth.log_factor(&f).expect("transform").exp();
                parts.push(FitPart {
                    scaled_s,
                    features: f,
                });
            }
            rows.push(FitRow {
                passages: 10.0 + f64::from(i % 7),
                seconds,
                fixed_s,
                parts: first..parts.len(),
            });
        }
        (rows, parts)
    }

    /// A truth with the rows' own standardisation, so the fit can recover it exactly.
    fn truth_for(part: ScaledPart, per_row: u32) -> ContextFit {
        let base = ContextFit {
            part,
            window_m: None,
            features: FEATURE_NAMES.iter().map(|s| (*s).to_owned()).collect(),
            mean: [0.0; FEATURES],
            sd: [1.0; FEATURES],
            intercept: 0.0,
            beta: [0.0; FEATURES],
            min_log_factor: 0.0,
            max_log_factor: 0.0,
            rows: 0,
            passages: 0.0,
            iterations: 0,
        };
        // Fit on rows with no effect to get the standardisation, then set coefficients.
        let (rows, parts) = exact(part, &base, per_row);
        let mut t = fit(&rows, &parts, part, None).expect("flat fit");
        assert!(t.beta.iter().all(|b| b.abs() < 1e-6) && t.intercept.abs() < 1e-6);
        t.intercept = 0.05;
        t.beta = [0.08, -0.07, 0.03, -0.04, 0.04];
        t
    }

    #[test]
    fn transform_matches_the_study() {
        let f = RawFeatures {
            poi_150: 3.0,
            signals_per_km: 2.0,
            turn_lane_share: 0.25,
            base_pace_s_per_m: 0.1,
            intersections_500: f64::NAN,
        };
        let x = f.transformed().expect("transform");
        assert!(close(x[0], 4f64.ln(), 1e-12));
        assert!(close(x[1], 3f64.ln(), 1e-12));
        assert!(close(x[2], 0.25, 1e-12));
        assert!(close(x[3], 0.1f64.ln(), 1e-12));
        assert!(close(x[4], 0.0, 1e-12), "NaN counts as 0");
        let no_pace = RawFeatures {
            base_pace_s_per_m: 0.0,
            ..f
        };
        assert_eq!(no_pace.transformed(), None);
    }

    #[test]
    fn fit_recovers_a_known_correction_for_both_parts_and_forms() {
        // One part per row (the study's form) and four (per edge).
        for per_row in [1, 4] {
            for part in [ScaledPart::Whole, ScaledPart::Running] {
                let truth = truth_for(part, per_row);
                let (rows, parts) = exact(part, &truth, per_row);
                let got = fit(&rows, &parts, part, Some(150.0)).expect("fit");
                assert!(close(got.intercept, truth.intercept, 1e-6), "{got:?}");
                for j in 0..FEATURES {
                    assert!(close(got.beta[j], truth.beta[j], 1e-6), "{got:?}");
                    assert!(close(got.mean[j], truth.mean[j], 1e-12));
                }
                assert!(got.iterations < 20, "{got:?}");
                assert_eq!(got.window_m, Some(150.0));
                // The range is the parts' own: every part's factor is inside, unclamped.
                for p in &parts {
                    let (f, c) = got.factor(&p.features).expect("factor");
                    assert_eq!(c, Clamp::None);
                    assert!(f > 0.0);
                }
                assert!(got.min_log_factor < got.max_log_factor);
            }
        }
    }

    #[test]
    fn parts_with_equal_features_fit_as_one() {
        // Splitting every row's prior into two parts with the same features changes nothing.
        let truth = truth_for(ScaledPart::Whole, 1);
        let (rows, parts) = exact(ScaledPart::Whole, &truth, 1);
        let mut noisy = rows.clone();
        for (k, r) in noisy.iter_mut().enumerate() {
            r.seconds *= 1.0 + 0.1 * (f64::from(u32::try_from(k).expect("small")) * 0.7).sin();
        }
        let one = fit(&noisy, &parts, ScaledPart::Whole, None).expect("fit");
        let mut split_parts = Vec::new();
        let mut split_rows = noisy.clone();
        for (r, p) in split_rows.iter_mut().zip(&parts) {
            let first = split_parts.len();
            for share in [0.3, 0.7] {
                split_parts.push(FitPart {
                    scaled_s: p.scaled_s * share,
                    features: p.features,
                });
            }
            r.parts = first..split_parts.len();
        }
        let two = fit(&split_rows, &split_parts, ScaledPart::Whole, None).expect("fit");
        assert!(close(two.intercept, one.intercept, 1e-9), "{one:?} {two:?}");
        for j in 0..FEATURES {
            assert!(close(two.beta[j], one.beta[j], 1e-9));
            assert!(close(two.mean[j], one.mean[j], 1e-12));
            assert!(close(two.sd[j], one.sd[j], 1e-12));
        }
    }

    #[test]
    fn passages_weight_the_fit() {
        // Two rows with the same features and prior, observed at 1.2 and 1.0 times the prior;
        // with 3 times the passages on the first, the factor is their passage-weighted
        // least-squares level, (3 * 1.2 + 1.0) / 4 = 1.15.
        let f = features(3);
        let parts = [FitPart {
            scaled_s: 100.0,
            features: f,
        }];
        let mk = |passages, seconds| FitRow {
            passages,
            seconds,
            fixed_s: 0.0,
            parts: 0..1,
        };
        let rows = [mk(30.0, 120.0), mk(10.0, 100.0)];
        let got = fit(&rows, &parts, ScaledPart::Whole, None).expect("fit");
        assert!(close(got.intercept.exp(), 1.15, 1e-6), "{got:?}");
    }

    #[test]
    fn factors_clamp_to_the_fitted_range() {
        let truth = truth_for(ScaledPart::Whole, 1);
        let (rows, parts) = exact(ScaledPart::Whole, &truth, 1);
        let got = fit(&rows, &parts, ScaledPart::Whole, None).expect("fit");
        // POIs far beyond anything seen push the factor past the top of the range.
        let busy = RawFeatures {
            poi_150: 1e6,
            ..features(0)
        };
        let (f, c) = got.factor(&busy).expect("factor");
        assert_eq!(c, Clamp::High);
        assert!(close(f, got.max_log_factor.exp(), 1e-12));
        let quiet = RawFeatures {
            poi_150: 0.0,
            signals_per_km: 1e6,
            ..features(0)
        };
        assert_eq!(got.factor(&quiet).expect("factor").1, Clamp::Low);
    }

    #[test]
    fn bad_rows_are_refused() {
        let good_part = FitPart {
            scaled_s: 25.0,
            features: features(1),
        };
        let good = FitRow {
            passages: 10.0,
            seconds: 30.0,
            fixed_s: 0.0,
            parts: 0..1,
        };
        assert_eq!(
            fit(&[], &[], ScaledPart::Whole, None),
            Err(ContextFitError::NoRows)
        );
        let bad_rows = [
            (
                FitRow {
                    passages: 0.0,
                    ..good.clone()
                },
                good_part,
            ),
            (
                FitRow {
                    seconds: f64::NAN,
                    ..good.clone()
                },
                good_part,
            ),
            (
                good.clone(),
                FitPart {
                    scaled_s: 0.0,
                    ..good_part
                },
            ),
            (
                good.clone(),
                FitPart {
                    features: RawFeatures {
                        base_pace_s_per_m: -1.0,
                        ..good_part.features
                    },
                    ..good_part
                },
            ),
            (
                FitRow {
                    parts: 1..1,
                    ..good.clone()
                },
                good_part,
            ),
        ];
        for (row, part) in bad_rows {
            let row = FitRow {
                parts: row.parts.start + 1..row.parts.end + 1,
                ..row
            };
            assert_eq!(
                fit(
                    &[good.clone(), row],
                    &[good_part, part],
                    ScaledPart::Whole,
                    None
                ),
                Err(ContextFitError::InvalidRow { row: 1 })
            );
        }
        // A negative part is fine while its row's total is positive.
        let neg = FitPart {
            scaled_s: -5.0,
            ..good_part
        };
        let row = FitRow {
            parts: 1..3,
            ..good.clone()
        };
        assert!(
            fit(
                &[good, row],
                &[good_part, neg, good_part],
                ScaledPart::Whole,
                None
            )
            .is_ok()
        );
    }

    #[test]
    fn small_solver_solves_and_detects_singular_systems() {
        let x = solve([[2.0, 1.0], [1.0, 3.0]], [3.0, 5.0]).expect("solve");
        assert!(close(x[0], 0.8, 1e-12) && close(x[1], 1.4, 1e-12));
        // A zero leading pivot needs a row swap.
        let x = solve([[0.0, 1.0], [1.0, 0.0]], [2.0, 3.0]).expect("solve");
        assert!(close(x[0], 3.0, 1e-12) && close(x[1], 2.0, 1e-12));
        assert_eq!(solve([[1.0, 2.0], [2.0, 4.0]], [1.0, 2.0]), None);
    }

    #[test]
    fn fits_round_trip_through_json() {
        let truth = truth_for(ScaledPart::Running, 1);
        let fits = ContextFits {
            whole: ContextFit {
                part: ScaledPart::Whole,
                ..truth.clone()
            },
            running: ContextFit {
                window_m: Some(0.0),
                ..truth
            },
        };
        let s = serde_json::to_string(&fits).expect("json");
        let back: ContextFits = serde_json::from_str(&s).expect("parse");
        assert_eq!(back, fits);
        assert!(back.get(ScaledPart::Running).has_expected_features());
        assert_eq!(back.get(ScaledPart::Whole).part, ScaledPart::Whole);
        // Files from before `window_m` read as stretch-level fits.
        let old = s.replace(",\"window_m\":null", "");
        assert!(!old.contains("\"window_m\":null"));
        let back: ContextFits = serde_json::from_str(&old).expect("parse");
        assert_eq!(back.whole.window_m, None);
    }
}
