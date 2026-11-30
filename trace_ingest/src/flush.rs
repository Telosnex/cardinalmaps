//! The flusher: when pooled uploads become a part, and writing parts until they are stored.
//!
//! # When a pool is written
//!
//! A pool is the spooled entries of one week, routing release, and table. Parts are written
//! only at fixed wall-clock times, never because of a count, a size, or a timer that some
//! upload started: an object's time of writing (which object storage keeps) must not date
//! the upload that completed a pool, nor the one that started it.
//!
//! - **Once a day, at a fixed time** (`flush_at`, 00:00 UTC by default), each pool of the
//!   current week that holds at least the minimum number of uploads is written. A pool below
//!   the minimum waits for the next day, or the end of its week.
//! - **When a week ends** (Monday 00:00 UTC), its pools are written whole, even below the
//!   minimum. Their leftovers would otherwise wait forever, and while there are few users,
//!   dropping them would drop nearly everything.
//!
//! The flusher looks every few seconds, so a scheduled write happens within one tick of its
//! time. A start isn't a scheduled time: after a restart, the current week's pools wait for
//! the next one. Shutdown seals nothing; it only tries the batches already sealed once more.
//!
//! A pool is split into batches of at least the minimum uploads, each up to about the
//! largest part's size; a last batch below the minimum joins the one before it, so a part
//! holds fewer than the minimum uploads only when a closed week's whole pool does.
//!
//! # Writing
//!
//! Each sealed batch is made durable if it isn't known to be, encoded (its rows sorted, by
//! `write_parquet`), and written at its key. A failed write keeps the batch sealed and tries
//! again later, backing off from 5 s to an hour; so does a batch whose seal hasn't synced, or
//! whose task failed while holding it (it is found on disk again). A batch whose entries can't
//! be read is moved to the spool's `failed/` and logged.
//!
//! Every tick also checks that the spool can be written ([`Spool::check_health`]), which is
//! what logs a failing spool, and its recovery.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::task::spawn_blocking;
use tracing::{debug, error, info, warn};
use valinor_trace_report::IsoWeek;

use crate::clock::{DAY, WeekClock, week_of_unix_seconds};
use crate::spool::{BatchId, FinishError, Pool, PoolKey, SealedBatch, Spool, SpoolError, UploadId};
use crate::store::ObjectStore;

/// The first wait after a failed write; each further failure doubles it.
const FIRST_BACKOFF: Duration = Duration::from_secs(5);
/// The longest wait between writes of a part.
const MAX_BACKOFF: Duration = Duration::from_hours(1);

/// When pools become parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// The fewest uploads a part holds, except for a closed week's leftovers.
    /// At least 2: a part must never hold one upload alone.
    pub min_uploads: usize,
    /// The time of day, in seconds after 00:00 UTC (less than a day), that the current week's
    /// pools are written at.
    pub flush_at: u64,
    /// About the most spooled bytes in one part (a part holds at least the minimum uploads,
    /// whatever their size).
    pub max_part_bytes: u64,
}

/// The provisional minimum of uploads in a part.
pub const MIN_UPLOADS_PER_PART: usize = 20;

impl Default for Policy {
    fn default() -> Self {
        Self {
            min_uploads: MIN_UPLOADS_PER_PART,
            flush_at: 0,
            max_part_bytes: 128 << 20,
        }
    }
}

/// A batch to gather: entries of one pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub key: PoolKey,
    pub ids: Vec<UploadId>,
}

/// Splits a pool's entries into batches: each takes entries until it has at least `min` of
/// them and `max_bytes` in all; a last batch with fewer than `min` joins the one before.
fn split(entries: &[(UploadId, u64)], min: usize, max_bytes: u64) -> Vec<Vec<UploadId>> {
    let mut batches: Vec<Vec<UploadId>> = Vec::new();
    let mut batch = Vec::new();
    let mut bytes = 0u64;
    for &(id, size) in entries {
        batch.push(id);
        bytes = bytes.saturating_add(size);
        if batch.len() >= min && bytes >= max_bytes {
            batches.push(core::mem::take(&mut batch));
            bytes = 0;
        }
    }
    if !batch.is_empty() {
        match batches.last_mut() {
            Some(last) if batch.len() < min => last.extend(batch),
            _ => batches.push(batch),
        }
    }
    batches
}

/// The batches to gather now: closed weeks' pools whole, and, at a scheduled time, the
/// current week's pools that meet the minimum.
pub fn plan(pools: &[Pool], week: IsoWeek, policy: &Policy, scheduled: bool) -> Vec<Plan> {
    let mut plans = Vec::new();
    for pool in pools {
        let closed = pool.key.week < week;
        let write = (closed && !pool.entries.is_empty())
            || (scheduled && pool.entries.len() >= policy.min_uploads);
        if write {
            plans.extend(
                split(&pool.entries, policy.min_uploads, policy.max_part_bytes)
                    .into_iter()
                    .map(|ids| Plan { key: pool.key, ids }),
            );
        }
    }
    plans
}

