//! Cells: the areas rows are reported under, and the coarser regions that share a weekly curve.
//!
//! The grid is Valhalla's level 2 ("local") tiling: 0.25° squares numbered row by row,
//! `id = row × 1440 + column`, with rows counted north from −90° latitude and columns east
//! from −180° longitude (`valhalla_graphtile::tile_hierarchy::STANDARD_LEVELS[2]`).
//! It is used for every road class, though the routing graph keeps motorways and arterials in
//! larger tiles, because those are too large to be an area (see "Cells" in the design).
//!
//! A [`Cell`] is a whole tile, or one of its sixteen districts: the tile split 4 × 4,
//! numbered `sub_row × 4 + sub_column` from the tile's south-west corner.
//! Nothing finer than a district is ever reported or stored.
//!
//! # Which cell a point is in
//!
//! As in Valhalla's `Tiles::TileId`, a point on the line between two cells belongs to the cell
//! north or east of it, except on the grid's own north and east edges (latitude 90° and
//! longitude 180°), which belong to the last row and column.
//! Longitude 180° is not wrapped to −180°.
//! Points outside the grid, and NaN, are refused ([`CoordinateError`]).
//!
//! The arithmetic is exact: adding 180° or 90° is the only rounding step, and scaling by a
//! power of two (a tile is 1/4°, a district 1/16°, a curve region 4°) never rounds,
//! so a district is always in the tile computed from the same point,
//! and a tile in the curve region computed from it.
//! The one place this can differ from mainline is a longitude so close below 180° that adding
//! 180° rounds it to 360°: mainline then returns column 1440, which is the next row's first
//! tile; this module keeps it in column 1439.

use core::cmp::Ordering;
use core::fmt;

use nutype::nutype;
use thiserror::Error;

/// The side of a tile, in degrees (Valhalla's level 2 tile size).
pub const TILE_DEGREES: f64 = 0.25;
/// Tiles in a row of the grid: 360° / 0.25°.
pub const TILE_COLUMNS: u32 = 1440;
/// Rows of tiles in the grid: 180° / 0.25°.
pub const TILE_ROWS: u32 = 720;
/// The number of tiles; every [`TileId`] is below it.
pub const TILE_COUNT: u32 = TILE_COLUMNS * TILE_ROWS;
/// Districts along each side of a tile.
pub const DISTRICT_SPLIT: u8 = 4;
/// Districts in a tile; every [`DistrictIndex`] is below it.
pub const DISTRICTS_PER_TILE: u8 = DISTRICT_SPLIT * DISTRICT_SPLIT;
/// The side of a district, in degrees.
pub const DISTRICT_DEGREES: f64 = TILE_DEGREES / 4.0;
/// The side of a curve region, in degrees (Valhalla's level 0 tile size); provisional,
/// see [`CurveRegion::of_tile`].
pub const CURVE_REGION_DEGREES: f64 = 4.0;
/// Curve regions in a row: 360° / 4°.
pub const CURVE_REGION_COLUMNS: u16 = 90;
/// Rows of curve regions: 180° / 4°.
pub const CURVE_REGION_ROWS: u16 = 45;
/// The number of curve regions; every [`CurveRegion`] is below it.
pub const CURVE_REGION_COUNT: u16 = CURVE_REGION_COLUMNS * CURVE_REGION_ROWS;
/// Tiles along each side of a curve region.
const TILES_PER_CURVE_REGION_SIDE: u32 = 16;
/// Districts along each side of a degree.
const DISTRICTS_PER_DEGREE: f64 = 16.0;

// `nutype` validators take literals; these tie them to the constants above.
const _: () = assert!(TILE_COUNT == 1_036_800);
const _: () = assert!(DISTRICTS_PER_TILE == 16);
const _: () = assert!(CURVE_REGION_COUNT == 4050);
const _: () = assert!(TILES_PER_CURVE_REGION_SIDE * TILE_COLUMNS / 16 == TILE_COLUMNS);

