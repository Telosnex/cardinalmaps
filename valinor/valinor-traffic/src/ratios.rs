//! Congestion ratios: how much slower than free flow buses run, per stretch of road and time
//! bin, for scaling car free-flow speeds (bus speeds themselves don't transfer to cars; the
//! ratio between a bus's congested and quiet speeds largely does).
//!
//! # Stretches, not edges
//!
//! Per-edge times are unreliable below about 200 m, even with thousands of passages: reports
//! cluster at fixed places along a shape (GPS cutting corners past short intersection edges, and
//! stale repeated fixes), shifting time between neighbouring edges without losing it. So each
//! shape's matched edges are joined into stretches of at least [`MIN_STRETCH_M`], and every edge
//! of a stretch takes the stretch's ratio. A stretch never spans a road class change (a class
//! change is a real change in how traffic moves) or a break in the matched path (time across a
//! break isn't on the graph).
//!
//! Stretches also break where buses get a lane of their own (a designated bus or HOV lane, a
//! busway): buses there skip queues the cars beside them sit in, so their ratios understate
//! congestion. Those stretches keep their ratios, marked [`Stretch::bus_lane`], for later
//! stages to use as weaker evidence than a shared lane (better than nothing where nothing else
//! is known), but stay out of the road class priors, which they would pull toward free flow.
//!
//! # Free flow
//!
//! A stretch's free-flow pace is its pace at night ([`is_night`]) when it has
//! [`MIN_REFERENCE_PASSAGES`] passages then, and otherwise the passage-weighted pace of its
//! [`FASTEST_BINS`] fastest bins with [`MIN_BIN_PASSAGES`] passages each (daytime-only routes
//! have no night). The fallback picks fast bins, so its noise leans toward a quicker free flow.
//!
//! # Ratios
//!
//! A bin's ratio is the free-flow pace over the bin's pace, at most 1 (free flow is the quiet
//! speed, so faster than it is noise). Where a stretch's bin has few passages, the ratio is
//! shrunk toward its road class's ratio in that bin, with the weight of [`PRIOR_PASSAGES`]
//! passages: toward what similar roads do then, rather than toward 1, which would bias thinly
//! observed roads toward "no congestion".

use std::collections::HashMap;

use crate::shape_edges::EdgeSpan;
use crate::time_bin::TimeBin;

/// The shortest stretch, in meters.
pub const MIN_STRETCH_M: f64 = 200.0;
/// The share of a stretch's length a bin needs times for, for the stretch to have a pace then.
pub const MIN_COVERAGE: f64 = 0.8;
/// A bin needs this many passages to be a free-flow candidate in the fallback.
pub const MIN_BIN_PASSAGES: u32 = 30;
/// Night bins need this many passages in all to be the free-flow reference.
pub const MIN_REFERENCE_PASSAGES: u32 = 100;
/// How many of the fastest bins the fallback free flow pools.
pub const FASTEST_BINS: usize = 3;
/// The weight, in passages, of the road class prior a ratio is shrunk toward.
pub const PRIOR_PASSAGES: f64 = 30.0;

/// Whether a bin is night: midnight to 05:00, and 22:00 on, on any day.
#[inline]
pub const fn is_night(bin: TimeBin) -> bool {
    let h = bin.hour();
    h < 5 || h >= 22
}

/// A run of a shape's consecutive matched edges.
#[derive(Clone, Debug, PartialEq)]
pub struct Stretch {
    /// The edges, as a range of indices into the shape's edges.
    pub first: usize,
    pub end: usize,
    pub length_m: f64,
    pub road_class: String,
    /// Whether buses have a lane of their own along it.
    pub bus_lane: bool,
}

