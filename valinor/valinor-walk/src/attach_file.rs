//! [`StopAttachments`](crate::StopAttachments) as one flat file, memory-mapped when loaded.
//!
//! Attaching a planet of stops reads the street tile of every stop: most of the network.
//! A server does it once and maps the result, so starting and answering never read those tiles,
//! and the index costs file-backed pages, not anonymous memory.
//!
//! # Layout
//!
//! A header, then `slots` records of `(raw graph ID: u64, first attachment: u32)`, open addressed
//! by [`slot_of`] (a power of two of them, or none), then `entries` records of
//! `(stop: u32, percent: f32 bits, next: u32, side: u8)`. Little endian, alignment one.
//!
//! Opening checks the header, the key, the stop count, and the exact length. Records aren't
//! read, since that would page in the file; a probe gives up after visiting every slot,
//! and an entry index past the end reads as none, so a corrupt file can't hang or panic.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use memmap2::Mmap;
use sha2::{Digest, Sha256};
use valinor_transit::StopId;
use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes as _, IntoBytes as _};
use zerocopy_derive::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::flat_table::TableKey;
use crate::snap::StopSnaps;
use crate::table::{EdgeStop, NONE, slot_of};

const MAGIC: [u8; 8] = *b"VTATCH01";

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct Header {
    magic: [u8; 8],
    key: TableKey,
    stop_count: U32,
    attached_stops: U32,
    slots: U32,
    entries: U32,
}

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct Slot {
    edge: U64,
    first: U32,
}

#[derive(Clone, Copy, Debug, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct Entry {
    stop: U32,
    percent: U32,
    next: U32,
    side: u8,
}

const HEADER_LEN: usize = size_of::<Header>();
const EMPTY_EDGE: u64 = u64::MAX;

/// A hash of everything attachments are made from: the snaps' build and every stop's snap.
pub(crate) fn snaps_key(snaps: &StopSnaps) -> TableKey {
    let mut hash = Sha256::new();
    hash.update(MAGIC);
    hash.update(snaps.build_id().value().to_le_bytes());
    hash.update((snaps.stop_count() as u64).to_le_bytes());
    let mut buffer = Vec::with_capacity(13 * 4096);
    for stop in 0..snaps.stop_count() {
        let point = u32::try_from(stop)
            .ok()
            .and_then(|stop| snaps.point(StopId::new(stop)));
        match point {
            Some(point) => {
                buffer.push(1);
                buffer.extend_from_slice(&point.edge.value().to_le_bytes());
                buffer.extend_from_slice(&point.percent_along.to_bits().to_le_bytes());
            }
            None => buffer.push(0),
        }
        if buffer.len() > 12 * 4096 {
            hash.update(&buffer);
            buffer.clear();
        }
    }
    hash.update(&buffer);
    hash.finalize().into()
}

