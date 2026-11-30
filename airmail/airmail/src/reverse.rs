//! Reverse geocoding: what is at, or near, a point.
//!
//! Every document is indexed under the S2 cells covering its shape (see
//! `geometry::covering`), so the places near a point are those whose
//! covering meets the cells around it. Those are ranked by how far their
//! center is, which a fast field holds, and the nearest are read and
//! measured exactly, to their shape: a street a few metres away whose
//! center is a kilometre off still comes first. The administrative areas
//! containing the point are found the same way, and checked against their
//! shapes.

use std::collections::{BTreeSet, HashMap};

use anyhow::Result;
use geo::{Closest, ClosestPoint, Distance, Geometry, Haversine, Intersects, Point};
use s2::{cellid::CellID, latlng::LatLng};
use tantivy::{
    Term,
    collector::TopDocs,
    query::{BooleanQuery, Occur, Query, TermQuery},
    schema::IndexRecordOption,
};

use crate::geometry;
use crate::index::{AirmailIndex, FIELD_CENTER, FIELD_KIND, SearchHit};
use crate::poi::{Kind, WofPlace};

/// The farthest a reverse search looks, in metres.
pub const MAX_RADIUS_M: f64 = 5_000.0;

/// How many places near the point are read and measured. They're the nearest
/// by center; reading each costs a stored-document fetch.
const CANDIDATES: usize = 2_000;

/// How many areas containing the point are read.
const AREA_CANDIDATES: usize = 200;

const METRES_PER_DEGREE: f64 = 111_320.0;

/// A place larger than this, in square metres, that merely contains the point
/// says little about it (an island, a national park): it isn't returned. The
/// areas containing the point say where it is at that scale.
pub const MAX_CONTAINING_AREA_M2: f64 = 25e6;

/// Places within the same band of this many metres are ordered by importance:
/// at the White House, the White House before the rooms mapped inside it.
pub const NEAR_BAND_M: f64 = 25.0;

/// What to look for around a point.
#[derive(Debug, Clone)]
pub struct ReverseRequest {
    /// `[lon, lat]`.
    pub point: [f64; 2],
    /// How far to look, in metres, up to [`MAX_RADIUS_M`].
    pub radius_m: f64,
    /// Kinds to return; all but postcodes if empty.
    pub kinds: Vec<Kind>,
    pub limit: usize,
}

/// A place near the point.
#[derive(Debug, Clone)]
pub struct ReverseHit {
    pub hit: SearchHit,
    /// From the point to the nearest part of the place's shape; 0 inside it.
    pub distance_m: f64,
}

/// Places near a point, nearest first, then the areas containing it, most
/// specific first; with the areas every place is in.
#[derive(Debug, Clone, Default)]
pub struct ReverseResults {
    pub hits: Vec<ReverseHit>,
    pub admins: HashMap<u64, WofPlace>,
}

/// From `point` to the nearest part of `shape`, in metres; 0 if it's inside.
#[must_use]
pub fn distance_m(shape: &Geometry<f64>, point: Point<f64>) -> f64 {
    match shape.closest_point(&point) {
        Closest::Intersection(_) => 0.0,
        Closest::SinglePoint(nearest) => Haversine.distance(point, nearest),
        Closest::Indeterminate => f64::INFINITY,
    }
}

/// `[min_lon, min_lat, max_lon, max_lat]` around a point, `radius_m` each way.
fn box_around(lon: f64, lat: f64, radius_m: f64) -> [f64; 4] {
    let dlat = radius_m / METRES_PER_DEGREE;
    let dlon = (radius_m / (METRES_PER_DEGREE * lat.to_radians().cos().max(0.01))).min(180.0);
    let wrap = |x: f64| {
        if x < -180.0 {
            x + 360.0
        } else if x > 180.0 {
            x - 360.0
        } else {
            x
        }
    };
    [
        wrap(lon - dlon),
        (lat - dlat).max(-90.0),
        wrap(lon + dlon),
        (lat + dlat).min(90.0),
    ]
}

impl AirmailIndex {
    fn kind_term(&self, kind: Kind) -> Box<dyn Query> {
        Box::new(TermQuery::new(
            Term::from_field_text(self.field(FIELD_KIND), kind.as_str()),
            IndexRecordOption::Basic,
        ))
    }