/// Joins a shape's edges (in path order) into stretches of at least `min_m` meters, never
/// across a road class change, a path break, or a change in whether buses have their own lane
/// (`bus_lane`). A short remainder joins the stretch before it when it can; otherwise (a short
/// run between others) it stays short.
pub fn stretches(
    edges: &[EdgeSpan],
    min_m: f64,
    bus_lane: &dyn Fn(&EdgeSpan) -> bool,
) -> Vec<Stretch> {
    let mut out: Vec<Stretch> = Vec::new();
    let mut open: Option<Stretch> = None;
    let joins = |s: &Stretch, e: &EdgeSpan| {
        s.road_class == e.road_class
            && edges[s.end - 1].piece == e.piece
            && s.bus_lane == bus_lane(e)
    };
    let close = |out: &mut Vec<Stretch>, s: Stretch| {
        if s.length_m < min_m
            && let Some(prev) = out.last_mut()
            && prev.end == s.first
            && prev.road_class == s.road_class
            && prev.bus_lane == s.bus_lane
            && edges[prev.end - 1].piece == edges[s.first].piece
        {
            prev.end = s.end;
            prev.length_m += s.length_m;
        } else {
            out.push(s);
        }
    };
    for (i, e) in edges.iter().enumerate() {
        let len = e.end_m - e.start_m;
        match open.as_mut() {
            Some(s) if joins(s, e) => {
                s.end = i + 1;
                s.length_m += len;
            }
            _ => {
                if let Some(s) = open.take() {
                    close(&mut out, s);
                }
                open = Some(Stretch {
                    first: i,
                    end: i + 1,
                    length_m: len,
                    road_class: e.road_class.clone(),
                    bus_lane: bus_lane(e),
                });
            }
        }
        if open.as_ref().is_some_and(|s| s.length_m >= min_m)
            && let Some(s) = open.take()
        {
            out.push(s);
        }
    }
    if let Some(s) = open {
        close(&mut out, s);
    }
    out
}

/// One edge's travel time in one bin: passages, and mean corrected seconds per passage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeBin {
    pub passages: u32,
    pub corrected_s: f64,
}

/// A stretch's pace in one bin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StretchBin {
    /// The fewest passages of its edges with times.
    pub passages: u32,
    /// Seconds per meter over the edges with times.
    pub pace_s_per_m: f64,
    /// The length of those edges, in meters.
    pub covered_m: f64,
}

/// A stretch's pace per bin, from its edges' times (`times[i]` is edge `i`'s, by bin).
/// A bin with times for less than [`MIN_COVERAGE`] of the stretch has none, and so does one
/// whose times add up to no time at all (every report flagged, say), which no vehicle drives.
pub fn stretch_paces(
    stretch: &Stretch,
    edges: &[EdgeSpan],
    times: &[[Option<EdgeBin>; TimeBin::COUNT]],
) -> [Option<StretchBin>; TimeBin::COUNT] {
    let mut out = [None; TimeBin::COUNT];
    for bin in TimeBin::all() {
        let (mut seconds, mut covered, mut passages) = (0.0, 0.0, u32::MAX);
        for i in stretch.first..stretch.end {
            if let Some(t) = times[i][bin.index()] {
                seconds += t.corrected_s;
                covered += edges[i].end_m - edges[i].start_m;
                passages = passages.min(t.passages);
            }
        }
        if covered > 0.0 && covered >= MIN_COVERAGE * stretch.length_m && seconds > 0.0 {
            out[bin.index()] = Some(StretchBin {
                passages,
                pace_s_per_m: seconds / covered,
                covered_m: covered,
            });
        }
    }
    out
}

/// Where a stretch's free-flow pace came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reference {
    Night,
    FastestBins,
}

impl Reference {
    /// A short name for outputs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Night => "night",
            Self::FastestBins => "fastest_bins",
        }
    }
}