/// A tile of the 0.25° grid: Valhalla's level 2 tile ID (`row × 1440 + column`).
#[nutype(
    const_fn,
    validate(less = 1_036_800),
    derive(
        Debug,
        Clone,
        Copy,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        Hash,
        Display,
        Serialize,
        Deserialize
    )
)]
pub struct TileId(u32);

/// One of a tile's sixteen districts: `sub_row × 4 + sub_column`, from the tile's south-west.
#[nutype(
    const_fn,
    validate(less = 16),
    derive(
        Debug,
        Clone,
        Copy,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        Hash,
        Display,
        Serialize,
        Deserialize
    )
)]
pub struct DistrictIndex(u8);

/// A region that shares one weekly curve per class group: for now, the 4° Valhalla level 0
/// tile (`row × 90 + column`) containing the cell. See [`CurveRegion::of_tile`].
#[nutype(
    const_fn,
    validate(less = 4050),
    derive(
        Debug,
        Clone,
        Copy,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        Hash,
        Display,
        Serialize,
        Deserialize
    )
)]
pub struct CurveRegion(u16);

/// A point that is not on the grid.
#[derive(Clone, Copy, Debug, Error, PartialEq)]
pub enum CoordinateError {
    /// A coordinate is NaN.
    #[error("place a point: a coordinate is NaN")]
    NotANumber,
    /// The longitude is outside −180° to 180°.
    #[error("place a point: its longitude {0} isn't from -180 to 180")]
    Longitude(f64),
    /// The latitude is outside −90° to 90°.
    #[error("place a point: its latitude {0} isn't from -90 to 90")]
    Latitude(f64),
}

/// A cell's extent in degrees.
///
/// A cell holds the points with `west ≤ lon < east` and `south ≤ lat < north`,
/// and also those on the grid's own north and east edges (see the module documentation).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

impl Bounds {
    /// The centre (longitude, latitude).
    #[inline]
    #[must_use]
    pub fn centre(&self) -> (f64, f64) {
        (
            f64::midpoint(self.west, self.east),
            f64::midpoint(self.south, self.north),
        )
    }
}

/// The size of a [`Cell`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CellSize {
    /// A whole 0.25° tile.
    Tile,
    /// A sixteenth of a tile.
    District,
}

/// The area a row is reported under: a whole tile, or one of its districts.
///
/// Cells sort by tile, then the whole tile before its districts, then by district:
/// the canonical order of rows (see [`crate::rows`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cell {
    /// A whole tile.
    Tile(TileId),
    /// A district of a tile.
    District(TileId, DistrictIndex),
}

/// A point's column and row on the grid of districts (1/16°), after checking it is on the grid.
fn district_position(lon: f64, lat: f64) -> Result<(u32, u32), CoordinateError> {
    if lon.is_nan() || lat.is_nan() {
        return Err(CoordinateError::NotANumber);
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(CoordinateError::Longitude(lon));
    }
    if !(-90.0..=90.0).contains(&lat) {
        return Err(CoordinateError::Latitude(lat));
    }
    let columns = TILE_COLUMNS * u32::from(DISTRICT_SPLIT);
    let rows = TILE_ROWS * u32::from(DISTRICT_SPLIT);
    Ok((
        grid_index(lon + 180.0, columns),
        grid_index(lat + 90.0, rows),
    ))
}

/// The index of a district along one axis, from degrees past the grid's edge (0 to 360 or 180),
/// with the far edge kept in the last district.
#[inline]
fn grid_index(degrees: f64, count: u32) -> u32 {
    // Scaling by 16 is exact, and the result is from 0 to 5760: the cast is exact too.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a whole number from 0 to 5760"
    )]
    let index = (degrees * DISTRICTS_PER_DEGREE).floor() as u32;
    index.min(count - 1)
}

/// The bounds of a square of the grid, from its column and row in units of `side` degrees.
#[inline]
fn square_bounds(column: u32, row: u32, side: f64) -> Bounds {
    let west = -180.0 + f64::from(column) * side;
    let south = -90.0 + f64::from(row) * side;
    Bounds {
        west,
        south,
        east: west + side,
        north: south + side,
    }
}