    /// Places near a point, and the areas containing it.
    ///
    /// # Errors
    /// If the search fails or a stored document can't be decoded.
    pub fn reverse_blocking(&self, request: &ReverseRequest) -> Result<ReverseResults> {
        let searcher = self.searcher()?;
        let [lon, lat] = request.point;
        let point = Point::new(lon, lat);
        let origin = LatLng::from_degrees(lat, lon);
        let radius_m = request.radius_m.clamp(1.0, MAX_RADIUS_M);
        let kinds: Vec<Kind> = if request.kinds.is_empty() {
            Kind::ALL
                .into_iter()
                .filter(|k| *k != Kind::Postcode)
                .collect()
        } else {
            request.kinds.clone()
        };
        let places: Vec<Kind> = kinds
            .iter()
            .copied()
            .filter(|k| *k != Kind::Admin)
            .collect();

        let mut near = Vec::new();
        if !places.is_empty() {
            let cells =
                geometry::query_cells(&geometry::bbox_rects(box_around(lon, lat, radius_m)));
            let of_kinds = BooleanQuery::union(places.iter().map(|k| self.kind_term(*k)).collect());
            let query = BooleanQuery::new(vec![
                (Occur::Must, self.covering_query(&cells)),
                (Occur::Must, Box::new(of_kinds)),
            ]);
            // Nearest centers score highest.
            let collector = TopDocs::with_limit(CANDIDATES).tweak_score(
                move |segment: &tantivy::SegmentReader| {
                    let center = segment.fast_fields().u64(FIELD_CENTER).ok();
                    move |doc, _score: f32| match center
                        .as_ref()
                        .and_then(|column| column.first(doc))
                    {
                        Some(cell) => -(LatLng::from(CellID(cell)).distance(&origin).rad() as f32),
                        None => f32::NEG_INFINITY,
                    }
                },
            );
            for (_, address) in searcher.search(&query, &collector)? {
                let hit = self.hit(&searcher, address, 0.0)?;
                let distance = distance_m(&hit.geometry, point);
                if distance > radius_m
                    || (distance == 0.0
                        && geometry::area_m2(&hit.geometry) > MAX_CONTAINING_AREA_M2)
                {
                    continue;
                }
                near.push(ReverseHit {
                    distance_m: distance,
                    hit,
                });
            }
            rank_near(&mut near);
        }

        let mut areas = Vec::new();
        if kinds.contains(&Kind::Admin) {
            // Its leaf cell: documents whose covering contains it.
            let cell = CellID::from(origin);
            let query = BooleanQuery::new(vec![
                (Occur::Must, self.covering_query(&[cell])),
                (Occur::Must, self.kind_term(Kind::Admin)),
            ]);
            for (_, address) in searcher.search(
                &query,
                &TopDocs::with_limit(AREA_CANDIDATES).order_by_score(),
            )? {
                let hit = self.hit(&searcher, address, 0.0)?;
                if hit.geometry.intersects(&point) {
                    areas.push(ReverseHit {
                        distance_m: 0.0,
                        hit,
                    });
                }
            }
            let size = |h: &ReverseHit| h.hit.wof.as_ref().map_or(f64::INFINITY, |w| w.size);
            areas.sort_by(|a, b| size(a).total_cmp(&size(b)));
        }

        let mut hits: Vec<ReverseHit> = near.into_iter().chain(areas).collect();
        hits.truncate(request.limit);
        let ids: BTreeSet<u64> = hits
            .iter()
            .flat_map(|h| h.hit.admin_ids.iter().copied())
            .collect();
        let admins = self.admins(&searcher, &ids)?;
        Ok(ReverseResults { hits, admins })
    }
}

/// A containing shape larger than this is a district or a large park: it ranks
/// after the streets of its band. Historic Filipinotown, Los Angeles, is 147 ha.
pub const LARGE_AREA_M2: f64 = 500_000.0;

/// Tags that make a place more than a structure: a building with one of them
/// is a destination itself (the Eiffel Tower), not only where places are.
const PLACE_KEYS: [&str; 15] = [
    "amenity",
    "shop",
    "tourism",
    "leisure",
    "office",
    "craft",
    "healthcare",
    "historic",
    "man_made",
    "public_transport",
    "railway",
    "aeroway",
    "sport",
    "club",
    "emergency",
];

