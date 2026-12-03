//! The block layout read by the route scan.
//!
//! Base and overlay service use this one layout and are scanned by the same code.
//!
//! A lane's times are one contiguous, trip-major grid of `i32`s:
//! `[arrival, departure]` per stop position, one row per trip,
//! with a sentinel row at each end (all `-INFINITY`, then all `+INFINITY`).
//! "No trip yet" is simply the sentinel row at the far end for the direction being searched,
//! so the scan reads a time unconditionally,
//! and an unreachable sentinel time never improves anything.
//! Scanning along a boarded trip is a sequential read of one row;
//! looking for an earlier trip reads the previous row.
//! Nothing in the scan looks at a trip's calendar or identity.

use crate::error::BuildError;
use crate::ids::{DaySlot, RouteId, StopId, TripId};
use crate::timetable::lanes::{RULE_WHEELCHAIR_SHIFT, ResolvedBlock, ResolvedLane};

/// A clock value beyond every real time: an unreachable label.
///
/// It is above [`crate::TIME_LIMIT`] plus [`crate::SECONDS_LIMIT`],
/// and adding a [`crate::SECONDS_LIMIT`] duration to it can't overflow `i32`.
pub(crate) const INFINITY: i32 = 1 << 30;

/// One lane of a route on one day, in an arena.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lane {
    /// Start of the time grid, including the leading sentinel row, in pairs of times.
    ///
    /// Every position holds an arrival and a departure, so a grid always starts at an even
    /// index. Counting pairs lets one arena hold 2^33 times (32 GiB), about 20 service days of
    /// the planet; counting times stopped at 2^32, about 9.
    pub(crate) times_start: u32,
    /// Start of the stop sequence; shared by all lanes of the route.
    pub(crate) stops_start: u32,
    /// Start of the per-position rules.
    pub(crate) rules_start: u32,
    /// Start of the trip identifiers, one per real row.
    pub(crate) trips_start: u32,
    /// How many stop positions the route has.
    pub(crate) stop_count: u32,
    /// How many real trip rows there are (excluding the sentinels).
    pub(crate) trip_count: u32,
    /// The route this lane belongs to.
    pub(crate) route: RouteId,
    /// The service day this lane's trips run on.
    pub(crate) day: DaySlot,
}

/// One route on one day: a run of lanes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Block {
    pub(crate) lanes_start: u32,
    pub(crate) lane_count: u32,
    /// The earliest arrival anywhere in the block.
    pub(crate) earliest_arrival: i32,
    /// The latest departure anywhere in the block.
    pub(crate) latest_departure: i32,
}

impl Block {
    /// A block with no lanes, which every search prunes without touching any time.
    const EMPTY: Self = Self {
        lanes_start: 0,
        lane_count: 0,
        earliest_arrival: INFINITY,
        latest_departure: -INFINITY,
    };
}

/// Where a route's block for a day lives.
///
/// Stored flat, by `(route, day)`.
/// `arena` indexes the snapshot's `[base, overlay]` pair,
/// so choosing the arena costs an array index rather than a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockRef {
    pub(crate) arena: u8,
    pub(crate) block: u32,
}

impl BlockRef {
    /// The empty block that every arena keeps at index zero.
    pub(crate) const EMPTY: Self = Self { arena: 0, block: 0 };
}

/// How much an arena holds, for reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ArenaUsage {
    /// Route-and-day blocks, not counting the empty block every arena starts with.
    pub blocks: usize,
    /// Lanes across those blocks.
    pub lanes: usize,
    /// Trip rows across those lanes.
    pub trips: usize,
    /// Bytes of block, lane, time, stop, rule, and trip storage.
    pub bytes: usize,
}

/// A flat store of blocks: the base window has one, and an overlay has one.
#[derive(Debug)]
pub(crate) struct Arena {
    pub(crate) blocks: Vec<Block>,
    pub(crate) lanes: Vec<Lane>,
    pub(crate) times: Times,
    pub(crate) stops: Vec<StopId>,
    pub(crate) rules: Vec<u8>,
    pub(crate) trips: Vec<TripId>,
}

impl Arena {
    /// An arena holding only the empty block.
    pub(crate) fn new() -> Self {
        Self {
            blocks: vec![Block::EMPTY],
            lanes: Vec::new(),
            times: Times::default(),
            stops: Vec::new(),
            rules: Vec::new(),
            trips: Vec::new(),
        }
    }

    /// How much this arena holds.
    pub(crate) fn usage(&self) -> ArenaUsage {
        ArenaUsage {
            blocks: self.blocks.len().saturating_sub(1),
            lanes: self.lanes.len(),
            trips: self.trips.len(),
            bytes: size_of_val(self.blocks.as_slice())
                + size_of_val(self.lanes.as_slice())
                + size_of_val(self.times.as_slice())
                + size_of_val(self.stops.as_slice())
                + size_of_val(self.rules.as_slice())
                + size_of_val(self.trips.as_slice()),
        }
    }