impl TileId {
    /// The tile's row, from 0 (south of −89.75°) to 719.
    #[inline]
    #[must_use]
    pub const fn row(self) -> u32 {
        self.into_inner() / TILE_COLUMNS
    }

    /// The tile's column, from 0 (west of −179.75°) to 1439.
    #[inline]
    #[must_use]
    pub const fn column(self) -> u32 {
        self.into_inner() % TILE_COLUMNS
    }

    /// The tile at a row and column, if both are on the grid.
    #[inline]
    #[must_use]
    pub const fn from_row_column(row: u32, column: u32) -> Option<Self> {
        if row >= TILE_ROWS || column >= TILE_COLUMNS {
            return None;
        }
        match Self::try_new(row * TILE_COLUMNS + column) {
            Ok(tile) => Some(tile),
            Err(_) => None,
        }
    }

    /// The tile containing a point (see the module documentation for points on a border).
    ///
    /// # Errors
    ///
    /// Fails for a point off the grid, or with a NaN coordinate.
    #[inline]
    pub fn containing(lon: f64, lat: f64) -> Result<Self, CoordinateError> {
        Cell::containing(lon, lat, CellSize::Tile).map(Cell::tile)
    }

    /// The tile's extent.
    #[inline]
    #[must_use]
    pub fn bounds(self) -> Bounds {
        square_bounds(self.column(), self.row(), TILE_DEGREES)
    }

    /// The curve region containing the tile.
    #[inline]
    #[must_use]
    pub fn curve_region(self) -> CurveRegion {
        CurveRegion::of_tile(self)
    }
}

impl DistrictIndex {
    /// The district's row within its tile, from 0 (south) to 3.
    #[inline]
    #[must_use]
    pub const fn sub_row(self) -> u8 {
        self.into_inner() / DISTRICT_SPLIT
    }

    /// The district's column within its tile, from 0 (west) to 3.
    #[inline]
    #[must_use]
    pub const fn sub_column(self) -> u8 {
        self.into_inner() % DISTRICT_SPLIT
    }

    /// The district at a row and column within a tile, if both are from 0 to 3.
    #[inline]
    #[must_use]
    pub const fn from_sub_row_column(sub_row: u8, sub_column: u8) -> Option<Self> {
        if sub_row >= DISTRICT_SPLIT || sub_column >= DISTRICT_SPLIT {
            return None;
        }
        match Self::try_new(sub_row * DISTRICT_SPLIT + sub_column) {
            Ok(district) => Some(district),
            Err(_) => None,
        }
    }

    /// Every district of a tile, in order.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..DISTRICTS_PER_TILE).filter_map(|i| Self::try_new(i).ok())
    }
}

impl CurveRegion {
    /// The curve region a tile shares its weekly curves with.
    ///
    /// Provisional: the design leaves the region open ("a metro area, a state, or a fixed
    /// coarse grid"). The first guess is the fixed grid of Valhalla's 4° level 0 tiles,
    /// because the trial found one curve carried between Seattle and Minneapolis,
    /// so coarse is probably fine, and a fixed grid needs no boundary data.
    /// Every other way to get a curve region goes through this function.
    /// Changing it changes what a priors file's region numbers mean,
    /// so it needs a new priors file version.
    #[inline]
    #[must_use]
    pub fn of_tile(tile: TileId) -> Self {
        let row = tile.row() / TILES_PER_CURVE_REGION_SIDE;
        let column = tile.column() / TILES_PER_CURVE_REGION_SIDE;
        // Below 45 and 90, so the ID is below 4050.
        let id = row * u32::from(CURVE_REGION_COLUMNS) + column;
        match u16::try_from(id).ok().and_then(|id| Self::try_new(id).ok()) {
            Some(region) => region,
            None => unreachable!("a tile's curve region is on the grid"),
        }
    }

