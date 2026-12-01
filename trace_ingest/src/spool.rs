//! The spool: accepted uploads on local disk until their rows are written into part files.
//!
//! A part file must never hold one upload's rows alone (see `valinor_trace_report::storage`),
//! so uploads wait here, in a pool per week, routing release, and table, until the flusher
//! ([`crate::flush`]) gathers enough of them into a batch and writes the batch's rows as one
//! part. The spool's job is that an upload answered with 204 is never lost and its rows are
//! never stored twice, whenever the process stops.
//!
//! # Layout
//!
//! ```text
//! <spool>/v1/                         one tree per upload schema version
//!   tmp/<upload>/                     an upload being written
//!   pool/<week>/<release>/<upload>/   an accepted upload: speed.json, control.json, or both
//!   gathering/<part>/                 a batch being gathered: batch.json, then <upload>.json
//!   sealed/<part>/                    a batch whose part is to be written
//!   done/<part>/                      a batch whose part is written, being deleted
//!   failed/<part>/                    a batch whose rows can't be read, kept for an operator
//! ```
//!
//! An upload is split by table when it is accepted, and each table's rows (`speed.json` or
//! `control.json`, a JSON array of rows) is an *entry*. Pools, batches, and parts are per
//! week, routing release, and table, so every part holds the rows of at least the minimum
//! number of uploads of one release that had rows of its table: a release only a few phones
//! still run can't single out their rows within a part. `<upload>` and `<part>` are random
//! (128 bits, in hex); nothing in the spool is named after a time. An entry holds rows and
//! nothing else (its release is its directory's); `batch.json` names the batch's week, release,
//! and table, and its part's name is the directory's.
//!
//! # States and transitions
//!
//! An entry is always in exactly one place, because every move is a `rename` within one
//! filesystem, which is atomic. Its state is the directory it is in:
//!
//! | Step | From | To | How |
//! |---|---|---|---|
//! | accept | | staged | write the entries in `tmp/<upload>/`, `fsync` them and the directory |
//! | file | staged | pooled | rename `tmp/<upload>` into its week's and release's pool, `fsync` both parents; then answer 204 |
//! | gather | pooled | gathering | create `gathering/<part>/batch.json` durably, then rename each entry into it, `fsync` |
//! | seal | gathering | sealed | rename `gathering/<part>` to `sealed/<part>`, `fsync` both parents |
//! | write | sealed | sealed | encode the entries' rows as a part, write it at its key; retried until it succeeds |
//! | finish | sealed | done | rename `sealed/<part>` to `done/<part>`, `fsync` both parents |
//! | delete | done | | delete `done/<part>` |
//! | fail | sealed | failed | rename `sealed/<part>` to `failed/<part>` (an entry can't be read) |
//! | return | gathering | pooled | rename each entry back to the pool, then delete the batch |
//!
//! [`Spool::open`] recovers from a stop at any point:
//!
//! - `tmp/` is emptied: those uploads were never answered with 204, so the phone still has them.
//! - `gathering/` batches return their entries to the pool: no part is written before sealing.
//! - `sealed/` batches are written again, at the part key their name gives.
//! - `done/` batches are deleted.
//!
//! # Why rows are never lost or stored twice
//!
//! - **Accepted means durable.** The 204 is sent only after the upload's directory is renamed
//!   into the pool and the rename is `fsync`ed.
//! - **A sealed batch never changes.** Its part name is chosen when it is gathered, and nothing
//!   enters or leaves its directory once it is sealed except by the rename of the whole
//!   directory. So every write of a sealed batch puts the same rows at the same key: a write
//!   that succeeded before a crash is replaced by the same rows, not added to.
//! - **No part is written before its seal is durable.** Otherwise a crash could bring the batch
//!   back as gathering, return its entries to the pool, and seal them again under another
//!   name. If the `fsync` after sealing fails, the batch is kept and the `fsync` tried again
//!   before its part is written ([`Spool::confirm_sealed`]).
//! - **Nothing is deleted before `done` is durable.** If entries were deleted from a batch that
//!   a crash then brought back as sealed, its part would be rewritten with fewer rows (losing
//!   rows, and perhaps holding fewer uploads than the minimum). So `finish` `fsync`s the rename
//!   before `delete` removes anything.
//! - **Entries go back to the pool only from `gathering`,** which no part has been written from.
//!
//! An upload can still be stored twice if the phone sends it again: when the 204 is lost on
//! the way back, or when the service answers 503 after a failure it couldn't undo. Uploads carry
//! no identifier, by design, so the server can't tell a retry from a second drive.
//!
//! # Health
//!
//! [`Spool::check_health`] writes and removes a small file, and logs when that starts failing
//! and when it works again. The flusher calls it on every tick and the health check on every
//! probe; requests never log, so no log line's time is that of a request.
//!
//! # What the spool's disk keeps
//!
//! The files' contents keep no time. The filesystem does keep its own times of each file
//! (when it was created and changed), until the upload is written into a part and deleted:
//! at most a day after the pool meets the minimum, or the end of the week.
//! The spool must not be backed up or copied.
//!
//! The spool is Linux-only (Unix permissions, and `fsync` of directories).

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{error, info, warn};
use valinor_trace_report::storage::{
    ObjectKey, PartName, Released, StorageError, StoredTable, write_parquet,
};
use valinor_trace_report::{
    ControlRow, IsoWeek, RoutingRelease, SCHEMA_VERSION, SpeedRow, Table, ValidUpload,
};

