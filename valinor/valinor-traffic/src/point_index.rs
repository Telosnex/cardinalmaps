//! Counting points within a radius of a place: a uniform grid over longitude and latitude.
//!
//! Distances are local: a point's offset from the query is taken in metres as
//! `dlon * M_PER_DEG_LON * cos(query latitude)` east and `dlat * M_PER_DEG_LAT` north, the
//! equirectangular approximation the context study used (with its fixed latitude replaced by
//! the query's own, so the index works anywhere). At the radii used here (hundreds of metres)
//! that is exact to well under a metre outside the polar regions. Queries don't wrap around the
//! antimeridian.

use std::collections::HashMap;

/// Metres per degree of latitude (as in the context study).
pub const M_PER_DEG_LAT: f64 = 110_574.0;
/// Metres per degree of longitude at the equator (as in the context study).
pub const M_PER_DEG_LON: f64 = 111_320.0;

/// The smallest cosine of latitude a query scales longitudes by, so that a query near a pole
/// scans a bounded number of cells.
const MIN_COS_LAT: f64 = 0.01;

/// Metres east and north of `(lon0, lat0)` to `(lon, lat)`, scaled at `lat0`.
#[inline]
#[must_use]
pub fn local_offset_m(lon0: f64, lat0: f64, lon: f64, lat: f64) -> (f64, f64) {
    let kx = M_PER_DEG_LON * lat0.to_radians().cos().max(MIN_COS_LAT);
    ((lon - lon0) * kx, (lat - lat0) * M_PER_DEG_LAT)
}

/// Points (longitude, latitude in degrees) bucketed by grid cell.
///
/// Cells are `cell_m / M_PER_DEG_LAT` degrees tall and `cell_m / M_PER_DEG_LON` degrees wide,
/// so they are `cell_m` square at the equator and narrower in metres toward the poles (a query
/// then scans more cells across, never fewer than it needs). A cell size about the usual query
/// radius keeps each query to a few cells.
#[derive(Clone, Debug)]
pub struct PointIndex {
    cell_lat_deg: f64,
    cell_lon_deg: f64,
    cells: HashMap<(i64, i64), Vec<(f64, f64)>>,
    len: usize,
}