/// Where a place ranks within its band of distance; lower first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// A place inside a plain building that contains the point: the store in
    /// the apartment block tapped.
    InBuilding,
    Other,
    /// At a house, the house, not its street.
    Street,
    /// A large shape that contains the point: a district, a large park.
    LargeArea,
}

fn contains_point(h: &ReverseHit) -> bool {
    h.distance_m == 0.0
        && matches!(
            h.hit.geometry,
            Geometry::Polygon(_) | Geometry::MultiPolygon(_)
        )
}

/// A building and nothing more: no tag that makes it a place of its own.
fn is_plain_building(hit: &SearchHit) -> bool {
    hit.tag("building").is_some_and(|v| v != "no")
        && !PLACE_KEYS.iter().any(|key| hit.tag(key).is_some())
}

/// Orders places near a point: by band of distance, then by [`Rank`], then the
/// more important, then the nearer, then the smaller. Large containing shapes
/// go smallest first.
///
/// At 330 North Westlake Avenue, Los Angeles, importance alone put Historic
/// Filipinotown (0.39) and the apartment block (0.13) before the Target in it
/// (0.08). At the Eiffel Tower, the tower (0.46) must stay before its floors.
fn rank_near(near: &mut [ReverseHit]) {
    let area = |h: &ReverseHit| geometry::area_m2(&h.hit.geometry);
    let buildings: Vec<Geometry<f64>> = near
        .iter()
        .filter(|h| contains_point(h) && area(h) <= LARGE_AREA_M2 && is_plain_building(&h.hit))
        .map(|h| h.hit.geometry.clone())
        .collect();
    let rank = |h: &ReverseHit| {
        if h.hit.kind == Kind::Street {
            Rank::Street
        } else if contains_point(h) && area(h) > LARGE_AREA_M2 {
            Rank::LargeArea
        } else if !contains_point(h) && buildings.iter().any(|b| b.intersects(&h.hit.center)) {
            Rank::InBuilding
        } else {
            Rank::Other
        }
    };
    let band = |h: &ReverseHit| (h.distance_m / NEAR_BAND_M).floor();
    near.sort_by(|a, b| {
        let (ra, rb) = (rank(a), rank(b));
        band(a).total_cmp(&band(b)).then(ra.cmp(&rb)).then_with(|| {
            if ra == Rank::LargeArea {
                area(a).total_cmp(&area(b))
            } else {
                b.hit
                    .importance
                    .total_cmp(&a.hit.importance)
                    .then(a.distance_m.total_cmp(&b.distance_m))
                    .then(area(a).total_cmp(&area(b)))
            }
        })
    });
}

#[cfg(test)]
mod test {
    use super::*;
    use geo::{LineString, Polygon, coord};

    #[test]
    fn distance_is_to_the_nearest_part_of_the_shape() {
        let point = Point::new(0.0, 0.0);
        assert_eq!(distance_m(&Geometry::Point(point), point), 0.0);
        let square = Polygon::new(
            LineString::from(vec![
                (-1.0, -1.0),
                (1.0, -1.0),
                (1.0, 1.0),
                (-1.0, 1.0),
                (-1.0, -1.0),
            ]),
            vec![],
        );
        assert_eq!(distance_m(&Geometry::Polygon(square), point), 0.0);
        // A line 0.001° north: about 111 m.
        let line = Geometry::LineString(LineString::from(vec![
            coord! { x: -5.0, y: 0.001 },
            coord! { x: 5.0, y: 0.001 },
        ]));
        let d = distance_m(&line, point);
        assert!((d - 111.2).abs() < 1.0, "{d}");
    }

    fn hit(
        name: &str,
        tags: &[(&str, &str)],
        kind: Kind,
        geometry: Geometry<f64>,
        importance: f64,
        distance_m: f64,
    ) -> ReverseHit {
        use geo::Centroid;
        ReverseHit {
            hit: SearchHit {
                score: 0.0,
                kind,
                tags: std::iter::once(("name".to_string(), name.to_string()))
                    .chain(
                        tags.iter()
                            .map(|(k, v)| ((*k).to_string(), (*v).to_string())),
                    )
                    .collect(),
                poi: None,
                osm: None,
                wof: None,
                admin_ids: vec![],
                center: geometry.centroid().unwrap_or(Point::new(0.0, 0.0)),
                geometry,
                importance,
            },
            distance_m,
        }
    }