const TMP: &str = "tmp";
const POOL: &str = "pool";
const GATHERING: &str = "gathering";
const SEALED: &str = "sealed";
const DONE: &str = "done";
const FAILED: &str = "failed";
/// The file naming a batch's week, release, and table.
const MANIFEST: &str = "batch.json";
/// `batch.json` while it is written.
const MANIFEST_TMP: &str = "batch.json.tmp";
/// The prefix of the health check's file in `tmp/`.
const PROBE: &str = "probe-";
/// Directories are the service's alone.
const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;
/// How many times filing an upload retries when its pool's directory was removed under it.
const FILE_ATTEMPTS: usize = 3;

/// A failure of the spool.
///
/// Messages never hold rows or paths beyond the spool's own names.
#[derive(Debug, Error)]
pub enum SpoolError {
    /// The filesystem failed.
    #[error("{op}: {source}")]
    Io {
        op: &'static str,
        #[source]
        source: io::Error,
    },
    /// No random name could be had.
    #[error("choose a random name: {0}")]
    Random(getrandom::Error),
    /// The spool holds something its states can't explain.
    #[error("find the spool in a state it can be in: {0}")]
    Corrupt(String),
    /// A spooled entry isn't the JSON it was written as.
    #[error(
        "read a spooled entry: it isn't valid JSON rows ({category} at line {line}, column {column})"
    )]
    Unreadable {
        category: &'static str,
        line: usize,
        column: usize,
    },
    /// The part couldn't be encoded.
    #[error("encode the part: {0}")]
    Encode(String),
    /// A batch was asked for with no entries.
    #[error("gather a batch: it has no entries")]
    NothingToGather,
    /// A crash the tests asked for.
    #[cfg(test)]
    #[error("crash at {0:?}")]
    Crash(Step),
}

impl SpoolError {
    fn io(op: &'static str) -> impl FnOnce(io::Error) -> Self {
        move |source| Self::Io { op, source }
    }

    /// Whether this is a crash the tests asked for, which nothing may clean up after.
    #[cfg_attr(not(test), expect(clippy::unused_self, reason = "only tests crash"))]
    fn is_crash(&self) -> bool {
        #[cfg(test)]
        if matches!(self, Self::Crash(_)) {
            return true;
        }
        false
    }

    /// An error reading JSON, without the JSON (which could quote a row).
    fn unreadable(e: &serde_json::Error) -> Self {
        Self::Unreadable {
            category: match e.classify() {
                serde_json::error::Category::Io => "an I/O error",
                serde_json::error::Category::Syntax => "a syntax error",
                serde_json::error::Category::Data => "an unexpected value",
                serde_json::error::Category::Eof => "an early end",
            },
            line: e.line(),
            column: e.column(),
        }
    }
}

/// A point in the spool's transitions, where tests stop the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// An upload is staged in `tmp/`.
    Staged,
    /// An upload is filed in the pool, before the answer.
    Filed,
    /// A batch's `batch.json` is written, before any entry moved.
    Manifest,
    /// One entry moved into a gathering batch.
    Gathering,
    /// Every entry moved, before sealing.
    Gathered,
    /// A batch is sealed.
    Sealed,
    /// A batch's part is written, before it is marked done.
    Written,
    /// A batch is done, before its deletion.
    Done,
}

/// An accepted upload's random name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UploadId([u8; 16]);

impl UploadId {
    fn random() -> Result<Self, SpoolError> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(SpoolError::Random)?;
        Ok(Self(bytes))
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        let bytes = name.as_bytes();
        if bytes.len() != 32 {
            return None;
        }
        let mut id = [0; 16];
        let (pairs, _) = bytes.as_chunks::<2>();
        for (byte, pair) in id.iter_mut().zip(pairs) {
            *byte = (hex_digit(pair[0])? << 4) | hex_digit(pair[1])?;
        }
        Some(Self(id))
    }
}

impl core::fmt::Display for UploadId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

/// A lowercase hex digit's value.
fn hex_digit(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

/// A random part name.
fn random_part() -> Result<PartName, SpoolError> {
    let id = UploadId::random()?;
    // 32 lowercase hex digits are a part name.
    Ok(PartName::try_new(id.to_string()).expect("32 hex digits are a part name"))
}

/// An entry's file in an upload's directory.
const fn entry_file(table: Table) -> &'static str {
    match table {
        Table::Speed => "speed.json",
        Table::Control => "control.json",
    }
}