/// A stretch's free-flow pace in seconds per meter, and where it came from,
/// or `None` if it has neither enough night passages nor enough well-observed bins.
pub fn free_flow(paces: &[Option<StretchBin>; TimeBin::COUNT]) -> Option<(f64, Reference)> {
    let pooled = |bins: &mut dyn Iterator<Item = StretchBin>| {
        let (mut n, mut weighted) = (0u32, 0.0);
        for b in bins {
            n += b.passages;
            weighted += f64::from(b.passages) * b.pace_s_per_m;
        }
        (n > 0).then(|| (n, weighted / f64::from(n)))
    };
    let night = pooled(
        &mut TimeBin::all()
            .filter(|&b| is_night(b))
            .filter_map(|b| paces[b.index()]),
    );
    if let Some((n, pace)) = night
        && n >= MIN_REFERENCE_PASSAGES
    {
        return Some((pace, Reference::Night));
    }
    let mut candidates: Vec<StretchBin> = paces
        .iter()
        .flatten()
        .copied()
        .filter(|b| b.passages >= MIN_BIN_PASSAGES)
        .collect();
    if candidates.len() < FASTEST_BINS {
        return None;
    }
    candidates.sort_by(|a, b| a.pace_s_per_m.total_cmp(&b.pace_s_per_m));
    pooled(&mut candidates.into_iter().take(FASTEST_BINS))
        .map(|(_, pace)| (pace, Reference::FastestBins))
}

/// A stretch's ratio in one bin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinRatio {
    pub passages: u32,
    pub pace_s_per_m: f64,
    /// Free-flow pace over this bin's pace, at most 1.
    pub ratio: f64,
    /// `ratio` shrunk toward the road class prior.
    pub shrunk: f64,
}

/// Shrinks a ratio from `passages` passages toward `prior`.
#[inline]
pub fn shrink(ratio: f64, passages: u32, prior: f64) -> f64 {
    let n = f64::from(passages);
    (n * ratio + PRIOR_PASSAGES * prior) / (n + PRIOR_PASSAGES)
}

/// A shape's stretch, with its free flow and ratios.
#[derive(Clone, Debug, PartialEq)]
pub struct StretchRatios {
    pub shape: usize,
    pub stretch: Stretch,
    pub free_flow: Option<(f64, Reference)>,
    pub bins: [Option<BinRatio>; TimeBin::COUNT],
}