    /// A square of `half` degrees either side of (0, 0).
    fn square(half: f64) -> Geometry<f64> {
        Geometry::Polygon(Polygon::new(
            LineString::from(vec![
                (-half, -half),
                (half, -half),
                (half, half),
                (-half, half),
                (-half, -half),
            ]),
            vec![],
        ))
    }

    fn at(x: f64, y: f64) -> Geometry<f64> {
        Geometry::Point(Point::new(x, y))
    }

    fn street_at(y: f64) -> Geometry<f64> {
        Geometry::LineString(LineString::from(vec![(-1.0, y), (1.0, y)]))
    }

    fn names(near: &[ReverseHit]) -> Vec<&str> {
        near.iter().map(|h| h.hit.tag("name").unwrap()).collect()
    }

    /// 330 North Westlake Avenue, Los Angeles: the store, the apartment block
    /// it is in, the bus stop, the street, then the district.
    #[test]
    fn a_store_comes_before_its_building_and_the_district() {
        let mut near = vec![
            hit(
                "district",
                &[("historic", "district")],
                Kind::Poi,
                square(0.006),
                0.39,
                0.0,
            ),
            hit(
                "building",
                &[("building", "apartments")],
                Kind::Poi,
                square(0.0003),
                0.13,
                0.0,
            ),
            hit("street", &[], Kind::Street, street_at(0.0005), 0.17, 20.0),
            hit(
                "bus stop",
                &[("highway", "bus_stop")],
                Kind::Poi,
                at(0.0, 0.0004),
                0.04,
                16.7,
            ),
            hit(
                "store",
                &[("shop", "department_store")],
                Kind::Poi,
                at(0.0001, 0.0),
                0.08,
                11.0,
            ),
        ];
        rank_near(&mut near);
        assert_eq!(
            names(&near),
            ["store", "building", "bus stop", "street", "district"]
        );
    }

    /// The Eiffel Tower is a place itself, not only where its floors are.
    #[test]
    fn a_landmark_building_stays_before_its_parts() {
        let mut near = vec![
            hit(
                "2e étage",
                &[("building:part", "yes"), ("tourism", "viewpoint")],
                Kind::Poi,
                at(0.0, 0.00003),
                0.12,
                3.0,
            ),
            hit(
                "tower",
                &[
                    ("building", "tower"),
                    ("man_made", "tower"),
                    ("tourism", "attraction"),
                ],
                Kind::Poi,
                square(0.0007),
                0.46,
                0.0,
            ),
            hit(
                "restaurant",
                &[("amenity", "restaurant")],
                Kind::Poi,
                at(0.0, 0.00006),
                0.11,
                6.4,
            ),
        ];
        rank_near(&mut near);
        assert_eq!(names(&near), ["tower", "2e étage", "restaurant"]);
    }

    /// Without a building containing the point, the order is as before: streets
    /// last, then the more important.
    #[test]
    fn outside_any_building_importance_decides() {
        let mut near = vec![
            hit("street", &[], Kind::Street, street_at(0.0001), 0.9, 3.0),
            hit(
                "cafe",
                &[("amenity", "cafe")],
                Kind::Poi,
                at(0.0001, 0.0),
                0.05,
                11.0,
            ),
            hit(
                "museum",
                &[("tourism", "museum")],
                Kind::Poi,
                at(0.0, 0.0001),
                0.3,
                11.0,
            ),
        ];
        rank_near(&mut near);
        assert_eq!(names(&near), ["museum", "cafe", "street"]);
    }

    #[test]
    fn the_box_is_wider_in_degrees_away_from_the_equator() {
        let [w, s, e, n] = box_around(0.0, 60.0, 1_000.0);
        assert!(((n - s) - 2.0 * 1_000.0 / METRES_PER_DEGREE).abs() < 1e-9);
        assert!((e - w) > 1.9 * (n - s));
        // Across the antimeridian, it wraps, as `bbox_rects` expects.
        let [w, _, e, _] = box_around(179.999, 0.0, 1_000.0);
        assert!(w > e, "{w} {e}");
    }
}