impl PointIndex {
    /// Indexes points given as (longitude, latitude); points that aren't finite are left out.
    ///
    /// # Panics
    ///
    /// If `cell_m` isn't positive and finite.
    #[must_use]
    pub fn new(points: impl IntoIterator<Item = (f64, f64)>, cell_m: f64) -> Self {
        assert!(
            cell_m.is_finite() && cell_m > 0.0,
            "cell size must be positive"
        );
        let mut index = Self {
            cell_lat_deg: cell_m / M_PER_DEG_LAT,
            cell_lon_deg: cell_m / M_PER_DEG_LON,
            cells: HashMap::new(),
            len: 0,
        };
        for (lon, lat) in points {
            if !(lon.is_finite() && lat.is_finite()) {
                continue;
            }
            let key = index.cell(lon, lat);
            index.cells.entry(key).or_default().push((lon, lat));
            index.len += 1;
        }
        index
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "finite degrees over a positive cell size are far inside i64"
    )]
    fn cell(&self, lon: f64, lat: f64) -> (i64, i64) {
        (
            (lon / self.cell_lon_deg).floor() as i64,
            (lat / self.cell_lat_deg).floor() as i64,
        )
    }

    /// How many points were indexed.
    #[inline]
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether no point was indexed.
    #[inline]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// How many points lie within `radius_m` (inclusive) of `(lon, lat)`.
    ///
    /// # Performance
    ///
    /// Scans every cell the radius's bounding box touches, so its cost grows with the radius
    /// over the cell size, squared, and with the points per cell.
    #[must_use]
    pub fn count_within(&self, lon: f64, lat: f64, radius_m: f64) -> usize {
        if !(lon.is_finite() && lat.is_finite() && radius_m >= 0.0) {
            return 0;
        }
        let kx = M_PER_DEG_LON * lat.to_radians().cos().max(MIN_COS_LAT);
        let (dlon, dlat) = (radius_m / kx, radius_m / M_PER_DEG_LAT);
        let (x0, y0) = self.cell(lon - dlon, lat - dlat);
        let (x1, y1) = self.cell(lon + dlon, lat + dlat);
        let r2 = radius_m * radius_m;
        let mut n = 0;
        for x in x0..=x1 {
            for y in y0..=y1 {
                let Some(points) = self.cells.get(&(x, y)) else {
                    continue;
                };
                n += points
                    .iter()
                    .filter(|&&(plon, plat)| {
                        let (dx, dy) = ((plon - lon) * kx, (plat - lat) * M_PER_DEG_LAT);
                        dx * dx + dy * dy <= r2
                    })
                    .count();
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A point `east_m` east and `north_m` north of `(lon0, lat0)`.
    fn at(lon0: f64, lat0: f64, east_m: f64, north_m: f64) -> (f64, f64) {
        let kx = M_PER_DEG_LON * lat0.to_radians().cos();
        (lon0 + east_m / kx, lat0 + north_m / M_PER_DEG_LAT)
    }

    /// The count by checking every point.
    fn brute(points: &[(f64, f64)], lon: f64, lat: f64, r: f64) -> usize {
        points
            .iter()
            .filter(|&&(plon, plat)| {
                let (dx, dy) = local_offset_m(lon, lat, plon, plat);
                dx * dx + dy * dy <= r * r
            })
            .count()
    }

    #[test]
    fn counts_points_inside_the_radius_only() {
        let (lon0, lat0) = (-122.33, 47.61);
        let pts = [
            at(lon0, lat0, 0.0, 0.0),
            at(lon0, lat0, 100.0, 0.0),
            at(lon0, lat0, 0.0, -149.0),
            at(lon0, lat0, 151.0, 0.0),
            at(lon0, lat0, 106.0, 106.0), // 149.9 m
            at(lon0, lat0, 107.0, 107.0), // 151.3 m
        ];
        let index = PointIndex::new(pts.iter().copied(), 150.0);
        assert_eq!(index.len(), 6);
        assert_eq!(index.count_within(lon0, lat0, 150.0), 4);
        assert_eq!(index.count_within(lon0, lat0, 0.0), 1);
        assert_eq!(index.count_within(lon0, lat0, 1000.0), 6);
    }

    #[test]
    fn matches_brute_force_across_cell_sizes_and_latitudes() {
        // A deterministic scatter over about 3 km, at three latitudes, with cell sizes smaller
        // than, equal to, and larger than the radius.
        for lat0 in [0.5, 47.6, 70.0] {
            let lon0 = 10.0;
            let pts: Vec<(f64, f64)> = (0..2000)
                .map(|i| {
                    let t = f64::from(i);
                    at(
                        lon0,
                        lat0,
                        ((t * 0.618_034).fract() - 0.5) * 3000.0,
                        ((t * 0.414_214).fract() - 0.5) * 3000.0,
                    )
                })
                .collect();
            for cell in [40.0, 150.0, 900.0] {
                let index = PointIndex::new(pts.iter().copied(), cell);
                for q in 0..40 {
                    let t = f64::from(q);
                    let (lon, lat) = at(
                        lon0,
                        lat0,
                        ((t * 0.3).sin()) * 1200.0,
                        ((t * 0.7).cos()) * 1200.0,
                    );
                    for r in [50.0, 150.0, 500.0] {
                        assert_eq!(
                            index.count_within(lon, lat, r),
                            brute(&pts, lon, lat, r),
                            "lat {lat0} cell {cell} query {q} radius {r}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn handles_negative_coordinates_and_cell_edges() {
        // Points straddling the zero meridian and the equator fall in cells -1 and 0.
        let pts = [(-0.0001, -0.0001), (0.0001, 0.0001), (0.0, 0.0)];
        let index = PointIndex::new(pts, 10.0);
        assert_eq!(index.count_within(0.0, 0.0, 20.0), 3);
        assert_eq!(index.count_within(0.0, 0.0, 5.0), 1);
    }

    #[test]
    fn ignores_non_finite_points_and_queries() {
        let index = PointIndex::new([(f64::NAN, 1.0), (1.0, 1.0)], 100.0);
        assert_eq!(index.len(), 1);
        assert_eq!(index.count_within(f64::NAN, 1.0, 100.0), 0);
        assert_eq!(index.count_within(1.0, 1.0, -1.0), 0);
        assert!(PointIndex::new([], 100.0).is_empty());
    }
}