fn table_of_entry_file(name: &str) -> Option<Table> {
    [Table::Speed, Table::Control]
        .into_iter()
        .find(|t| entry_file(*t) == name)
}

fn table_named(name: &str) -> Option<Table> {
    [Table::Speed, Table::Control]
        .into_iter()
        .find(|t| t.name() == name)
}

/// What a pool is of: the week its uploads were filed in, their routing release, and a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PoolKey {
    pub week: IsoWeek,
    pub routing_release: RoutingRelease,
    pub table: Table,
}

impl core::fmt::Display for PoolKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "{} of {}, release {}",
            self.table, self.week, self.routing_release
        )
    }
}

/// `batch.json`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    week: IsoWeek,
    routing_release: RoutingRelease,
    table: String,
}

/// A pool's entries: their sizes in bytes, by upload.
type Entries = BTreeMap<UploadId, u64>;

/// The entries of a pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pool {
    pub key: PoolKey,
    /// The entries and their sizes in bytes, in the order of their random names.
    pub entries: Vec<(UploadId, u64)>,
}

/// Which batch a sealed batch is: enough to find it on disk again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchId {
    key: PoolKey,
    part: PartName,
}

impl BatchId {
    /// The key its part is written at.
    pub fn object_key(&self) -> ObjectKey {
        ObjectKey::new(self.key.table, self.key.week, self.part.clone())
    }

    /// The pool it was gathered from.
    pub const fn pool(&self) -> PoolKey {
        self.key
    }
}

/// A batch whose entries are fixed, and whose part is to be written.
///
/// Only [`Spool::seal`], [`Spool::open`], and [`Spool::find_sealed`] make one, and
/// [`Spool::finish`] and [`Spool::fail`] consume it, so a batch can't be finished twice.
#[derive(Debug, PartialEq, Eq)]
pub struct SealedBatch {
    id: BatchId,
    uploads: usize,
    /// Whether its seal is known to be on disk; until it is, its part isn't written.
    durable: bool,
}

impl SealedBatch {
    /// Which batch it is.
    pub const fn id(&self) -> &BatchId {
        &self.id
    }

    /// The key its part is written at.
    pub fn key(&self) -> ObjectKey {
        self.id.object_key()
    }

    /// How many uploads' entries it holds.
    pub const fn uploads(&self) -> usize {
        self.uploads
    }

    /// The pool it was gathered from.
    pub const fn pool(&self) -> PoolKey {
        self.id.key
    }

    /// Whether its seal is known to be on disk.
    pub const fn is_durable(&self) -> bool {
        self.durable
    }
}

/// A batch's part, encoded.
#[derive(Debug)]
pub struct EncodedPart {
    /// The Parquet file, or nothing if no row passes this build's checks.
    pub body: Option<Vec<u8>>,
    /// Rows left out because they fail this build's checks (whose bounds may have changed since
    /// they were accepted).
    pub dropped_rows: usize,
}

/// A failure to finish a batch.
#[derive(Debug, Error)]
pub enum FinishError {
    /// The batch is still sealed, and its part will be written again.
    #[error("{1}")]
    StillSealed(SealedBatch, #[source] SpoolError),
    /// The batch is done, but not all deleted; the next start deletes the rest.
    #[error("{0}")]
    Cleanup(#[source] SpoolError),
}

/// What [`Spool::open`] found.
#[derive(Debug)]
pub struct Opened {
    pub spool: Spool,
    /// The sealed batches, whose parts are to be written.
    pub sealed: Vec<SealedBatch>,
    /// How many batches are in `failed/`.
    pub failed: usize,
    /// The spool's trees of other schema versions, which this build leaves alone.
    pub other_versions: Vec<String>,
}

/// The spool. See the [module documentation](self).
#[derive(Debug)]
pub struct Spool {
    /// `<spool>/v{SCHEMA_VERSION}`.
    base: PathBuf,
    /// The pooled entries: rebuilt from disk at open, then kept in step.
    pool: Mutex<BTreeMap<PoolKey, Entries>>,
    /// Whether the last health check failed.
    failing: Mutex<bool>,
    #[cfg(test)]
    crash: Mutex<Option<Step>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Creates a directory the service alone may use; it may already exist.
fn ensure_dir(path: &Path) -> Result<bool, SpoolError> {
    match DirBuilder::new().mode(DIR_MODE).create(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(SpoolError::io("create a spool directory")(e)),
    }
}

/// Makes a directory's entries durable.
fn sync_dir(path: &Path) -> Result<(), SpoolError> {
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(SpoolError::io("sync a spool directory"))
}

/// Writes a new file and makes its contents durable.
fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), SpoolError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(path)
        .map_err(SpoolError::io("create a spool file"))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(SpoolError::io("write a spool file"))
}

/// The names in a directory, as UTF-8 (anything else isn't the spool's).
fn names(dir: &Path) -> Result<Vec<String>, SpoolError> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(SpoolError::io("list a spool directory"))? {
        let entry = entry.map_err(SpoolError::io("list a spool directory"))?;
        let name = entry.file_name().into_string().map_err(|name| {
            SpoolError::Corrupt(format!(
                "a spool directory holds a name that isn't UTF-8: {}",
                name.display()
            ))
        })?;
        names.push(name);
    }
    names.sort_unstable();
    Ok(names)
}