/// Ratios for every stretch of every shape: `shapes[s]` is a shape's edges in path order and
/// `times[s][i]` edge `i`'s times by bin; `bus_lane` says which edges have a bus lane.
/// Returns the stretches and the road class priors (passage- and length-weighted mean ratio
/// per class and bin, over stretches without a bus lane).
pub fn ratios(
    shapes: &[Vec<EdgeSpan>],
    times: &[Vec<[Option<EdgeBin>; TimeBin::COUNT]>],
    bus_lane: &dyn Fn(&EdgeSpan) -> bool,
) -> (
    Vec<StretchRatios>,
    HashMap<String, [Option<f64>; TimeBin::COUNT]>,
) {
    let mut out = Vec::new();
    for (si, (edges, t)) in shapes.iter().zip(times).enumerate() {
        for stretch in stretches(edges, MIN_STRETCH_M, bus_lane) {
            let paces = stretch_paces(&stretch, edges, t);
            let free = free_flow(&paces);
            let mut bins = [None; TimeBin::COUNT];
            if let Some((free_pace, _)) = free {
                for bin in TimeBin::all() {
                    if let Some(p) = paces[bin.index()] {
                        let ratio = (free_pace / p.pace_s_per_m).min(1.0);
                        bins[bin.index()] = Some(BinRatio {
                            passages: p.passages,
                            pace_s_per_m: p.pace_s_per_m,
                            ratio,
                            shrunk: ratio,
                        });
                    }
                }
            }
            out.push(StretchRatios {
                shape: si,
                stretch,
                free_flow: free,
                bins,
            });
        }
    }
    // Road class priors, weighting each stretch's ratio by passages and length.
    let mut sums: HashMap<String, [(f64, f64); TimeBin::COUNT]> = HashMap::new();
    for s in out.iter().filter(|s| !s.stretch.bus_lane) {
        let entry = sums
            .entry(s.stretch.road_class.clone())
            .or_insert([(0.0, 0.0); TimeBin::COUNT]);
        for (bin, b) in s.bins.iter().enumerate() {
            if let Some(b) = b {
                let w = f64::from(b.passages) * s.stretch.length_m;
                entry[bin].0 += w * b.ratio;
                entry[bin].1 += w;
            }
        }
    }
    let priors: HashMap<String, [Option<f64>; TimeBin::COUNT]> = sums
        .into_iter()
        .map(|(class, s)| (class, s.map(|(r, w)| (w > 0.0).then(|| r / w))))
        .collect();
    for s in &mut out {
        let Some(prior) = priors.get(&s.stretch.road_class) else {
            continue;
        };
        for (bin, b) in s.bins.iter_mut().enumerate() {
            if let (Some(b), Some(p)) = (b.as_mut(), prior[bin]) {
                b.shrunk = shrink(b.ratio, b.passages, p);
            }
        }
    }
    (out, priors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(seq: u32, start: f64, end: f64, class: &str, piece: u32) -> EdgeSpan {
        EdgeSpan {
            seq,
            edge_id: u64::from(seq),
            way_id: 1,
            way_forward: true,
            road_class: class.to_owned(),
            edge_length_m: end - start,
            source: 0.0,
            target: 1.0,
            start_m: start,
            end_m: end,
            piece,
        }
    }

    fn ranges(s: &[Stretch]) -> Vec<(usize, usize)> {
        s.iter().map(|s| (s.first, s.end)).collect()
    }

    #[test]
    fn stretches_reach_the_minimum_and_break_at_class_and_piece() {
        // 80 m edges: Primary x5, Secondary x1, Primary x3 (second piece from the 8th).
        let mut edges = Vec::new();
        for i in 0..9u32 {
            let class = if i == 5 { "Secondary" } else { "Primary" };
            let piece = u32::from(i >= 7);
            edges.push(span(
                i,
                f64::from(i) * 80.0,
                f64::from(i + 1) * 80.0,
                class,
                piece,
            ));
        }
        let s = stretches(&edges, 200.0, &|_| false);
        // 0-3 (240 m); 3-5 (160 m, joins the one before: 400 m); Secondary alone (80 m);
        // edge 6 (Primary, piece 0, 80 m, can't join across the Secondary); piece 1 (160 m).
        assert_eq!(ranges(&s), vec![(0, 5), (5, 6), (6, 7), (7, 9)]);
        assert!((s[0].length_m - 400.0).abs() < 1e-9);
        assert_eq!(s[1].road_class, "Secondary");
        assert!(stretches(&[], 200.0, &|_| false).is_empty());
        // A bus lane on edges 1 and 2 splits the first run three ways; 1-3 (160 m) is short
        // and has no bus-lane stretch before it to join.
        let lane = |e: &EdgeSpan| e.seq == 1 || e.seq == 2;
        let s = stretches(&edges, 200.0, &lane);
        assert_eq!(
            ranges(&s),
            vec![(0, 1), (1, 3), (3, 5), (5, 6), (6, 7), (7, 9)]
        );
        assert!(s[1].bus_lane && !s[0].bus_lane && !s[2].bus_lane);
    }

    fn bin_at(pace: f64, passages: u32) -> StretchBin {
        StretchBin {
            passages,
            pace_s_per_m: pace,
            covered_m: 200.0,
        }
    }

    #[test]
    fn free_flow_prefers_night_then_fastest_bins() {
        let night = TimeBin::from_parts(crate::time_bin::DayType::Weekday, 2).unwrap();
        let noon = TimeBin::from_parts(crate::time_bin::DayType::Weekday, 12).unwrap();
        let mut paces = [None; TimeBin::COUNT];
        paces[night.index()] = Some(bin_at(0.08, 150));
        paces[noon.index()] = Some(bin_at(0.05, 500));
        assert_eq!(free_flow(&paces), Some((0.08, Reference::Night)));
        // Too few night passages: the three fastest well-observed bins instead.
        paces[night.index()] = Some(bin_at(0.08, 20));
        assert_eq!(free_flow(&paces), None, "only one bin has 30 passages");
        for (h, pace) in [(13, 0.06), (14, 0.07), (15, 0.2)] {
            let b = TimeBin::from_parts(crate::time_bin::DayType::Weekday, h).unwrap();
            paces[b.index()] = Some(bin_at(pace, 100));
        }
        let (pace, source) = free_flow(&paces).unwrap();
        assert_eq!(source, Reference::FastestBins);
        // (500 * 0.05 + 100 * 0.06 + 100 * 0.07) / 700
        assert!((pace - 38.0 / 700.0).abs() < 1e-12, "{pace}");
    }

    #[test]
    fn paces_need_coverage() {
        let edges = vec![
            span(0, 0.0, 100.0, "Primary", 0),
            span(1, 100.0, 200.0, "Primary", 0),
            span(2, 200.0, 250.0, "Primary", 0),
        ];
        let stretch = Stretch {
            first: 0,
            end: 3,
            length_m: 250.0,
            road_class: "Primary".to_owned(),
            bus_lane: false,
        };
        let bin = TimeBin::from_index(12).unwrap().index();
        let mut times = vec![[None; TimeBin::COUNT]; 3];
        times[0][bin] = Some(EdgeBin {
            passages: 40,
            corrected_s: 10.0,
        });
        times[1][bin] = Some(EdgeBin {
            passages: 30,
            corrected_s: 20.0,
        });
        // 200 of 250 m: exactly the minimum coverage.
        let p = stretch_paces(&stretch, &edges, &times)[bin].unwrap();
        assert_eq!(p.passages, 30);
        assert!((p.pace_s_per_m - 0.15).abs() < 1e-12);
        times[1][bin] = None;
        assert_eq!(stretch_paces(&stretch, &edges, &times)[bin], None);
        // Times that add up to nothing make no pace (it would be an infinite speed).
        let zero = times[0][bin].map(|t| EdgeBin {
            corrected_s: 0.0,
            ..t
        });
        times[0][bin] = zero;
        times[1][bin] = zero;
        assert_eq!(stretch_paces(&stretch, &edges, &times)[bin], None);
    }

    #[test]
    fn shrinking_weighs_passages_against_the_prior() {
        assert!((shrink(0.5, 30, 0.9) - 0.7).abs() < 1e-12);
        assert!((shrink(0.5, 0, 0.9) - 0.9).abs() < 1e-12);
        assert!((shrink(0.5, 3000, 0.9) - 0.5).abs() < 0.01);
    }

    #[test]
    fn ratios_cap_at_one_and_shrink_toward_the_class() {
        let edges = vec![span(0, 0.0, 250.0, "Primary", 0)];
        let mut times = vec![[None; TimeBin::COUNT]];
        for bin in TimeBin::all() {
            // 25 s at night and 50 s at 17:00; 20 s (faster than free flow) at 06:00.
            let t = match bin.hour() {
                17 => 50.0,
                6 => 20.0,
                _ => 25.0,
            };
            times[0][bin.index()] = Some(EdgeBin {
                passages: 100,
                corrected_s: t,
            });
        }
        let (stretches, priors) = ratios(
            std::slice::from_ref(&edges),
            std::slice::from_ref(&times),
            &|_| false,
        );
        let s = &stretches[0];
        assert_eq!(s.free_flow.map(|f| f.1), Some(Reference::Night));
        let pm = TimeBin::from_parts(crate::time_bin::DayType::Weekday, 17).unwrap();
        let six = TimeBin::from_parts(crate::time_bin::DayType::Weekday, 6).unwrap();
        let b = s.bins[pm.index()].unwrap();
        assert!((b.ratio - 0.5).abs() < 1e-12);
        // The only stretch is its own prior, so shrinking changes nothing.
        assert!((b.shrunk - 0.5).abs() < 1e-12);
        assert!((s.bins[six.index()].unwrap().ratio - 1.0).abs() < 1e-12);
        assert!((priors["Primary"][pm.index()].unwrap() - 0.5).abs() < 1e-12);
        // With a bus lane, it keeps its ratio but sets no prior.
        let (lane, priors) = ratios(&[edges], &[times], &|_| true);
        assert!(lane[0].stretch.bus_lane);
        assert!((lane[0].bins[pm.index()].unwrap().ratio - 0.5).abs() < 1e-12);
        assert!(priors.is_empty());
    }
}