    /// Appends the stop sequence of a route, returning its start.
    pub(crate) fn push_stops(&mut self, stops: &[StopId]) -> Result<u32, BuildError> {
        let start = offset_of(self.stops.len())?;
        self.stops.extend_from_slice(stops);
        Ok(start)
    }

    /// Lays out a block, returning its index.
    ///
    /// `stops_start` must be the route's sequence in this arena,
    /// and every lane's trips must have exactly `stop_count` events.
    pub(crate) fn push_block(
        &mut self,
        route: RouteId,
        day: DaySlot,
        stops_start: u32,
        stop_count: usize,
        block: &ResolvedBlock,
        stop_access: &[bool],
    ) -> Result<u32, BuildError> {
        if block.trip_count() == 0 {
            return Ok(0);
        }
        let lanes_start = offset_of(self.lanes.len())?;
        let mut earliest_arrival = INFINITY;
        let mut latest_departure = -INFINITY;
        for lane in block.lanes() {
            let (lane_earliest, lane_latest) =
                self.push_lane(route, day, stops_start, stop_count, lane, stop_access)?;
            earliest_arrival = earliest_arrival.min(lane_earliest);
            latest_departure = latest_departure.max(lane_latest);
        }
        let index = offset_of(self.blocks.len())?;
        self.blocks.push(Block {
            lanes_start,
            lane_count: offset_of(block.lanes().len())?,
            earliest_arrival,
            latest_departure,
        });
        Ok(index)
    }

    fn push_lane(
        &mut self,
        route: RouteId,
        day: DaySlot,
        stops_start: u32,
        stop_count: usize,
        lane: &ResolvedLane,
        stop_access: &[bool],
    ) -> Result<(i32, i32), BuildError> {
        for trip in lane.trips() {
            if trip.events.len() != stop_count {
                return Err(BuildError::WrongStopCount {
                    trip: trip.trip,
                    expected: stop_count,
                    got: trip.events.len(),
                });
            }
        }

        // A lane's reference spends one bit on its arena; see `LaneRef`.
        if self.lanes.len() >= 1 << 31 {
            return Err(BuildError::TableTooLarge);
        }
        // Only pairs are ever written to `times`; see `Lane::times_start`.
        assert_eq!(self.times.len() % 2, 0, "time grids start on a pair");
        let times_start = offset_of(self.times.len() / 2)?;
        let rules_start = offset_of(self.rules.len())?;
        let trips_start = offset_of(self.trips.len())?;

        // Each position's byte holds the rules twice, the wheelchair copy only at stops a rider
        // in a wheelchair may use, so the scan tests one byte against one mask either way.
        let stops = &self.stops[stops_start as usize..][..stop_count];
        for (position, byte) in lane.rules_bytes().into_iter().enumerate() {
            let accessible = stop_access
                .get(stops[position].index())
                .copied()
                .unwrap_or(true);
            let wheelchair = if accessible {
                byte << RULE_WHEELCHAIR_SHIFT
            } else {
                0
            };
            self.rules.push(byte | wheelchair);
        }
        self.times
            .extend(core::iter::repeat_n(-INFINITY, stop_count * 2));
        let mut earliest_arrival = INFINITY;
        let mut latest_departure = -INFINITY;
        for trip in lane.trips() {
            self.trips.push(trip.trip);
            for event in &trip.events {
                let arrival = event.arrival.into_inner();
                let departure = event.departure.into_inner();
                earliest_arrival = earliest_arrival.min(arrival);
                latest_departure = latest_departure.max(departure);
                self.times.push(arrival);
                self.times.push(departure);
            }
        }
        self.times
            .extend(core::iter::repeat_n(INFINITY, stop_count * 2));
        self.times.spill_if_large()?;

        self.lanes.push(Lane {
            times_start,
            stops_start,
            rules_start,
            trips_start,
            stop_count: offset_of(stop_count)?,
            trip_count: offset_of(lane.trips().len())?,
            route,
            day,
        });
        Ok((earliest_arrival, latest_departure))
    }

    /// The contiguous time grid of a lane, including both sentinel rows.
    #[inline]
    pub(crate) fn lane_times(&self, lane: &Lane) -> &[i32] {
        let rows = lane.trip_count as usize + 2;
        let len = rows * lane.stop_count as usize * 2;
        &self.times.as_slice()[lane.times_start as usize * 2..][..len]
    }

    /// The stop sequence of a lane.
    #[inline]
    pub(crate) fn lane_stops(&self, lane: &Lane) -> &[StopId] {
        &self.stops[lane.stops_start as usize..][..lane.stop_count as usize]
    }

    /// The per-position rule flags of a lane.
    #[inline]
    pub(crate) fn lane_rules(&self, lane: &Lane) -> &[u8] {
        &self.rules[lane.rules_start as usize..][..lane.stop_count as usize]
    }
}

