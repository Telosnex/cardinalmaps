//! Pick from a fresh answer. Old geometry is evidence for what the traveler
//! wants, never a source of directions or of stops to visit.

use crate::api::{directions::NavigableRoute, navigation::NavLocation};
use crate::off_route::Frame;
use ferrostar::models::{GeographicCoordinate, Route};
use rstar::{PointDistance, RTree, primitives::Line};
use std::sync::Arc;

// Space for four full alternate searches.
const MAX_SHAPES: usize = 40;

#[derive(Clone, Debug, Default)]
pub(crate) struct Choices {
    // Oldest answer first, then server rank within each answer. Share just
    // the shapes, without keeping earlier navigation sessions or instructions.
    others: Vec<Arc<[GeographicCoordinate]>>,
    rerouted_at: Option<i64>,
}

impl Choices {
    pub fn planning(routes: &[Route]) -> Vec<Self> {
        if routes.len() <= 1 {
            return vec![Self::default(); routes.len()];
        }
        let shapes: Vec<Arc<[_]>> = routes
            .iter()
            .map(|r| r.geometry.as_slice().into())
            .collect();
        (0..routes.len())
            .map(|i| {
                let mut others = shapes.clone();
                others.remove(i);
                Self {
                    others,
                    rerouted_at: None,
                }
            })
            .collect()
    }

    pub fn rerouted(&self, origin: NavLocation, routes: Vec<Route>) -> Self {
        let mut others = self.others.clone();
        for route in routes {
            // A repeated offer keeps its original place in the history.
            if !others
                .iter()
                .any(|shape| shape.as_ref() == route.geometry.as_slice())
            {
                others.push(route.geometry.into());
            }
        }

        // Retire distant shapes first so repeated searches on the same
        // road preserve the oldest evidence of the traveler's intent.
        let mut excess = others.len().saturating_sub(MAX_SHAPES);
        if excess > 0 {
            let frame = Frame::at(origin.lat, origin.lng);
            others.retain(|shape| {
                if excess == 0
                    || project(&frame, shape).any(|s| s.distance_2(&[0., 0.]) <= 100.0_f64.powi(2))
                {
                    return true;
                }
                excess -= 1;
                false
            });
            others.truncate(MAX_SHAPES);
        }
        Self {
            others,
            rerouted_at: Some(origin.timestamp_ms),
        }
    }
}

type Point = [f64; 2];
type Segment = Line<Point>;

const GAP_CAP: f64 = 100.;
const REPEAT_MS: i64 = 60_000;
const LOOKAHEAD: f64 = 200.;

fn project(frame: &Frame, shape: &[GeographicCoordinate]) -> impl Iterator<Item = Segment> {
    let point = move |p: &GeographicCoordinate| -> Point { frame.xy(p.lat, p.lng).into() };
    shape
        .windows(2)
        .map(move |p| Line::new(point(&p[0]), point(&p[1])))
        .filter(|s| s.length_2().is_finite() && s.length_2() > 0.0)
}

fn distance(index: &RTree<Segment>, point: Point) -> f64 {
    index
        .nearest_neighbor(&point)
        .map_or(f64::INFINITY, |s| s.distance_2(&point).sqrt())
}

// Integrate unsigned separation along both shapes. A crossing can't cancel
// another deviation, and skipping a piece of the chosen route counts too.
// Cap the gap at a block so a short detour doesn't outweigh miles of overlap.
// Dividing by that cap expresses the score in equivalent meters changed.
fn changed_meters(a: &RTree<Segment>, b: &RTree<Segment>) -> f64 {
    fn area(a: &RTree<Segment>, b: &RTree<Segment>) -> f64 {
        a.iter()
            .map(|s| {
                let length = s.length_2().sqrt();
                let samples = (length / 40.0).ceil().min(32.0) as usize;
                let step = length / samples as f64;
                (0..samples)
                    .map(|i| {
                        let t = (i as f64 + 0.5) / samples as f64;
                        let point = std::array::from_fn(|j| s.from[j] + t * (s.to[j] - s.from[j]));
                        step * distance(b, point).min(GAP_CAP)
                    })
                    .sum::<f64>()
            })
            .sum()
    }
    (area(a, b) + area(b, a)) / (2.0 * GAP_CAP)
}