    /// The curve region containing a point.
    ///
    /// # Errors
    ///
    /// Fails for a point off the grid, or with a NaN coordinate.
    #[inline]
    pub fn containing(lon: f64, lat: f64) -> Result<Self, CoordinateError> {
        TileId::containing(lon, lat).map(Self::of_tile)
    }

    /// The region's row, from 0 (south of −86°) to 44.
    #[inline]
    #[must_use]
    pub const fn row(self) -> u16 {
        self.into_inner() / CURVE_REGION_COLUMNS
    }

    /// The region's column, from 0 (west of −176°) to 89.
    #[inline]
    #[must_use]
    pub const fn column(self) -> u16 {
        self.into_inner() % CURVE_REGION_COLUMNS
    }

    /// The region's extent.
    #[inline]
    #[must_use]
    pub fn bounds(self) -> Bounds {
        square_bounds(
            u32::from(self.column()),
            u32::from(self.row()),
            CURVE_REGION_DEGREES,
        )
    }
}

impl Cell {
    /// The cell of a size containing a point (see the module documentation for points on a
    /// border).
    ///
    /// # Errors
    ///
    /// Fails for a point off the grid, or with a NaN coordinate.
    pub fn containing(lon: f64, lat: f64, size: CellSize) -> Result<Self, CoordinateError> {
        let (x, y) = district_position(lon, lat)?;
        let split = u32::from(DISTRICT_SPLIT);
        let Some(tile) = TileId::from_row_column(y / split, x / split) else {
            unreachable!("a district on the grid is in a tile on the grid");
        };
        Ok(match size {
            CellSize::Tile => Self::Tile(tile),
            CellSize::District => {
                // Both are below 4, so they fit in a `u8`.
                #[expect(clippy::cast_possible_truncation, reason = "below 4")]
                let (sub_row, sub_column) = ((y % split) as u8, (x % split) as u8);
                let Some(district) = DistrictIndex::from_sub_row_column(sub_row, sub_column) else {
                    unreachable!("a remainder of 4 is a district's row or column");
                };
                Self::District(tile, district)
            }
        })
    }

    /// The tile, or the district of the tile.
    #[inline]
    #[must_use]
    pub const fn new(tile: TileId, district: Option<DistrictIndex>) -> Self {
        match district {
            None => Self::Tile(tile),
            Some(d) => Self::District(tile, d),
        }
    }

    /// The tile the cell is, or is in: a district's parent.
    #[inline]
    #[must_use]
    pub const fn tile(self) -> TileId {
        match self {
            Self::Tile(t) | Self::District(t, _) => t,
        }
    }

    /// The district, for a district.
    #[inline]
    #[must_use]
    pub const fn district(self) -> Option<DistrictIndex> {
        match self {
            Self::Tile(_) => None,
            Self::District(_, d) => Some(d),
        }
    }

    /// Whether the cell is a tile or a district.
    #[inline]
    #[must_use]
    pub const fn size(self) -> CellSize {
        match self {
            Self::Tile(_) => CellSize::Tile,
            Self::District(..) => CellSize::District,
        }
    }

    /// The cell's extent.
    #[must_use]
    pub fn bounds(self) -> Bounds {
        match self {
            Self::Tile(t) => t.bounds(),
            Self::District(t, d) => {
                let split = u32::from(DISTRICT_SPLIT);
                square_bounds(
                    t.column() * split + u32::from(d.sub_column()),
                    t.row() * split + u32::from(d.sub_row()),
                    DISTRICT_DEGREES,
                )
            }
        }
    }

    /// The cell's centre (longitude, latitude).
    #[inline]
    #[must_use]
    pub fn centre(self) -> (f64, f64) {
        self.bounds().centre()
    }

    /// The curve region containing the cell.
    #[inline]
    #[must_use]
    pub fn curve_region(self) -> CurveRegion {
        CurveRegion::of_tile(self.tile())
    }

    /// The cell's place in the canonical order: its tile, then 0 for the whole tile or
    /// 1 + the district.
    #[inline]
    const fn sort_key(self) -> (u32, u8) {
        match self {
            Self::Tile(t) => (t.into_inner(), 0),
            Self::District(t, d) => (t.into_inner(), d.into_inner() + 1),
        }
    }
}