/// Converts a length to a `u32` table offset.
pub(crate) fn offset_of(len: usize) -> Result<u32, BuildError> {
    u32::try_from(len).map_err(|_| BuildError::TableTooLarge)
}

/// The time grids of an arena: on the heap, or in a file that is mapped once it is complete.
///
/// A planet's window holds most of its bytes here, gigabytes of them. Written to a file and
/// mapped, they are file pages the kernel can drop and read again, so the times of places no one
/// asks about cost no memory, and the window never has them all on the heap at once:
/// while it is built, the grids go to the file in [`SPILL_TIMES`] chunks.
#[derive(Debug, Default)]
pub(crate) struct Times {
    heap: Vec<i32>,
    /// Times already written to the file, which come before `heap`.
    spilled: usize,
    file: Option<SpillFile>,
    mapped: Option<memmap2::Mmap>,
}

#[derive(Debug)]
struct SpillFile {
    writer: std::io::BufWriter<std::fs::File>,
    /// The file's name, where it couldn't be removed while open; see [`Times::finish`].
    path: Option<std::path::PathBuf>,
}

impl Drop for Times {
    /// Removes a file left by a build that stopped before [`Times::finish`].
    fn drop(&mut self) {
        if let Some(SpillFile {
            path: Some(path), ..
        }) = self.file.take()
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// How many times the heap holds before they are written to the file (64 MB);
/// a few in tests, so that they cross many chunks.
const SPILL_TIMES: usize = if cfg!(test) { 7 } else { 16 << 20 };

impl Times {
    /// Times written to a new file under `directory` as they are added; see [`Self::finish`].
    pub(crate) fn spilling_to(directory: &std::path::Path) -> Result<Self, BuildError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(directory).map_err(spill_error)?;
        let path = directory.join(format!(
            "window-times-{}-{}.bin",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        // Read as well as write: the same handle is mapped once the times are complete.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(spill_error)?;
        // Removed now where the system allows it, so that neither a failed build nor a crash
        // leaves the file on disk: the handle keeps it until the window is dropped.
        let path = std::fs::remove_file(&path).is_err().then_some(path);
        Ok(Self {
            file: Some(SpillFile {
                writer: std::io::BufWriter::with_capacity(1 << 20, file),
                path,
            }),
            heap: Vec::new(),
            spilled: 0,
            mapped: None,
        })
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.spilled + self.heap.len()
    }

    #[inline]
    pub(crate) fn push(&mut self, time: i32) {
        self.heap.push(time);
    }

    pub(crate) fn extend(&mut self, times: impl IntoIterator<Item = i32>) {
        self.heap.extend(times);
    }

    /// Writes the heap's times to the file if there are many of them.
    pub(crate) fn spill_if_large(&mut self) -> Result<(), BuildError> {
        if self.heap.len() >= SPILL_TIMES {
            self.spill()?;
        }
        Ok(())
    }

    fn spill(&mut self) -> Result<(), BuildError> {
        use std::io::Write as _;
        let Some(file) = self.file.as_mut() else {
            return Ok(());
        };
        let mut bytes = Vec::with_capacity(self.heap.len() * 4);
        for time in &self.heap {
            bytes.extend_from_slice(&time.to_ne_bytes());
        }
        file.writer.write_all(&bytes).map_err(spill_error)?;
        self.spilled += self.heap.len();
        self.heap.clear();
        Ok(())
    }

    /// Writes the rest to the file and maps it: the mapping keeps the pages, and nothing is left
    /// on disk once the window is dropped. Without a file, does nothing.
    pub(crate) fn finish(&mut self) -> Result<(), BuildError> {
        if self.file.is_none() {
            return Ok(());
        }
        self.spill()?;
        let Some(SpillFile { writer, path }) = self.file.take() else {
            return Ok(());
        };
        let removed = path.map_or(Ok(()), std::fs::remove_file);
        let file = writer
            .into_inner()
            .map_err(|e| spill_error(e.into_error()))?;
        if self.spilled > 0 {
            // SAFETY: the file is this process's own, just written and unlinked, so nothing
            // else can change it while it is mapped.
            let map = unsafe { memmap2::Mmap::map(&file) }.map_err(spill_error)?;
            if map.len() != self.spilled * 4 {
                return Err(BuildError::Spill(
                    "the file is shorter than what was written".into(),
                ));
            }
            self.mapped = Some(map);
        }
        removed.map_err(spill_error)?;
        self.heap = Vec::new();
        Ok(())
    }

    /// Every time, in order.
    #[inline]
    pub(crate) fn as_slice(&self) -> &[i32] {
        match &self.mapped {
            Some(map) => {
                // A mapping is page aligned and the file holds whole `i32`s, so this succeeds.
                <[i32] as zerocopy::FromBytes>::ref_from_bytes(map).unwrap_or(&[])
            }
            None => &self.heap,
        }
    }
}

fn spill_error(error: std::io::Error) -> BuildError {
    BuildError::Spill(error.to_string())
}