// Require a short track with real displacement. One noisy fix at a crossing
// or a heading while stopped shouldn't undo an explicit route choice.
fn movement(frame: &Frame, origin: NavLocation, fixes: &[NavLocation]) -> Option<Vec<Point>> {
    let mut track = Vec::new();
    let mut last = None;
    for fix in fixes.iter().rev() {
        let age = origin.timestamp_ms.saturating_sub(fix.timestamp_ms);
        if !(0..=12_000).contains(&age) || !(0.0..=25.0).contains(&fix.horizontal_accuracy) {
            continue;
        }
        let (x, y) = frame.xy(fix.lat, fix.lng);
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        let point = [x, y];
        if let Some(time) = last {
            let ms = time - fix.timestamp_ms;
            if ms <= 0 {
                continue;
            }
            if ms > 5_000
                || Line::new(*track.last()?, point).length_2().sqrt() > 20.0 + 0.06 * ms as f64
            {
                break;
            }
        } else if age > 2_000 {
            return None;
        }
        track.push(point);
        last = Some(fix.timestamp_ms);
        if track.len() >= 3 && Line::new(track[0], point).length_2() >= 30.0_f64.powi(2) {
            return Some(track);
        }
    }
    None
}

// Project the recent fixes (newest first) onto the alternate. They must be
// close and advance along it. Trim it at the latest fix for shape comparison.
fn following(mut segments: Vec<Segment>, track: &[Point]) -> Option<Vec<Segment>> {
    let mut along = 0.0;
    let mut end = 0.0;
    let mut latest = 0;
    for (i, point) in track.iter().enumerate() {
        let (index, line) = segments
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.distance_2(point).total_cmp(&b.distance_2(point)))?;
        let gap = line.distance_2(point);
        if gap > 15.0_f64.powi(2) {
            return None;
        }
        let prior = along;
        along = segments[..index]
            .iter()
            .map(|s| s.length_2().sqrt())
            .sum::<f64>()
            + Line::new(line.from, line.nearest_point(point))
                .length_2()
                .sqrt();
        if i == 0 {
            latest = index;
            end = along;
        } else if along > prior + 5.0 {
            // Allow a little jitter, but not a jump across a loop.
            return None;
        }
    }
    if !(20.0..=200.0).contains(&(end - along)) {
        return None;
    }
    let mut remaining = segments.split_off(latest);
    remaining[0].from = remaining[0].nearest_point(&track[0]);
    remaining.retain(|s| s.length_2() > 0.0);
    (!remaining.is_empty()).then_some(remaining)
}

// If a second departure doesn't follow any known alternate, prefer a route
// that continues in the direction of travel over one that circles back.
fn continues(segments: &[Segment], track: &[Point]) -> bool {
    let mut left = LOOKAHEAD;
    let start = segments[0].from;
    let mut end = start;
    for s in segments {
        let length = s.length_2().sqrt();
        let t = (left / length).min(1.0);
        end = std::array::from_fn(|i| s.from[i] + t * (s.to[i] - s.from[i]));
        left -= length * t;
        if left <= 0.0 {
            break;
        }
    }
    let old = track.last().unwrap();
    let forward = (0..2)
        .map(|i| (end[i] - start[i]) * (track[0][i] - old[i]))
        .sum::<f64>();
    forward > 0.5 * (LOOKAHEAD - left) * Line::new(track[0], *old).length_2().sqrt()
}