/// Which day's scheduled write the time is after: the count of `flush_at`s since 1970.
fn schedule_slot(unix_seconds: u64, flush_at: u64) -> u64 {
    unix_seconds.saturating_add(DAY - flush_at % DAY) / DAY
}

/// A sealed batch and when to try writing it next.
#[derive(Debug)]
struct Pending {
    batch: SealedBatch,
    failures: u32,
    next_try: Instant,
}

/// The wait after `failures` failed writes in a row.
fn backoff(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    FIRST_BACKOFF
        .saturating_mul(1 << doublings)
        .min(MAX_BACKOFF)
}

/// What a tick did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Batches sealed.
    pub sealed: usize,
    /// Parts written.
    pub written: usize,
    /// Writes that failed and will be tried again.
    pub retrying: usize,
    /// Batches moved to `failed/`.
    pub failed: usize,
}

/// What happened to one sealed batch.
enum Outcome {
    Written,
    Retry(SealedBatch),
    Failed,
}

/// Plans, seals, and writes parts. See the [module documentation](self).
pub struct Flusher<S, C> {
    spool: Arc<Spool>,
    store: S,
    clock: Arc<C>,
    policy: Policy,
    /// The last scheduled write seen; `None` until the first tick, which only notes it.
    last_slot: Option<u64>,
    pending: Vec<Pending>,
    /// Whether the clock, or sealing, failed on the last tick: each is logged when it starts
    /// failing and when it works again, not on every tick.
    clock_failing: bool,
    seal_failing: bool,
}

impl<S: ObjectStore, C: WeekClock> Flusher<S, C> {
    /// A flusher, with the batches the spool found sealed when it opened to write first.
    pub fn new(
        spool: Arc<Spool>,
        store: S,
        clock: Arc<C>,
        policy: Policy,
        sealed: Vec<SealedBatch>,
        now: Instant,
    ) -> Self {
        Self {
            spool,
            store,
            clock,
            policy,
            last_slot: None,
            pending: sealed
                .into_iter()
                .map(|batch| Pending {
                    batch,
                    failures: 0,
                    next_try: now,
                })
                .collect(),
            clock_failing: false,
            seal_failing: false,
        }
    }

    /// The batches sealed and not yet written.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Checks the spool, seals what is due, and writes what is sealed.
    pub async fn tick(&mut self, now: Instant) -> Report {
        let spool = self.spool.clone();
        let _ = spawn_blocking(move || spool.check_health()).await;
        let mut report = Report::default();
        match self
            .clock
            .unix_seconds()
            // One reading, so the week and the schedule agree at midnight on a Monday.
            .and_then(|seconds| week_of_unix_seconds(seconds).map(|week| (week, seconds)))
        {
            Ok((week, seconds)) => {
                if self.clock_failing {
                    info!("the clock reads a week again");
                    self.clock_failing = false;
                }
                let slot = schedule_slot(seconds, self.policy.flush_at);
                let scheduled = self.last_slot.is_some_and(|last| slot > last);
                self.last_slot = Some(self.last_slot.map_or(slot, |last| last.max(slot)));
                report.sealed = self.seal(week, scheduled, now).await;
            }
            Err(e) => {
                if !self.clock_failing {
                    error!("{e}; nothing is sealed until it does");
                    self.clock_failing = true;
                }
            }
        }
        self.write(now, &mut report).await;
        report
    }

    /// At shutdown: tries each sealed batch once more, and seals nothing (that would write
    /// parts at the time of a shutdown). Whatever isn't written stays in the spool.
    pub async fn shutdown(&mut self, now: Instant) -> Report {
        let mut report = Report::default();
        for pending in &mut self.pending {
            pending.next_try = now;
        }
        self.write(now, &mut report).await;
        report
    }

    /// Seals the batches the plan names; returns how many.
    async fn seal(&mut self, week: IsoWeek, scheduled: bool, now: Instant) -> usize {
        let plans = plan(&self.spool.pools(), week, &self.policy, scheduled);
        let mut sealed = 0;
        for plan in plans {
            let spool = self.spool.clone();
            let key = plan.key;
            let result = spawn_blocking(move || {
                let batch = spool.seal(plan.key, &plan.ids);
                if plan.key.week < week {
                    spool.prune_week(plan.key.week);
                }
                batch
            })
            .await;
            match result {
                Ok(Ok(batch)) => {
                    if self.seal_failing {
                        info!("sealing batches works again");
                        self.seal_failing = false;
                    }
                    debug!("sealed a batch of {key}");
                    self.pending.push(Pending {
                        batch,
                        failures: 0,
                        next_try: now,
                    });
                    sealed += 1;
                }
                Ok(Err(e)) => {
                    self.sealing_failed(key, &e);
                    break;
                }
                Err(e) => {
                    self.sealing_failed(key, &e);
                    break;
                }
            }
        }
        sealed
    }

    fn sealing_failed(&mut self, key: PoolKey, e: &dyn core::fmt::Display) {
        if !self.seal_failing {
            error!("seal a batch of {key}: {e}; trying again on each tick");
            self.seal_failing = true;
        }
    }