/// Removes a directory if it is empty; a directory that isn't, or isn't there, stays as it is.
fn remove_if_empty(dir: &Path) {
    if let Err(e) = fs::remove_dir(dir)
        && !matches!(
            e.kind(),
            io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
        )
    {
        warn!("remove an empty spool directory: {e}");
    }
}

/// Rows as an entry's JSON.
fn rows_json<R: Serialize>(rows: &[R]) -> Result<Vec<u8>, SpoolError> {
    serde_json::to_vec(rows).map_err(|e| SpoolError::Encode(format!("rows as JSON: {e}")))
}

/// A batch's pool, from its manifest.
fn read_manifest(dir: &Path) -> Result<Option<PoolKey>, SpoolError> {
    let bytes = match fs::read(dir.join(MANIFEST)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(SpoolError::io("read a batch's manifest")(e)),
    };
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|e| SpoolError::unreadable(&e))?;
    let table = table_named(&manifest.table).ok_or_else(|| {
        SpoolError::Corrupt(format!("a batch names the table {:?}", manifest.table))
    })?;
    Ok(Some(PoolKey {
        week: manifest.week,
        routing_release: manifest.routing_release,
        table,
    }))
}

/// The uploads whose entries are in a batch directory, from their file names.
fn batch_entries(dir: &Path) -> Result<Vec<UploadId>, SpoolError> {
    let mut ids = Vec::new();
    for name in names(dir)? {
        if name == MANIFEST || name == MANIFEST_TMP {
            continue;
        }
        let id = name
            .strip_suffix(".json")
            .and_then(UploadId::parse)
            .ok_or_else(|| SpoolError::Corrupt(format!("a batch holds {name:?}")))?;
        ids.push(id);
    }
    Ok(ids)
}

impl Spool {
    /// Opens the spool at `root`, creating it if need be, and recovers from wherever the last
    /// process stopped (see the [module documentation](self)).
    ///
    /// # Errors
    ///
    /// If the filesystem fails, or the spool holds something its states can't explain; then
    /// nothing is changed that would lose or duplicate rows, and an operator should look.
    pub fn open(root: &Path) -> Result<Opened, SpoolError> {
        fs::create_dir_all(root).map_err(SpoolError::io("create the spool"))?;
        let version = format!("v{SCHEMA_VERSION}");
        let other_versions = names(root)?
            .into_iter()
            .filter(|name| {
                *name != version
                    && name
                        .strip_prefix('v')
                        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
            .collect();
        let base = root.join(version);
        ensure_dir(&base)?;
        for dir in [TMP, POOL, GATHERING, SEALED, DONE, FAILED] {
            ensure_dir(&base.join(dir))?;
        }
        sync_dir(&base)?;
        sync_dir(root)?;
        let spool = Self {
            base,
            pool: Mutex::default(),
            failing: Mutex::new(false),
            #[cfg(test)]
            crash: Mutex::default(),
        };
        // Uploads in tmp/ were never answered, so the phones still have them; batches in done/
        // have their parts written.
        for dir in [TMP, DONE] {
            for name in names(&spool.dir(dir))? {
                let path = spool.dir(dir).join(name);
                let removed = if path.is_dir() {
                    fs::remove_dir_all(&path)
                } else {
                    fs::remove_file(&path)
                };
                removed.map_err(SpoolError::io("clear the spool's tmp and done"))?;
            }
            sync_dir(&spool.dir(dir))?;
        }
        for name in names(&spool.dir(GATHERING))? {
            spool.return_to_pool(&spool.dir(GATHERING).join(name))?;
        }
        let mut sealed = Vec::new();
        for name in names(&spool.dir(SEALED))? {
            sealed.push(spool.read_sealed(&name)?);
        }
        let failed = names(&spool.dir(FAILED))?.len();
        let pool = spool.scan_pool()?;
        *lock(&spool.pool) = pool;
        Ok(Opened {
            spool,
            sealed,
            failed,
            other_versions,
        })
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.base.join(name)
    }

    fn week_dir(&self, week: IsoWeek) -> PathBuf {
        self.dir(POOL).join(week.to_string())
    }

    fn release_dir(&self, week: IsoWeek, release: RoutingRelease) -> PathBuf {
        self.week_dir(week).join(release.to_string())
    }

    fn upload_dir(&self, key: PoolKey, id: UploadId) -> PathBuf {
        self.release_dir(key.week, key.routing_release)
            .join(id.to_string())
    }

    #[cfg(test)]
    pub(crate) fn crash_at(&self, step: Option<Step>) {
        *lock(&self.crash) = step;
    }

    /// Stops here, if the tests asked to.
    #[cfg_attr(
        not(test),
        expect(
            clippy::unused_self,
            clippy::unnecessary_wraps,
            reason = "only tests crash"
        )
    )]
    #[inline]
    fn checkpoint(&self, step: Step) -> Result<(), SpoolError> {
        #[cfg(test)]
        if *lock(&self.crash) == Some(step) {
            return Err(SpoolError::Crash(step));
        }
        #[cfg(not(test))]
        let _ = step;
        Ok(())
    }