pub(crate) fn choose(
    previous: &NavigableRoute,
    index: usize,
    origin: NavLocation,
    fixes: &[NavLocation],
    routes: &[Route],
) -> usize {
    if routes.len() < 2 {
        return 0;
    }
    let frame = Frame::at(origin.lat, origin.lng);
    let active = previous.route.geometry.get(index..).unwrap_or_default();
    let mut reference = RTree::bulk_load(project(&frame, active).collect());
    if reference.size() == 0 {
        return 0;
    }

    let choices = &previous.choices;
    let mut repeat = None;
    if let Some(track) = movement(&frame, origin, fixes)
        && distance(&reference, track[0]) >= 20.0
    {
        // Movement qualifies a shape. A slightly closer GPS fit on a
        // shared road says nothing about which later fork was intended.
        let alternate = choices
            .others
            .iter()
            .find_map(|shape| following(project(&frame, shape).collect(), &track));
        if let Some(remaining) = alternate {
            reference = RTree::bulk_load(remaining);
        } else if choices
            .rerouted_at
            .is_some_and(|at| (1..=REPEAT_MS).contains(&origin.timestamp_ms.saturating_sub(at)))
        {
            repeat = Some(track);
        }
    }

    // Preserve router order for small differences. Don't buy a closer shape
    // with a large time penalty, e.g. when live traffic changes.
    let duration = |route: &Route| route.steps.iter().map(|s| s.duration).sum::<f64>();
    let best = duration(&routes[0]);
    let mut scores = Vec::with_capacity(routes.len());
    for (i, route) in routes.iter().enumerate() {
        if duration(route) > best + (best * 0.25).max(90.0) {
            continue;
        }
        let segments: Vec<_> = project(&frame, &route.geometry).collect();
        if segments.is_empty() {
            continue;
        }
        if let Some(track) = &repeat {
            if continues(&segments, track) {
                return i;
            }
            continue;
        }
        let changed = changed_meters(&reference, &RTree::bulk_load(segments));
        scores.push((i, changed));
    }
    let minimum = scores
        .iter()
        .map(|&(_, score)| score)
        .fold(f64::INFINITY, f64::min);
    scores
        .into_iter()
        .find(|&(_, score)| score <= minimum + 25.0)
        .map_or(0, |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::directions::{DirectionsAdapter, DistanceUnits};

    // Synthetic streets in meters, with the latest fix at the origin.
    fn point((x, y): (i32, i32)) -> GeographicCoordinate {
        GeographicCoordinate {
            lat: y as f64 / 111_195.,
            lng: x as f64 / 111_195.,
        }
    }

    fn fix(y: i32, ms: i64) -> NavLocation {
        NavLocation {
            lat: point((0, y)).lat,
            lng: 0.,
            horizontal_accuracy: 4.,
            course: None,
            course_accuracy: None,
            speed: None,
            speed_accuracy: None,
            timestamp_ms: ms,
            fix_id: None,
        }
    }

    fn route(points: &[(i32, i32)]) -> Route {
        Route {
            geometry: points.iter().copied().map(point).collect(),
            bbox: ferrostar::models::BoundingBox {
                sw: point((-500, -500)),
                ne: point((500, 500)),
            },
            distance: 0.,
            steps: vec![],
            waypoints: vec![],
        }
    }

    fn active(points: &[(i32, i32)]) -> NavigableRoute {
        NavigableRoute {
            route: route(points),
            language: "en-US",
            signs: vec![],
            choices: Choices::default(),
        }
    }

    #[test]
    fn preserves_the_chosen_shape_across_crossings_and_resampling() {
        let selected = active(&[(0, 0), (100, 100), (300, -100), (400, 0)]);
        // Equal signed areas on opposite sides of the straight route.
        let direct = route(&[(0, 0), (400, 0)]);
        let close = route(&[
            (0, 0),
            (50, 50),
            (100, 100),
            (200, 0),
            (200, 0),
            (300, -100),
            (400, 0),
        ]);
        let mut routes = vec![direct; 10];
        routes.push(close);
        assert_eq!(choose(&selected, 0, fix(0, 0), &[], &routes), 10);
    }

    #[test]
    fn ignores_the_driven_prefix_and_preserves_router_order_for_near_ties() {
        let selected = active(&[(0, 0), (0, 300), (400, 300), (0, 0), (400, 0)]);
        let near = route(&[(0, 0), (200, 4), (400, 0)]);
        let exact = route(&[(0, 0), (400, 0)]);
        let routes = [near, exact, selected.route.clone()];
        assert_eq!(choose(&selected, 3, fix(0, 0), &[], &routes), 0);
        assert_eq!(choose(&selected, 0, fix(0, 0), &[], &routes), 2);
        assert_eq!(choose(&selected, 99, fix(0, 0), &[], &routes), 0);
        assert_eq!(choose(&selected, 0, fix(0, 0), &[], &routes[..1]), 0);
    }

    // The traveler passed a right turn and is still heading north. The first
    // fresh result circles back to that turn, the other takes the next street.
    fn departure() -> (NavigableRoute, [NavLocation; 3], [Route; 2]) {
        let old = active(&[(0, -120), (0, -50), (400, -50), (400, 0)]);
        let fixes = [fix(-36, 8_000), fix(-18, 9_000), fix(0, 10_000)];
        let back = route(&[(0, 0), (0, 20), (40, 20), (40, -50), (400, -50), (400, 0)]);
        let ahead = route(&[(0, 0), (0, 240), (400, 240), (400, 0)]);
        (old, fixes, [back, ahead])
    }

    #[test]
    fn a_second_departure_can_overrule_a_return_even_without_a_known_alternate() {
        let (mut old, fixes, routes) = departure();
        assert_eq!(choose(&old, 1, fixes[2], &fixes, &routes), 0);
        old.choices = old.choices.rerouted(fix(-120, 0), vec![]);
        assert_eq!(choose(&old, 1, fixes[2], &fixes, &routes), 1);
        old.choices.rerouted_at = Some(-90_000);
        assert_eq!(choose(&old, 1, fixes[2], &fixes, &routes), 0);
    }

    #[test]
    fn recognizes_an_alternate_from_planning_or_a_prior_reroute_after_the_repeat_window() {
        let (mut old, fixes, [back, ahead]) = departure();
        let north = route(&[(0, -120), (0, 240), (400, 240), (400, 0)]);
        let mut planned = Choices::planning(&[old.route.clone(), north.clone()]);
        // Both fresh routes continue north. Only the last follows the known alternate.
        let other = route(&[(0, 0), (0, 200), (400, 0)]);
        let routes = [back, other, ahead];
        for choices in [
            planned.remove(0),
            Choices::default().rerouted(fix(-120, -90_000), vec![north]),
        ] {
            old.choices = choices;
            assert_eq!(choose(&old, 1, fixes[2], &fixes, &routes), 2);
            let reverse = [fix(36, 8_000), fix(18, 9_000), fixes[2]];
            assert_eq!(choose(&old, 1, fixes[2], &reverse, &routes), 0);
        }
    }

    #[test]
    fn oldest_matching_answer_then_server_rank_beats_a_closer_gps_fit() {
        let (mut old, fixes, routes) = departure();
        // Both options fit the fixes. The return route fits exactly, but
        // branches off almost immediately to take the missed turn.
        let north = route(&[(8, -120), (8, 240), (400, 240), (400, 0)]);
        let back = route(&[
            (0, -120),
            (0, 20),
            (40, 20),
            (40, -50),
            (400, -50),
            (400, 0),
        ]);
        let unrelated = route(&[(-80, -120), (-80, 240), (400, 0)]);
        let first = Choices::default().rerouted(fix(-120, 0), vec![unrelated, north.clone()]);
        // An answer with no alternatives must not clear the history. Even
        // a new first-ranked result loses to the earlier second-ranked one.
        old.choices = first
            .rerouted(fix(-90, 1000), vec![])
            .rerouted(fix(-60, 2000), vec![back.clone(), north.clone()]);
        assert_eq!(choose(&old, 1, fixes[2], &fixes, &routes), 1);

        // Within a response, either route can win by rank alone.
        for (ordered, expected) in [
            (vec![north.clone(), back.clone()], 1),
            (vec![back, north], 0),
        ] {
            old.choices = Choices::default().rerouted(fix(-120, 0), ordered);
            assert_eq!(choose(&old, 1, fixes[2], &fixes, &routes), expected);
        }
    }

    #[test]
    fn a_long_run_of_reroutes_keeps_the_earliest_nearby_shape() {
        let (mut old, fixes, routes) = departure();
        let north = route(&[(0, -120), (0, 240), (400, 240), (400, 0)]);
        old.choices = Choices::planning(&[old.route.clone(), north]).remove(0);
        for i in 0..60 {
            let far = route(&[(200 + i, -120), (400, 0)]);
            old.choices = old.choices.rerouted(fix(0, i.into()), vec![far]);
        }
        assert_eq!(old.choices.others.len(), MAX_SHAPES);
        assert_eq!(choose(&old, 1, fixes[2], &fixes, &routes), 1);
        assert_eq!(old.choices.others[0][0], point((0, -120)));
    }

    #[test]
    fn jitter_gaps_and_future_fixes_dont_establish_a_change_of_direction() {
        let (mut old, fixes, routes) = departure();
        old.choices = old.choices.rerouted(fix(-120, 0), vec![]);
        for track in [
            [fix(-4, 8000), fix(4, 9000), fixes[2]],
            [fix(-36, 1000), fixes[1], fixes[2]],
            [fixes[0], fixes[1], fix(0, 11000)],
            [
                fixes[0],
                NavLocation {
                    horizontal_accuracy: 100.,
                    ..fixes[1]
                },
                fixes[2],
            ],
            [fixes[0], fixes[0], fixes[2]],
            [fix(-500, 8000), fixes[1], fixes[2]],
        ] {
            assert_eq!(choose(&old, 1, fixes[2], &track, &routes), 0);
        }
    }

    fn adapter() -> DirectionsAdapter {
        DirectionsAdapter::valhalla(
            "offline:route".into(),
            "auto".into(),
            10,
            "en-US".into(),
            DistanceUnits::Miles,
            false,
        )
        .unwrap()
    }

    #[test]
    fn taking_the_first_result_keeps_the_second_ahead_of_the_third() {
        let adapter = adapter();
        let body = include_bytes!("../fixtures/seattle_auto_alternates_details.json");
        let routes = adapter.parse(body.to_vec()).unwrap();
        let mut previous = routes[0].navigable.clone();
        // Start with no cached alternates so the reroute has to supply both.
        previous.choices = Choices::default();
        let result = adapter
            .parse_reroute(body.to_vec(), &previous, 0, fix(0, 0), vec![])
            .unwrap();
        assert_eq!(result.geometry, routes[0].geometry);
        let others = &result.navigable.choices.others;
        assert_eq!(others.len(), 2);
        assert_eq!(&*others[0], routes[1].navigable.route.geometry);
        assert_eq!(&*others[1], routes[2].navigable.route.geometry);
    }

    #[test]
    fn keeps_the_winners_own_details_and_deduplicates_repeated_offers() {
        let adapter = adapter();
        let body = include_bytes!("../fixtures/synthetic_osrm_congestion.json");
        let routes = adapter.parse(body.to_vec()).unwrap();
        let selected = &routes[1];
        let mut previous = selected.navigable.clone();
        for n in 1..=3 {
            let next = adapter
                .parse_reroute(body.to_vec(), &previous, 0, fix(0, n), vec![])
                .unwrap();
            assert_eq!(next.geometry, selected.geometry);
            assert_eq!(next.congestion, selected.congestion);
            assert_eq!(next.steps, selected.steps);
            previous = next.navigable;
            assert_eq!(previous.choices.rerouted_at, Some(n));
            assert_eq!(previous.choices.others.len(), 1);
            assert_eq!(
                &*previous.choices.others[0],
                routes[0].navigable.route.geometry
            );
        }
        // An unusually costly match should not override the router.
        let mut slow = previous.route.clone();
        slow.steps[0].duration += 1000.;
        assert_eq!(
            choose(
                &previous,
                0,
                fix(0, 0),
                &[],
                &[routes[0].navigable.route.clone(), slow]
            ),
            0
        );
    }
}