    /// Writes the sealed batches whose turn it is.
    async fn write(&mut self, now: Instant, report: &mut Report) {
        for mut pending in core::mem::take(&mut self.pending) {
            if pending.next_try > now {
                self.pending.push(pending);
                continue;
            }
            match self.write_one(pending.batch).await {
                Outcome::Written => report.written += 1,
                Outcome::Failed => report.failed += 1,
                Outcome::Retry(batch) => {
                    pending.failures = pending.failures.saturating_add(1);
                    let wait = backoff(pending.failures);
                    warn!(
                        "will try part {} again in {} s (failure {})",
                        batch.key(),
                        wait.as_secs(),
                        pending.failures
                    );
                    pending.batch = batch;
                    pending.next_try = now + wait;
                    self.pending.push(pending);
                    report.retrying += 1;
                }
            }
        }
    }

    /// The batch again, from disk, after a task that held it failed. If it is no longer
    /// sealed, the task got as far as `gone`.
    async fn recover(&self, id: BatchId, what: &str, e: String, gone: Outcome) -> Outcome {
        let key = id.object_key();
        let spool = self.spool.clone();
        match spawn_blocking(move || spool.find_sealed(&id)).await {
            Ok(Ok(Some(batch))) => {
                error!("{what} part {key}: {e}; trying it again");
                Outcome::Retry(batch)
            }
            Ok(Ok(None)) => {
                warn!("{what} part {key}: {e}; it is no longer sealed");
                gone
            }
            Ok(Err(found)) => {
                error!("{what} part {key}: {e}, nor find it ({found}); the next start does");
                Outcome::Failed
            }
            Err(found) => {
                error!("{what} part {key}: {e}, nor find it ({found}); the next start does");
                Outcome::Failed
            }
        }
    }

    async fn write_one(&self, batch: SealedBatch) -> Outcome {
        let key = batch.key();
        let id = batch.id().clone();
        let spool = self.spool.clone();
        let encoded = spawn_blocking(move || {
            let mut batch = batch;
            let encoded = spool
                .confirm_sealed(&mut batch)
                .and_then(|()| spool.encode(&batch));
            (batch, encoded)
        })
        .await;
        let (batch, encoded) = match encoded {
            Ok(result) => result,
            Err(e) => {
                return self
                    .recover(id, "encode", e.to_string(), Outcome::Written)
                    .await;
            }
        };
        let part = match encoded {
            Ok(part) => part,
            Err(e @ SpoolError::Unreadable { .. }) => {
                return self.fail(batch, &e).await;
            }
            Err(e) => {
                error!("encode part {key}: {e}");
                return Outcome::Retry(batch);
            }
        };
        if part.dropped_rows > 0 {
            warn!(
                "part {key} leaves out {} rows that fail this build's checks",
                part.dropped_rows
            );
        }
        if let Some(body) = part.body
            && let Err(e) = self.store.put(&key, body).await
        {
            error!("write part {key}: {e}");
            return Outcome::Retry(batch);
        }
        let spool = self.spool.clone();
        match spawn_blocking(move || spool.finish(batch)).await {
            Ok(Ok(())) => Outcome::Written,
            // Written again later: the same rows at the same key.
            Ok(Err(FinishError::StillSealed(batch, e))) => {
                error!("finish part {key}: {e}");
                Outcome::Retry(batch)
            }
            Ok(Err(FinishError::Cleanup(e))) => {
                warn!("delete the spooled rows of part {key}: {e}; the next start does");
                Outcome::Written
            }
            Err(e) => {
                self.recover(id, "finish", e.to_string(), Outcome::Written)
                    .await
            }
        }
    }

    async fn fail(&self, batch: SealedBatch, e: &SpoolError) -> Outcome {
        let key = batch.key();
        let id = batch.id().clone();
        let spool = self.spool.clone();
        match spawn_blocking(move || spool.fail(batch)).await {
            Ok(Ok(())) => {
                error!(
                    "part {key} can't be encoded ({e}); its batch is moved to the spool's failed/"
                );
                Outcome::Failed
            }
            Ok(Err((batch, undo))) => {
                error!("part {key} can't be encoded ({e}), nor moved to failed/ ({undo})");
                Outcome::Retry(batch)
            }
            Err(join) => {
                self.recover(id, "set aside", join.to_string(), Outcome::Failed)
                    .await
            }
        }
    }

    /// Ticks every `interval` until `stop` completes, then shuts down (see [`Self::shutdown`]).
    pub async fn run(mut self, interval: Duration, stop: impl Future<Output = ()>) -> Report {
        let mut stop = core::pin::pin!(stop);
        loop {
            self.tick(Instant::now()).await;
            tokio::select! {
                () = &mut stop => break,
                () = tokio::time::sleep(interval) => {}
            }
        }
        self.shutdown(Instant::now()).await
    }
}

#[cfg(test)]
#[path = "flush_tests.rs"]
mod tests;