/// The file name for attachments of `label` (a travel mode) made from snaps with this key.
pub(crate) fn file_name(label: &str, key: &TableKey) -> String {
    let hex: String = key[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("attachments-{label}-{hex}.bin")
}

/// Writes attachments to `path`, through a temporary file renamed over it.
pub(crate) fn write(
    path: &Path,
    key: &TableKey,
    stop_count: usize,
    attached_stops: usize,
    slots: &[(u64, u32)],
    entries: &[EdgeStop],
) -> io::Result<()> {
    let too_large = || io::Error::other("more than 2^32 records");
    let header = Header {
        magic: MAGIC,
        key: *key,
        stop_count: U32::new(u32::try_from(stop_count).map_err(|_| too_large())?),
        attached_stops: U32::new(u32::try_from(attached_stops).map_err(|_| too_large())?),
        slots: U32::new(u32::try_from(slots.len()).map_err(|_| too_large())?),
        entries: U32::new(u32::try_from(entries.len()).map_err(|_| too_large())?),
    };
    let directory = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachments"),
        std::process::id()
    ));
    let result = (|| {
        let mut out = BufWriter::with_capacity(1 << 20, File::create(&temporary)?);
        out.write_all(header.as_bytes())?;
        for &(edge, first) in slots {
            out.write_all(
                Slot {
                    edge: U64::new(edge),
                    first: U32::new(first),
                }
                .as_bytes(),
            )?;
        }
        for entry in entries {
            out.write_all(
                Entry {
                    stop: U32::new(entry.stop),
                    percent: U32::new(entry.percent.to_bits()),
                    next: U32::new(entry.next),
                    side: entry.side,
                }
                .as_bytes(),
            )?;
        }
        let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// Attachments mapped from a file.
#[derive(Debug)]
pub(crate) struct MappedAttachments {
    map: Mmap,
    attached_stops: usize,
    slot_count: usize,
    entry_count: usize,
}

/// Maps an attachments file made from snaps with `key`, of `stop_count` stops.
///
/// # Safety
///
/// The file must not be modified while it is mapped; replace it by renaming over it.
pub(crate) unsafe fn map(
    path: &Path,
    key: &TableKey,
    stop_count: usize,
) -> io::Result<MappedAttachments> {
    let invalid = |reason: &str| io::Error::new(io::ErrorKind::InvalidData, reason.to_owned());
    let file = File::open(path)?;
    // SAFETY: passed on to the caller's promise.
    let map = unsafe { Mmap::map(&file) }?;
    let (header, _) =
        Header::ref_from_prefix(&map).map_err(|_| invalid("shorter than its header"))?;
    if header.magic != MAGIC {
        return Err(invalid("the magic bytes are wrong"));
    }
    if &header.key != key {
        return Err(invalid("made from other snaps"));
    }
    if header.stop_count.get() as usize != stop_count {
        return Err(invalid("for another number of stops"));
    }
    let slot_count = header.slots.get() as usize;
    let entry_count = header.entries.get() as usize;
    if slot_count != 0 && !slot_count.is_power_of_two() {
        return Err(invalid("the slot count isn't a power of two"));
    }
    let expected = HEADER_LEN + slot_count * size_of::<Slot>() + entry_count * size_of::<Entry>();
    if map.len() != expected {
        return Err(invalid("its length doesn't match its header"));
    }
    #[cfg(unix)]
    {
        // Lookups hash all over the index: don't read ahead around each one.
        let _ = map.advise(memmap2::Advice::Random);
    }
    Ok(MappedAttachments {
        attached_stops: header.attached_stops.get() as usize,
        slot_count,
        entry_count,
        map,
    })
}

impl MappedAttachments {
    pub(crate) fn attached_stops(&self) -> usize {
        self.attached_stops
    }

    fn slots(&self) -> &[Slot] {
        let bytes = self
            .map
            .get(HEADER_LEN..HEADER_LEN + self.slot_count * size_of::<Slot>())
            .unwrap_or(&[]);
        <[Slot]>::ref_from_bytes(bytes).unwrap_or(&[])
    }

    fn entries(&self) -> &[Entry] {
        let start = HEADER_LEN + self.slot_count * size_of::<Slot>();
        let bytes = self
            .map
            .get(start..start + self.entry_count * size_of::<Entry>())
            .unwrap_or(&[]);
        <[Entry]>::ref_from_bytes(bytes).unwrap_or(&[])
    }

    /// The first attachment of `edge`, or [`NONE`].
    #[inline]
    pub(crate) fn first(&self, edge: u64) -> u32 {
        let slots = self.slots();
        if slots.is_empty() {
            return NONE;
        }
        let mask = slots.len() - 1;
        let mut at = slot_of(edge, slots.len());
        for _ in 0..slots.len() {
            let slot = slots[at];
            let key = slot.edge.get();
            if key == edge {
                return slot.first.get();
            }
            if key == EMPTY_EDGE {
                return NONE;
            }
            at = (at + 1) & mask;
        }
        NONE
    }

    /// The attachment at `at`: `(stop, percent, next, side)`.
    #[inline]
    pub(crate) fn entry(&self, at: u32) -> Option<(u32, f32, u32, u8)> {
        let entry = self.entries().get(at as usize)?;
        Some((
            entry.stop.get(),
            f32::from_bits(entry.percent.get()),
            entry.next.get(),
            entry.side,
        ))
    }
}