    /// Writes, syncs, and removes a small file in `tmp/`, as an upload would.
    fn probe(&self) -> Result<(), SpoolError> {
        let path = self
            .dir(TMP)
            .join(format!("{PROBE}{}", UploadId::random()?));
        write_synced(&path, b"ok")?;
        fs::remove_file(&path).map_err(SpoolError::io("remove the health check's file"))
    }

    /// Whether the spool can be written, logging when that changes.
    ///
    /// Called on the flusher's ticks and by health probes, never by requests, so the log's
    /// times are theirs.
    pub fn check_health(&self) -> bool {
        let result = self.probe();
        let mut failing = lock(&self.failing);
        match result {
            Ok(()) => {
                if *failing {
                    info!("the spool can be written again");
                    *failing = false;
                }
                true
            }
            Err(e) => {
                if !*failing {
                    error!("the spool can't be written ({e}); uploads are answered with 503");
                    *failing = true;
                }
                false
            }
        }
    }

    /// Accepts an upload filed in `week`: when this returns, its rows are durable.
    ///
    /// # Errors
    ///
    /// If the filesystem fails. The upload is then not in the pool, unless removing it failed
    /// too (and then it is, and will be written).
    pub fn accept(&self, week: IsoWeek, upload: &ValidUpload) -> Result<(), SpoolError> {
        let id = UploadId::random()?;
        let release = upload.routing_release();
        let staged = self.dir(TMP).join(id.to_string());
        let mut entries = Vec::with_capacity(2);
        if !upload.speed_rows().is_empty() {
            entries.push((Table::Speed, rows_json(upload.speed_rows())?));
        }
        if !upload.control_rows().is_empty() {
            entries.push((Table::Control, rows_json(upload.control_rows())?));
        }
        let staging = self.stage(&staged, &entries);
        if let Err(e) = staging {
            if !e.is_crash() {
                // Best effort; the next start empties tmp/ anyway.
                let _ = fs::remove_dir_all(&staged);
            }
            return Err(e);
        }
        self.checkpoint(Step::Staged)?;
        let release_dir = self.release_dir(week, release);
        let filed = release_dir.join(id.to_string());
        if let Err(e) = self.file(week, release, &staged, &filed) {
            let _ = fs::remove_dir_all(&staged);
            return Err(e);
        }
        let synced = sync_dir(&release_dir).and_then(|()| sync_dir(&self.dir(TMP)));
        if let Err(e) = synced {
            // Not durably filed: take it out again, so that a 503 means it isn't stored.
            if fs::remove_dir_all(&filed).is_err() {
                self.index(week, release, id, &entries);
            }
            return Err(e);
        }
        self.checkpoint(Step::Filed)?;
        self.index(week, release, id, &entries);
        Ok(())
    }

    fn index(
        &self,
        week: IsoWeek,
        routing_release: RoutingRelease,
        id: UploadId,
        entries: &[(Table, Vec<u8>)],
    ) {
        let mut pool = lock(&self.pool);
        for (table, json) in entries {
            let key = PoolKey {
                week,
                routing_release,
                table: *table,
            };
            pool.entry(key)
                .or_default()
                .insert(id, u64::try_from(json.len()).unwrap_or(u64::MAX));
        }
    }

    /// Writes an upload's entries in `tmp/<upload>/`, durably.
    fn stage(&self, staged: &Path, entries: &[(Table, Vec<u8>)]) -> Result<(), SpoolError> {
        DirBuilder::new()
            .mode(DIR_MODE)
            .create(staged)
            .map_err(SpoolError::io("create an upload's directory"))?;
        for (table, json) in entries {
            write_synced(&staged.join(entry_file(*table)), json)?;
        }
        sync_dir(staged)?;
        sync_dir(&self.dir(TMP))
    }

    /// Makes a week's and release's directories in the pool, if they aren't there.
    fn ensure_pool_dirs(&self, week: IsoWeek, release: RoutingRelease) -> Result<(), SpoolError> {
        if ensure_dir(&self.week_dir(week))? {
            sync_dir(&self.dir(POOL))?;
        }
        if ensure_dir(&self.release_dir(week, release))? {
            sync_dir(&self.week_dir(week))?;
        }
        Ok(())
    }