impl Ord for Cell {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

impl PartialOrd for Cell {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tile(t) => write!(f, "tile {t}"),
            Self::District(t, d) => write!(f, "district {d} of tile {t}"),
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "the grid's arithmetic is exact, so its bounds compare exactly"
)]
pub(crate) mod tests {
    use proptest::prelude::*;
    use valhalla_graphtile::tile_hierarchy::STANDARD_LEVELS;

    use super::*;

    /// Any tile.
    pub(crate) fn any_tile() -> impl Strategy<Value = TileId> {
        (0..TILE_COUNT).prop_map(|i| TileId::try_new(i).expect("in range"))
    }

    /// Any cell, tiles and districts alike.
    pub(crate) fn any_cell() -> impl Strategy<Value = Cell> {
        (any_tile(), proptest::option::of(0..DISTRICTS_PER_TILE)).prop_map(|(t, d)| {
            Cell::new(t, d.map(|d| DistrictIndex::try_new(d).expect("in range")))
        })
    }

    fn district(i: u8) -> DistrictIndex {
        DistrictIndex::try_new(i).expect("in range")
    }

    fn tile(i: u32) -> TileId {
        TileId::try_new(i).expect("in range")
    }

    /// The level's tile ID containing a point, as `valhalla-graphtile` computes it.
    fn graphtile_id(level: usize, lon: f64, lat: f64) -> u64 {
        let tiles = STANDARD_LEVELS[level].tiles_intersecting_bbox(lat, lon, lat, lon);
        assert_eq!(tiles.len(), 1, "a point is in one tile: {lon}, {lat}");
        tiles[0].tile_id()
    }

    #[test]
    fn ids_are_in_range() {
        assert!(TileId::try_new(TILE_COUNT - 1).is_ok());
        assert!(TileId::try_new(TILE_COUNT).is_err());
        assert!(DistrictIndex::try_new(15).is_ok());
        assert!(DistrictIndex::try_new(16).is_err());
        assert!(CurveRegion::try_new(4049).is_ok());
        assert!(CurveRegion::try_new(4050).is_err());
        assert_eq!(
            TileId::from_row_column(719, 1439),
            Some(tile(TILE_COUNT - 1))
        );
        assert_eq!(TileId::from_row_column(720, 0), None);
        assert_eq!(TileId::from_row_column(0, 1440), None);
        assert_eq!(DistrictIndex::from_sub_row_column(3, 3), Some(district(15)));
        assert_eq!(DistrictIndex::from_sub_row_column(4, 0), None);
        assert_eq!(DistrictIndex::from_sub_row_column(0, 4), None);
        assert_eq!(DistrictIndex::all().count(), 16);
        // JSON validates as construction does.
        assert!(serde_json::from_str::<TileId>("1036800").is_err());
        assert!(serde_json::from_str::<TileId>("-1").is_err());
        assert_eq!(
            serde_json::from_str::<TileId>("792230").expect("valid"),
            tile(792_230)
        );
        assert!(serde_json::from_str::<DistrictIndex>("16").is_err());
    }

    #[test]
    fn seattle_is_where_valhalla_puts_it() {
        // Downtown Seattle: row floor(137.6 × 4) = 550, column floor(57.67 × 4) = 230.
        let t = TileId::containing(-122.33, 47.6).expect("on the grid");
        assert_eq!((t.row(), t.column()), (550, 230));
        assert_eq!(t.into_inner(), 792_230);
        // 57.67 × 16 = 922.72 and 137.6 × 16 = 2201.6: sub-column 2, sub-row 1.
        let c = Cell::containing(-122.33, 47.6, CellSize::District).expect("on the grid");
        assert_eq!(c, Cell::District(t, district(6)));
        assert_eq!(c.to_string(), "district 6 of tile 792230");
        assert_eq!(Cell::Tile(t).to_string(), "tile 792230");
        let b = c.bounds();
        assert_eq!(
            (b.west, b.south, b.east, b.north),
            (-122.375, 47.5625, -122.3125, 47.625)
        );
        assert_eq!(c.centre(), (-122.343_75, 47.593_75));
        // The curve region is the 4° tile: row floor(137.6 / 4) = 34, column floor(57.67 / 4) = 14.
        let r = c.curve_region();
        assert_eq!((r.row(), r.column()), (34, 14));
        assert_eq!(r.into_inner(), 34 * 90 + 14);
        assert_eq!(r.bounds().west, -124.0);
        assert_eq!(r.bounds().south, 46.0);
    }

