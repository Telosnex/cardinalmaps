//! What the measurement reads of a `trace_attributes` answer: where each fix matched,
//! and the IDs of the matched path's edges.
//!
//! The request asks for these attributes alongside navigation's own
//! ([`crate::api::matching`]), so one match per fix serves both.

use serde_json::Value;
use valhalla_graphtile::GraphId;

/// A fix's place on the matched path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OnEdge {
    pub(crate) lat: f64,
    pub(crate) lng: f64,
    /// The index of the edge in [`Answer::edges`].
    pub(crate) edge_index: usize,
    /// How far along the whole edge the point is, from 0 at its start to 1 at its end.
    pub(crate) along: f64,
}

/// How one fix matched.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AnswerPoint {
    /// Where it matched (matched on its own, or interpolated along the path between its
    /// neighbours' matches); none if it didn't.
    pub(crate) on: Option<OnEdge>,
    /// Whether the matched path starts again here, not joined to the point before.
    pub(crate) begins_discontinuity: bool,
    /// Whether the matched path stops here, not joined to the point after.
    pub(crate) ends_discontinuity: bool,
}

/// A `trace_attributes` answer, as the measurement reads it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Answer {
    /// One point per fix of the request, in order.
    pub(crate) points: Vec<AnswerPoint>,
    /// The matched path's edges, in order.
    pub(crate) edges: Vec<GraphId>,
}

impl Answer {
    /// The answer in `value` (a 200's body), or none if it isn't one: a point or an edge
    /// without what the request asked for, or an edge index past the edges.
    ///
    /// A point's `distance_along_edge` is clamped to [0, 1], since it is a fraction of the
    /// edge, and the arithmetic of the match may leave it a hair outside.
    pub(crate) fn of(value: &Value) -> Option<Self> {
        let edges = value["edges"]
            .as_array()?
            .iter()
            .map(|edge| GraphId::try_from_id(edge["id"].as_u64()?).ok())
            .collect::<Option<Vec<_>>>()?;
        let points = value["matched_points"]
            .as_array()?
            .iter()
            .map(|point| {
                let flag = |key: &str| point[key].as_bool().unwrap_or(false);
                let on = match point["type"].as_str()? {
                    "matched" | "interpolated" => {
                        let edge_index = usize::try_from(point["edge_index"].as_u64()?).ok()?;
                        if edge_index >= edges.len() {
                            return None;
                        }
                        let along = point["distance_along_edge"].as_f64()?;
                        if !along.is_finite() {
                            return None;
                        }
                        Some(OnEdge {
                            lat: point["lat"].as_f64()?,
                            lng: point["lon"].as_f64()?,
                            edge_index,
                            along: along.clamp(0.0, 1.0),
                        })
                    }
                    _ => None,
                };
                Some(AnswerPoint {
                    on,
                    begins_discontinuity: flag("begin_route_discontinuity"),
                    ends_discontinuity: flag("end_route_discontinuity"),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { points, edges })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u64) -> GraphId {
        GraphId::try_from_id(n).unwrap()
    }

    #[test]
    fn reads_points_and_edges() {
        let answer = Answer::of(&json!({
            "edges": [{"id": 1, "end_heading": 4}, {"id": 2}],
            "matched_points": [
                {"type": "matched", "lat": 1.0, "lon": 2.0, "edge_index": 0,
                 "distance_along_edge": 0.25, "end_route_discontinuity": true},
                {"type": "interpolated", "lat": 1.5, "lon": 2.5, "edge_index": 1,
                 "distance_along_edge": 1.000_001, "begin_route_discontinuity": true},
                {"type": "unmatched", "lat": 3.0, "lon": 4.0},
            ],
        }))
        .unwrap();
        assert_eq!(answer.edges, [id(1), id(2)]);
        assert_eq!(
            answer.points,
            [
                AnswerPoint {
                    on: Some(OnEdge {
                        lat: 1.0,
                        lng: 2.0,
                        edge_index: 0,
                        along: 0.25
                    }),
                    begins_discontinuity: false,
                    ends_discontinuity: true,
                },
                AnswerPoint {
                    on: Some(OnEdge {
                        lat: 1.5,
                        lng: 2.5,
                        edge_index: 1,
                        along: 1.0
                    }),
                    begins_discontinuity: true,
                    ends_discontinuity: false,
                },
                AnswerPoint {
                    on: None,
                    begins_discontinuity: false,
                    ends_discontinuity: false,
                },
            ]
        );
    }

    #[test]
    fn refuses_what_it_did_not_ask_for() {
        // An edge without its ID, a point past the edges, a point without its place.
        for answer in [
            json!({"edges": [{}], "matched_points": []}),
            json!({"edges": [{"id": 1}], "matched_points": [
                {"type": "matched", "lat": 1.0, "lon": 2.0, "edge_index": 1,
                 "distance_along_edge": 0.5}]}),
            json!({"edges": [{"id": 1}], "matched_points": [
                {"type": "matched", "lat": 1.0, "lon": 2.0, "edge_index": 0}]}),
            json!({"matched_points": []}),
        ] {
            assert_eq!(Answer::of(&answer), None, "{answer}");
        }
    }
}