    /// Renames a staged upload into its pool.
    fn file(
        &self,
        week: IsoWeek,
        release: RoutingRelease,
        staged: &Path,
        filed: &Path,
    ) -> Result<(), SpoolError> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            self.ensure_pool_dirs(week, release)?;
            match fs::rename(staged, filed) {
                Ok(()) => return Ok(()),
                // The flusher removed the pool's empty directories in between: the clock had
                // moved on to the next week. Make them again.
                Err(e) if e.kind() == io::ErrorKind::NotFound && attempt < FILE_ATTEMPTS => {}
                Err(e) => return Err(SpoolError::io("file an upload in the pool")(e)),
            }
        }
    }

    /// The pooled entries.
    pub fn pools(&self) -> Vec<Pool> {
        lock(&self.pool)
            .iter()
            .filter(|(_, entries)| !entries.is_empty())
            .map(|(&key, entries)| Pool {
                key,
                entries: entries.iter().map(|(id, size)| (*id, *size)).collect(),
            })
            .collect()
    }

    /// Gathers pooled entries of one pool into a batch and seals it.
    ///
    /// # Errors
    ///
    /// If an entry isn't pooled, or the filesystem fails before sealing; the entries are then
    /// returned to the pool. A failure to `fsync` the seal isn't an error: the batch is sealed,
    /// and [`Spool::confirm_sealed`] makes it durable before its part is written.
    pub fn seal(&self, key: PoolKey, ids: &[UploadId]) -> Result<SealedBatch, SpoolError> {
        if ids.is_empty() {
            return Err(SpoolError::NothingToGather);
        }
        let part = random_part()?;
        // Claim the entries, so they are in no other batch.
        let claimed = {
            let mut pool = lock(&self.pool);
            let entries = pool.entry(key).or_default();
            let mut claimed = Entries::new();
            for id in ids {
                let Some(size) = entries.remove(id) else {
                    for (id, size) in claimed {
                        entries.insert(id, size);
                    }
                    return Err(SpoolError::Corrupt(format!(
                        "upload {id} has no entry pooled in {key}"
                    )));
                };
                claimed.insert(*id, size);
            }
            claimed
        };
        let gathering = self.dir(GATHERING).join(part.as_ref());
        let sealed = self.dir(SEALED).join(part.as_ref());
        let result = self
            .gather(key, &gathering, ids)
            .and_then(|()| fs::rename(&gathering, &sealed).map_err(SpoolError::io("seal a batch")));
        if let Err(e) = result {
            if !e.is_crash() {
                match self.return_to_pool(&gathering) {
                    Ok(()) => {
                        // Only those that are there: an entry gone from disk would fail every
                        // batch it was planned into.
                        let mut pool = lock(&self.pool);
                        pool.entry(key)
                            .or_default()
                            .extend(claimed.into_iter().filter(|(id, _)| {
                                self.upload_dir(key, *id)
                                    .join(entry_file(key.table))
                                    .exists()
                            }));
                    }
                    Err(undo) => warn!("return a batch's entries to the pool: {undo}"),
                }
            }
            return Err(e);
        }
        let mut batch = SealedBatch {
            id: BatchId { key, part },
            uploads: ids.len(),
            durable: false,
        };
        if let Err(e) = self.confirm_sealed(&mut batch) {
            warn!("sync a sealed batch: {e}; its part waits until it syncs");
        }
        self.checkpoint(Step::Sealed)?;
        for id in ids {
            remove_if_empty(&self.upload_dir(key, *id));
        }
        Ok(batch)
    }

    /// Makes a batch's seal durable, if it isn't known to be. A part is only written from a
    /// batch whose seal is durable (see the [module documentation](self)).
    ///
    /// # Errors
    ///
    /// If the `fsync` fails; the batch stays sealed, and this can be tried again.
    pub fn confirm_sealed(&self, batch: &mut SealedBatch) -> Result<(), SpoolError> {
        if !batch.durable {
            sync_dir(&self.dir(SEALED))?;
            sync_dir(&self.dir(GATHERING))?;
            batch.durable = true;
        }
        Ok(())
    }

    /// Writes a batch's manifest, then moves its entries in.
    fn gather(&self, key: PoolKey, gathering: &Path, ids: &[UploadId]) -> Result<(), SpoolError> {
        DirBuilder::new()
            .mode(DIR_MODE)
            .create(gathering)
            .map_err(SpoolError::io("create a batch"))?;
        let manifest = serde_json::to_vec(&Manifest {
            week: key.week,
            routing_release: key.routing_release,
            table: key.table.name().to_owned(),
        })
        .map_err(|e| SpoolError::Encode(format!("a batch's manifest: {e}")))?;
        write_synced(&gathering.join(MANIFEST_TMP), &manifest)?;
        fs::rename(gathering.join(MANIFEST_TMP), gathering.join(MANIFEST))
            .map_err(SpoolError::io("write a batch's manifest"))?;
        sync_dir(gathering)?;
        sync_dir(&self.dir(GATHERING))?;
        self.checkpoint(Step::Manifest)?;
        for id in ids {
            fs::rename(
                self.upload_dir(key, *id).join(entry_file(key.table)),
                gathering.join(format!("{id}.json")),
            )
            .map_err(SpoolError::io("move an entry into a batch"))?;
            self.checkpoint(Step::Gathering)?;
        }
        sync_dir(gathering)?;
        for id in ids {
            sync_dir(&self.upload_dir(key, *id))?;
        }
        self.checkpoint(Step::Gathered)
    }

    /// Returns a gathering batch's entries to the pool and deletes the batch.
    fn return_to_pool(&self, gathering: &Path) -> Result<(), SpoolError> {
        if !gathering.exists() {
            return Ok(());
        }
        let ids = batch_entries(gathering)?;
        let Some(key) = read_manifest(gathering)? else {
            // Entries move in only once the manifest is durable.
            if !ids.is_empty() {
                return Err(SpoolError::Corrupt(format!(
                    "a gathering batch holds {} entries but no manifest",
                    ids.len()
                )));
            }
            fs::remove_dir_all(gathering).map_err(SpoolError::io("delete an empty batch"))?;
            return sync_dir(&self.dir(GATHERING));
        };
        self.ensure_pool_dirs(key.week, key.routing_release)?;
        for id in &ids {
            let upload = self.upload_dir(key, *id);
            ensure_dir(&upload)?;
            let target = upload.join(entry_file(key.table));
            if target.exists() {
                return Err(SpoolError::Corrupt(format!(
                    "upload {id}'s entry of {key} is both pooled and in a batch"
                )));
            }
            fs::rename(gathering.join(format!("{id}.json")), &target)
                .map_err(SpoolError::io("return an entry to the pool"))?;
        }
        for id in &ids {
            sync_dir(&self.upload_dir(key, *id))?;
        }
        sync_dir(&self.release_dir(key.week, key.routing_release))?;
        sync_dir(gathering)?;
        fs::remove_dir_all(gathering).map_err(SpoolError::io("delete a returned batch"))?;
        sync_dir(&self.dir(GATHERING))
    }

    fn read_sealed(&self, name: &str) -> Result<SealedBatch, SpoolError> {
        let dir = self.dir(SEALED).join(name);
        let part = PartName::try_new(name.to_owned())
            .map_err(|_| SpoolError::Corrupt(format!("a sealed batch is named {name:?}")))?;
        let key = read_manifest(&dir)?
            .ok_or_else(|| SpoolError::Corrupt(format!("sealed batch {name} has no manifest")))?;
        let uploads = batch_entries(&dir)?.len();
        if uploads == 0 {
            return Err(SpoolError::Corrupt(format!(
                "sealed batch {name} has no entries"
            )));
        }
        Ok(SealedBatch {
            id: BatchId { key, part },
            uploads,
            // Found on disk after a restart, or after its seal was synced.
            durable: true,
        })
    }

    /// The batch, if it is still sealed: for a batch whose handle was lost (a task that failed
    /// while holding it).
    ///
    /// # Errors
    ///
    /// If the filesystem fails, or the batch isn't as it should be.
    pub fn find_sealed(&self, id: &BatchId) -> Result<Option<SealedBatch>, SpoolError> {
        if !self.dir(SEALED).join(id.part.as_ref()).is_dir() {
            return Ok(None);
        }
        let mut batch = self.read_sealed(id.part.as_ref())?;
        if batch.id != *id {
            return Err(SpoolError::Corrupt(format!(
                "sealed batch {} isn't of {}",
                id.part, id.key
            )));
        }
        // Not known to be synced: it may have been lost before its seal was.
        batch.durable = false;
        Ok(Some(batch))
    }

    /// Reads the pool from disk, removing empty directories.
    fn scan_pool(&self) -> Result<BTreeMap<PoolKey, Entries>, SpoolError> {
        let mut pool: BTreeMap<PoolKey, Entries> = BTreeMap::new();
        for week_name in names(&self.dir(POOL))? {
            let week: IsoWeek = week_name
                .parse()
                .map_err(|_| SpoolError::Corrupt(format!("the pool holds {week_name:?}")))?;
            for release_name in names(&self.week_dir(week))? {
                let routing_release: RoutingRelease = release_name.parse().map_err(|_| {
                    SpoolError::Corrupt(format!("week {week} of the pool holds {release_name:?}"))
                })?;
                let release_dir = self.release_dir(week, routing_release);
                for upload_name in names(&release_dir)? {
                    let id = UploadId::parse(&upload_name).ok_or_else(|| {
                        SpoolError::Corrupt(format!(
                            "release {routing_release} of week {week} holds {upload_name:?}"
                        ))
                    })?;
                    let upload = release_dir.join(&upload_name);
                    let files = names(&upload)?;
                    if files.is_empty() {
                        remove_if_empty(&upload);
                        continue;
                    }
                    for file in files {
                        let table = table_of_entry_file(&file).ok_or_else(|| {
                            SpoolError::Corrupt(format!("upload {id} holds {file:?}"))
                        })?;
                        let size = fs::metadata(upload.join(&file))
                            .map_err(SpoolError::io("read an entry's size"))?
                            .len();
                        let key = PoolKey {
                            week,
                            routing_release,
                            table,
                        };
                        pool.entry(key).or_default().insert(id, size);
                    }
                }
                remove_if_empty(&release_dir);
            }
            remove_if_empty(&self.week_dir(week));
        }
        Ok(pool)
    }

    /// Removes a week's directories from the pool if nothing of the week is pooled.
    pub fn prune_week(&self, week: IsoWeek) {
        let pool = lock(&self.pool);
        let empty = pool
            .iter()
            .filter(|(key, _)| key.week == week)
            .all(|(_, entries)| entries.is_empty());
        if !empty {
            return;
        }
        let week_dir = self.week_dir(week);
        if let Ok(releases) = names(&week_dir) {
            for release in releases {
                remove_if_empty(&week_dir.join(release));
            }
        }
        remove_if_empty(&week_dir);
    }

    /// Encodes a sealed batch's rows as its part: all its entries' rows, sorted, each with the
    /// batch's routing release.
    ///
    /// # Errors
    ///
    /// If an entry can't be read (and then the batch should [fail](Self::fail)), or the
    /// filesystem fails.
    pub fn encode(&self, batch: &SealedBatch) -> Result<EncodedPart, SpoolError> {
        let dir = self.dir(SEALED).join(batch.id.part.as_ref());
        let ids = batch_entries(&dir)?;
        let key = batch.id.key;
        match key.table {
            Table::Speed => encode::<SpeedRow>(key, &dir, &ids),
            Table::Control => encode::<ControlRow>(key, &dir, &ids),
        }
    }

    /// Marks a batch's part written, and deletes the batch.
    ///
    /// # Errors
    ///
    /// If the batch couldn't be marked done (it is still sealed, and its part will be written
    /// again), or couldn't be deleted (the next start deletes it).
    pub fn finish(&self, batch: SealedBatch) -> Result<(), FinishError> {
        let sealed = self.dir(SEALED).join(batch.id.part.as_ref());
        let done = self.dir(DONE).join(batch.id.part.as_ref());
        if let Err(e) = self.checkpoint(Step::Written) {
            return Err(FinishError::StillSealed(batch, e));
        }
        if let Err(e) = fs::rename(&sealed, &done) {
            return Err(FinishError::StillSealed(
                batch,
                SpoolError::io("mark a batch done")(e),
            ));
        }
        // Nothing is deleted until `done` is durable (see the module documentation).
        sync_dir(&self.dir(DONE))
            .and_then(|()| sync_dir(&self.dir(SEALED)))
            .map_err(FinishError::Cleanup)?;
        self.checkpoint(Step::Done).map_err(FinishError::Cleanup)?;
        fs::remove_dir_all(&done)
            .map_err(SpoolError::io("delete a done batch"))
            .and_then(|()| sync_dir(&self.dir(DONE)))
            .map_err(FinishError::Cleanup)
    }

    /// Moves a batch whose rows can't be read to `failed/`, for an operator.
    ///
    /// # Errors
    ///
    /// If the filesystem fails; the batch is then still sealed.
    pub fn fail(&self, batch: SealedBatch) -> Result<(), (SealedBatch, SpoolError)> {
        let sealed = self.dir(SEALED).join(batch.id.part.as_ref());
        let failed = self.dir(FAILED).join(batch.id.part.as_ref());
        if let Err(e) = fs::rename(&sealed, &failed) {
            return Err((batch, SpoolError::io("move a batch to failed")(e)));
        }
        // If this fails, a restart may find the batch sealed again and try it again.
        if let Err(e) = sync_dir(&self.dir(FAILED)).and_then(|()| sync_dir(&self.dir(SEALED))) {
            warn!("sync a failed batch: {e}");
        }
        Ok(())
    }
}