    #[test]
    fn borders_belong_north_and_east() {
        // Exactly on a tile's south-west corner: that tile, its district 0.
        let c = Cell::containing(-122.25, 47.5, CellSize::District).expect("on the grid");
        let b = c.bounds();
        assert_eq!((b.west, b.south), (-122.25, 47.5));
        assert_eq!(c.district(), Some(district(0)));
        // Just below and west of it: the neighbours.
        let sw = Cell::containing(-122.25 - 1e-9, 47.5 - 1e-9, CellSize::District).expect("on");
        assert_eq!(sw.district(), Some(district(15)));
        assert_eq!(sw.tile().row() + 1, c.tile().row());
        assert_eq!(sw.tile().column() + 1, c.tile().column());
        // A district border inside a tile.
        let d = Cell::containing(-122.25 + 0.0625, 47.5 + 0.125, CellSize::District).expect("on");
        assert_eq!(d.district(), Some(district(2 * 4 + 1)));
        assert_eq!(d.tile(), c.tile());
    }

    #[test]
    fn the_edges_of_the_world() {
        let corner = |lon, lat| Cell::containing(lon, lat, CellSize::District).expect("on");
        // South-west corner: tile 0, district 0.
        assert_eq!(corner(-180.0, -90.0), Cell::District(tile(0), district(0)));
        // North-east corner: the last tile, its last district (not wrapped, not off the grid).
        assert_eq!(
            corner(180.0, 90.0),
            Cell::District(tile(TILE_COUNT - 1), district(15))
        );
        // Longitude 180 is the last column, not -180's first.
        assert_eq!(corner(180.0, 0.0).tile().column(), 1439);
        assert_eq!(corner(-180.0, 0.0).tile().column(), 0);
        // Latitude 90 is the last row.
        assert_eq!(corner(0.0, 90.0).tile().row(), 719);
        // The largest longitude below 180 too.
        assert_eq!(corner(180f64.next_down(), 0.0).tile().column(), 1439);
        // -0 is 0.
        assert_eq!(corner(-0.0, -0.0), corner(0.0, 0.0));
        assert_eq!(corner(0.0, 0.0).tile().row(), 360);
        assert_eq!(corner(0.0, 0.0).tile().column(), 720);
        // Negative coordinates just below 0 are in the row and column before.
        assert_eq!(corner(-1e-12, -1e-12).tile().row(), 359);
        assert_eq!(corner(-1e-12, -1e-12).tile().column(), 719);
        assert_eq!(corner(-1e-12, -1e-12).district(), Some(district(15)));
    }

    #[test]
    fn points_off_the_grid_are_refused() {
        for size in [CellSize::Tile, CellSize::District] {
            assert_eq!(
                Cell::containing(f64::NAN, 0.0, size),
                Err(CoordinateError::NotANumber)
            );
            assert_eq!(
                Cell::containing(0.0, f64::NAN, size),
                Err(CoordinateError::NotANumber)
            );
            assert_eq!(
                Cell::containing(180.000_001, 0.0, size),
                Err(CoordinateError::Longitude(180.000_001))
            );
            assert_eq!(
                Cell::containing(-180.000_001, 0.0, size),
                Err(CoordinateError::Longitude(-180.000_001))
            );
            assert_eq!(
                Cell::containing(0.0, 90.5, size),
                Err(CoordinateError::Latitude(90.5))
            );
            assert_eq!(
                Cell::containing(0.0, f64::NEG_INFINITY, size),
                Err(CoordinateError::Latitude(f64::NEG_INFINITY))
            );
            assert_eq!(
                Cell::containing(f64::INFINITY, 0.0, size),
                Err(CoordinateError::Longitude(f64::INFINITY))
            );
        }
        assert_eq!(
            CurveRegion::containing(0.0, f64::NAN),
            Err(CoordinateError::NotANumber)
        );
        assert_eq!(
            CoordinateError::Latitude(91.0).to_string(),
            "place a point: its latitude 91 isn't from -90 to 90"
        );
    }