fn encode<R: StoredTable + DeserializeOwned>(
    key: PoolKey,
    dir: &Path,
    ids: &[UploadId],
) -> Result<EncodedPart, SpoolError> {
    let mut rows: Vec<Released<R>> = Vec::new();
    for id in ids {
        let bytes = fs::read(dir.join(format!("{id}.json")))
            .map_err(SpoolError::io("read a spooled entry"))?;
        let entry: Vec<R> =
            serde_json::from_slice(&bytes).map_err(|e| SpoolError::unreadable(&e))?;
        rows.extend(entry.into_iter().map(|row| Released {
            routing_release: key.routing_release,
            row,
        }));
    }
    let before = rows.len();
    rows.retain(|released| released.row.check_row().is_ok());
    let dropped_rows = before - rows.len();
    if rows.is_empty() {
        return Ok(EncodedPart {
            body: None,
            dropped_rows,
        });
    }
    let body = write_parquet(key.week, &rows, Vec::new()).map_err(|e| {
        SpoolError::Encode(match e {
            // Not reached (the rows were just checked), and its message would quote a row.
            StorageError::Row { table, .. } => format!("a {table} row fails its check"),
            e => e.to_string(),
        })
    })?;
    Ok(EncodedPart {
        body: Some(body),
        dropped_rows,
    })
}

#[cfg(test)]
#[path = "spool_tests.rs"]
mod tests;