    #[test]
    fn cells_sort_by_tile_then_whole_tile_first() {
        let mut cells = vec![
            Cell::District(tile(2), district(0)),
            Cell::Tile(tile(3)),
            Cell::District(tile(1), district(15)),
            Cell::Tile(tile(2)),
            Cell::District(tile(2), district(5)),
            Cell::Tile(tile(1)),
        ];
        cells.sort();
        assert_eq!(
            cells,
            [
                Cell::Tile(tile(1)),
                Cell::District(tile(1), district(15)),
                Cell::Tile(tile(2)),
                Cell::District(tile(2), district(0)),
                Cell::District(tile(2), district(5)),
                Cell::Tile(tile(3)),
            ]
        );
        assert_eq!(Cell::new(tile(4), None), Cell::Tile(tile(4)));
        assert_eq!(
            Cell::new(tile(4), Some(district(1))).size(),
            CellSize::District
        );
    }

    proptest! {
        #[test]
        fn tiles_and_curve_regions_are_valhallas(
            lon in -180.0f64..=180.0,
            lat in -90.0f64..=90.0,
        ) {
            let t = TileId::containing(lon, lat).expect("on the grid");
            prop_assert_eq!(u64::from(t.into_inner()), graphtile_id(2, lon, lat));
            let r = CurveRegion::containing(lon, lat).expect("on the grid");
            prop_assert_eq!(u64::from(r.into_inner()), graphtile_id(0, lon, lat));
        }

        #[test]
        fn tile_borders_are_valhallas(row in 0u32..TILE_ROWS, column in 0u32..TILE_COLUMNS) {
            // The exact south-west corners, where rounding would show.
            let t = TileId::from_row_column(row, column).expect("on the grid");
            let b = t.bounds();
            prop_assert_eq!(TileId::containing(b.west, b.south), Ok(t));
            prop_assert_eq!(u64::from(t.into_inner()), graphtile_id(2, b.west, b.south));
        }

        #[test]
        fn a_point_is_inside_its_cells(lon in -180.0f64..180.0, lat in -90.0f64..90.0) {
            let tile = Cell::containing(lon, lat, CellSize::Tile).expect("on the grid");
            let district = Cell::containing(lon, lat, CellSize::District).expect("on the grid");
            prop_assert_eq!(district.tile(), tile.tile());
            prop_assert_eq!(district.curve_region(), tile.curve_region());
            for (cell, side) in [(tile, TILE_DEGREES), (district, DISTRICT_DEGREES)] {
                let b = cell.bounds();
                prop_assert!(b.west <= lon && lon < b.east, "{cell}: {lon} in {b:?}");
                prop_assert!(b.south <= lat && lat < b.north, "{cell}: {lat} in {b:?}");
                prop_assert_eq!(b.east - b.west, side);
                // The centre is in the cell too.
                let (x, y) = cell.centre();
                prop_assert_eq!(Cell::containing(x, y, cell.size()), Ok(cell));
            }
            let r = tile.curve_region().bounds();
            prop_assert!(r.west <= lon && lon < r.east && r.south <= lat && lat < r.north);
        }

        #[test]
        fn district_centres_find_their_district(cell in any_cell()) {
            let (x, y) = cell.centre();
            prop_assert_eq!(Cell::containing(x, y, cell.size()), Ok(cell));
            let b = cell.bounds();
            prop_assert_eq!(Cell::containing(b.west, b.south, cell.size()), Ok(cell));
        }
    }
}
