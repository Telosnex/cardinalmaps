//! Tests of the flusher: plans, the daily schedule, parts at their keys with the minimum,
//! pools per release, week close, retries, crashes between writing and trimming, and shutdown.

use std::collections::BTreeMap;
use std::path::Path;

use bytes::Bytes;
use proptest::prelude::*;
use tempfile::TempDir;
use valinor_trace_report::storage::{ObjectKey, Stored, read_parquet};
use valinor_trace_report::{ControlRow, RoutingRelease, SpeedRow, Table, ValidUpload};

use super::*;
use crate::clock::ManualClock;
use crate::spool::{Opened, Step};
use crate::store::MemoryStore;
use crate::testing::{upload, upload_json};

fn week(text: &str) -> IsoWeek {
    text.parse().expect("week")
}

fn release(text: &str) -> RoutingRelease {
    text.parse().expect("release")
}

fn id(n: u8) -> UploadId {
    // Through the spool's own parsing, as ids are only made there.
    let text = format!("{n:02x}").repeat(16);
    UploadId::parse(&text).expect("an id")
}

fn key(week_text: &str, table: Table) -> PoolKey {
    PoolKey {
        week: week(week_text),
        routing_release: release("2026-11-11"),
        table,
    }
}

fn pool(week_text: &str, table: Table, sizes: &[u64]) -> Pool {
    Pool {
        key: key(week_text, table),
        entries: sizes
            .iter()
            .enumerate()
            .map(|(i, size)| (id(u8::try_from(i).expect("few")), *size))
            .collect(),
    }
}

fn policy(min_uploads: usize) -> Policy {
    Policy {
        min_uploads,
        flush_at: 0,
        max_part_bytes: 1 << 30,
    }
}

#[test]
fn splits_into_batches_of_at_least_the_minimum() {
    let entries: Vec<_> = (0..7).map(|i| (id(i), 10)).collect();
    let ids = |range: core::ops::Range<u8>| range.map(id).collect::<Vec<_>>();
    // Under the size: one batch.
    assert_eq!(split(&entries, 2, 1000), [ids(0..7)]);
    // At 20 bytes and 2 entries each; the last one alone joins the one before.
    assert_eq!(split(&entries, 2, 20), [ids(0..2), ids(2..4), ids(4..7)]);
    // The minimum wins over the size.
    assert_eq!(split(&entries, 3, 1), [ids(0..3), ids(3..7)]);
    // Fewer than the minimum: one batch of them (only a closed week writes it).
    assert_eq!(split(&entries[..2], 3, 1), [ids(0..2)]);
    assert!(split(&[], 3, 1).is_empty());
}

#[test]
fn plans_the_current_week_only_at_a_scheduled_time() {
    let w48 = week("2026-W48");
    let three = pool("2026-W48", Table::Speed, &[10, 10, 10]);
    let two = pool("2026-W48", Table::Control, &[10, 10]);
    let pools = [three, two.clone()];
    let p = policy(3);
    // Not at a scheduled time: nothing, however large.
    assert!(plan(&pools, w48, &p, false).is_empty());
    let small = Policy {
        max_part_bytes: 1,
        ..p
    };
    assert!(plan(&pools, w48, &small, false).is_empty());
    // At one: the pools that meet the minimum.
    assert_eq!(
        plan(&pools, w48, &p, true),
        [Plan {
            key: key("2026-W48", Table::Speed),
            ids: vec![id(0), id(1), id(2)],
        }]
    );
    assert!(plan(&[two], w48, &p, true).is_empty());
}

#[test]
fn plans_a_closed_week_whole() {
    let pools = [
        pool("2026-W47", Table::Control, &[10]),
        pool("2026-W48", Table::Control, &[10]),
    ];
    let plans = plan(&pools, week("2026-W48"), &policy(20), false);
    assert_eq!(
        plans,
        [Plan {
            key: key("2026-W47", Table::Control),
            ids: vec![id(0)],
        }]
    );
    // A clock that went back leaves the later week open.
    assert!(plan(&pools[1..], week("2026-W47"), &policy(20), true).is_empty());
}

#[test]
fn schedule_slots_turn_at_the_flush_time() {
    let at_0330 = 3 * 3600 + 30 * 60;
    let day = 20_786 * DAY;
    assert_eq!(schedule_slot(day, 0), schedule_slot(day - 1, 0) + 1);
    assert_eq!(schedule_slot(day + DAY - 1, 0), schedule_slot(day, 0));
    assert_eq!(
        schedule_slot(day + at_0330, at_0330),
        schedule_slot(day + at_0330 - 1, at_0330) + 1
    );
    assert_eq!(
        schedule_slot(day + at_0330 + DAY - 1, at_0330),
        schedule_slot(day + at_0330, at_0330)
    );
    assert_eq!(schedule_slot(0, at_0330), 0);
    assert_eq!(schedule_slot(at_0330, at_0330), 1);
}

#[test]
fn backs_off_from_seconds_to_an_hour() {
    assert_eq!(backoff(1), Duration::from_secs(5));
    assert_eq!(backoff(2), Duration::from_secs(10));
    assert_eq!(backoff(5), Duration::from_secs(80));
    assert_eq!(backoff(11), MAX_BACKOFF);
    assert_eq!(backoff(u32::MAX), MAX_BACKOFF);
}

proptest! {
    #[test]
    fn batches_cover_every_entry_once_and_keep_the_minimum(
        sizes in proptest::collection::vec(0u64..100, 0..60),
        min in 2usize..10,
        max_bytes in 1u64..500,
    ) {
        let entries: Vec<_> = sizes
            .iter()
            .enumerate()
            .map(|(i, size)| (id(u8::try_from(i).expect("few")), *size))
            .collect();
        let batches = split(&entries, min, max_bytes);
        let flat: Vec<_> = batches.iter().flatten().copied().collect();
        let all: Vec<_> = entries.iter().map(|(id, _)| *id).collect();
        prop_assert_eq!(flat, all);
        if entries.len() >= min {
            prop_assert!(batches.iter().all(|b| b.len() >= min));
        } else {
            prop_assert!(batches.len() <= 1);
        }
        prop_assert!(batches.iter().all(|b| !b.is_empty()));
    }

    #[test]
    fn a_slot_turns_once_a_day(t in 0u64..(1 << 40), flush_at in 0u64..DAY) {
        let slot = schedule_slot(t, flush_at);
        prop_assert!(schedule_slot(t + DAY, flush_at) == slot + 1);
        let turned = schedule_slot(t + 1, flush_at) == slot + 1;
        prop_assert_eq!(turned, (t + 1) % DAY == flush_at);
    }
}

/// A spool, a store, a clock at noon on the Monday of week 48, and a flusher over them, all in
/// a temporary directory.
struct Rig {
    dir: TempDir,
    spool: Arc<Spool>,
    store: Arc<MemoryStore>,
    clock: Arc<ManualClock>,
    flusher: Flusher<Arc<MemoryStore>, ManualClock>,
    start: Instant,
}

impl Rig {
    fn new(policy: Policy) -> Self {
        let dir = TempDir::new().expect("tmp");
        let store = Arc::new(MemoryStore::default());
        let clock = Arc::new(ManualClock::new(week("2026-W48")));
        let (spool, flusher, start) = Self::open(dir.path(), &store, &clock, policy);
        Self {
            dir,
            spool,
            store,
            clock,
            flusher,
            start,
        }
    }

    fn open(
        root: &Path,
        store: &Arc<MemoryStore>,
        clock: &Arc<ManualClock>,
        policy: Policy,
    ) -> (Arc<Spool>, Flusher<Arc<MemoryStore>, ManualClock>, Instant) {
        let Opened { spool, sealed, .. } = Spool::open(root).expect("opens");
        let spool = Arc::new(spool);
        let start = Instant::now();
        let flusher = Flusher::new(
            spool.clone(),
            store.clone(),
            clock.clone(),
            policy,
            sealed,
            start,
        );
        (spool, flusher, start)
    }

    /// Stops the process (drops the flusher and spool) and starts it again on the same disk.
    fn restart(&mut self, policy: Policy) {
        let (spool, flusher, start) = Self::open(self.dir.path(), &self.store, &self.clock, policy);
        self.spool = spool;
        self.flusher = flusher;
        self.start = start;
    }

    fn accept(&self, hours: core::ops::Range<u8>) {
        let week = self.clock.week().expect("week");
        for hour in hours {
            self.spool.accept(week, &upload(hour)).expect("accepts");
        }
    }

    /// Ticks at `seconds` after the rig started (by `Instant`, for backoff).
    async fn tick(&mut self, seconds: u64) -> Report {
        let now = self.start + Duration::from_secs(seconds);
        self.flusher.tick(now).await
    }

    /// Moves the clock to the next midnight UTC.
    fn to_midnight(&self) {
        let now = self.clock.unix_seconds().expect("time");
        self.clock.advance(DAY - now % DAY);
    }

    fn pooled(&self) -> usize {
        self.spool.pools().iter().map(|p| p.entries.len()).sum()
    }

    /// The parts in the store: by key, their speed or control rows.
    fn parts(&self) -> BTreeMap<String, Rows> {
        self.store
            .objects()
            .into_iter()
            .map(|(key, body)| {
                let parsed: ObjectKey = key.parse().expect("a part's key");
                let rows = match parsed.table() {
                    Table::Speed => Rows::Speed(read_parquet(Bytes::from(body)).expect("reads")),
                    Table::Control => {
                        Rows::Control(read_parquet(Bytes::from(body)).expect("reads"))
                    }
                };
                (key, rows)
            })
            .collect()
    }
}

#[derive(Debug)]
enum Rows {
    Speed(Vec<Stored<SpeedRow>>),
    Control(Vec<Stored<ControlRow>>),
}

impl Rows {
    fn len(&self) -> usize {
        match self {
            Self::Speed(rows) => rows.len(),
            Self::Control(rows) => rows.len(),
        }
    }

    /// Each row's week and release.
    fn labels(&self) -> Vec<(IsoWeek, RoutingRelease)> {
        match self {
            Self::Speed(rows) => rows.iter().map(|r| (r.week, r.routing_release)).collect(),
            Self::Control(rows) => rows.iter().map(|r| (r.week, r.routing_release)).collect(),
        }
    }
}

fn is_part_key(key: &str, table: &str, week: &str) -> bool {
    key.strip_prefix(&format!("trace-priors/rows/v1/{table}/week={week}/part-"))
        .and_then(|rest| rest.strip_suffix(".parquet"))
        .is_some_and(|name| name.len() == 32)
}

#[tokio::test]
async fn parts_are_written_only_at_the_scheduled_time() {
    let mut rig = Rig::new(policy(3));
    // The first tick only notes where the schedule is: a start isn't a scheduled time.
    rig.accept(0..3);
    assert_eq!(rig.tick(0).await, Report::default());
    // The minimum is met, but nothing is written until the day's time.
    rig.clock.advance(11 * 3600);
    assert_eq!(rig.tick(1).await, Report::default());
    rig.to_midnight();
    let report = rig.tick(2).await;
    assert_eq!(
        report,
        Report {
            sealed: 2,
            written: 2,
            ..Report::default()
        }
    );
    let parts = rig.parts();
    assert_eq!(parts.len(), 2);
    for (key, rows) in &parts {
        assert!(
            is_part_key(key, "speed", "2026-W48") || is_part_key(key, "control", "2026-W48"),
            "{key}"
        );
        // One row per upload here, so three rows are three uploads.
        assert_eq!(rows.len(), 3, "{key}");
        let labels = rows.labels();
        assert!(
            labels
                .iter()
                .all(|l| *l == (week("2026-W48"), release("2026-11-11")))
        );
    }
    assert_eq!(rig.pooled(), 0);
    assert_eq!(rig.flusher.pending(), 0);
    // The next uploads wait for the next day's time, however soon they meet the minimum.
    rig.accept(10..13);
    rig.clock.advance(60);
    assert_eq!(rig.tick(3).await, Report::default());
    rig.clock.advance(DAY - 61);
    assert_eq!(rig.tick(4).await, Report::default());
    rig.clock.advance(1);
    assert_eq!(rig.tick(5).await.written, 2);
    assert_eq!(rig.parts().len(), 4);
}

#[tokio::test]
async fn the_flush_time_is_configurable() {
    let mut rig = Rig::new(Policy {
        flush_at: 3 * 3600 + 30 * 60,
        ..policy(2)
    });
    rig.accept(0..2);
    assert_eq!(rig.tick(0).await, Report::default());
    rig.to_midnight();
    assert_eq!(rig.tick(1).await, Report::default());
    rig.clock.advance(3 * 3600 + 30 * 60 - 1);
    assert_eq!(rig.tick(2).await, Report::default());
    rig.clock.advance(1);
    assert_eq!(rig.tick(3).await.written, 2);
}

#[tokio::test]
async fn a_pool_below_the_minimum_waits_for_the_end_of_its_week() {
    let mut rig = Rig::new(policy(3));
    rig.accept(0..2);
    assert_eq!(rig.tick(0).await, Report::default());
    for day in 1..=6 {
        rig.to_midnight();
        assert_eq!(rig.tick(day).await, Report::default());
    }
    assert!(rig.store.objects().is_empty());
    assert_eq!(rig.pooled(), 4);
    // Monday 00:00: the week is closed, and its leftovers are written.
    rig.to_midnight();
    assert_eq!(rig.clock.week(), Ok(week("2026-W49")));
    let report = rig.tick(7).await;
    assert_eq!((report.sealed, report.written), (2, 2));
    let parts = rig.parts();
    assert!(
        parts
            .keys()
            .all(|k| is_part_key(k, "speed", "2026-W48") || is_part_key(k, "control", "2026-W48"))
    );
    assert!(parts.values().all(|rows| rows.len() == 2));
    assert_eq!(rig.pooled(), 0);
    // The closed week's directories are gone.
    let pool = rig.dir.path().join("v1/pool");
    assert_eq!(std::fs::read_dir(pool).expect("lists").count(), 0);
}

#[tokio::test]
async fn releases_are_pooled_apart() {
    let mut rig = Rig::new(policy(2));
    rig.accept(0..2);
    let rare = upload_json(9, true, false).replace("2026-11-11", "2026-10-01");
    let rare = ValidUpload::from_json(rare.as_bytes()).expect("valid");
    rig.spool.accept(week("2026-W48"), &rare).expect("accepts");
    assert_eq!(rig.tick(0).await, Report::default());
    // At the scheduled time, the rare release's single upload waits.
    rig.to_midnight();
    assert_eq!(rig.tick(1).await.written, 2);
    for rows in rig.parts().values() {
        assert_eq!(rows.len(), 2);
        assert!(
            rows.labels()
                .iter()
                .all(|(_, r)| *r == release("2026-11-11"))
        );
    }
    assert_eq!(rig.pooled(), 1);
    // At week close it is written, alone, as leftovers are.
    rig.clock.set(week("2026-W49"));
    assert_eq!(rig.tick(2).await.written, 1);
    let rare_parts: Vec<_> = rig
        .parts()
        .into_values()
        .filter(|rows| {
            rows.labels()
                .iter()
                .any(|(_, r)| *r == release("2026-10-01"))
        })
        .collect();
    assert_eq!(rare_parts.len(), 1);
    assert_eq!(rare_parts[0].len(), 1);
}

#[tokio::test]
async fn large_pools_are_split_at_the_scheduled_time() {
    let mut rig = Rig::new(Policy {
        max_part_bytes: 1,
        ..policy(2)
    });
    rig.accept(0..5);
    assert_eq!(rig.tick(0).await, Report::default());
    rig.to_midnight();
    let report = rig.tick(1).await;
    // Per table: two batches, of 2 and of 3 (the last one alone joins the one before).
    assert_eq!((report.sealed, report.written), (4, 4));
    let mut sizes: Vec<_> = rig.parts().values().map(Rows::len).collect();
    sizes.sort_unstable();
    assert_eq!(sizes, [2, 2, 3, 3]);
}

/// A rig whose two pools (speed and control, of three uploads) are sealed at midnight while
/// the store fails both writes.
async fn sealed_with_failing_store(min: usize) -> Rig {
    let mut rig = Rig::new(policy(min));
    rig.accept(0..3);
    assert_eq!(rig.tick(0).await, Report::default());
    rig.store.fail_next(2);
    rig.to_midnight();
    let report = rig.tick(10).await;
    assert_eq!((report.sealed, report.written, report.retrying), (2, 0, 2));
    rig
}

#[tokio::test]
async fn failed_writes_keep_the_rows_and_retry_with_backoff() {
    let mut rig = sealed_with_failing_store(3).await;
    assert!(rig.store.objects().is_empty());
    assert_eq!(rig.flusher.pending(), 2);
    // Not before the backoff.
    assert_eq!(rig.tick(14).await, Report::default());
    let report = rig.tick(15).await;
    assert_eq!((report.written, report.retrying), (2, 0));
    assert_eq!(rig.parts().len(), 2);
    assert_eq!(rig.flusher.pending(), 0);
}

#[tokio::test]
async fn sealed_batches_survive_a_restart_and_are_written() {
    let mut rig = sealed_with_failing_store(3).await;
    rig.restart(policy(3));
    assert_eq!(rig.flusher.pending(), 2);
    // Written on the first tick: they were sealed at a scheduled time.
    assert_eq!(rig.tick(0).await.written, 2);
    assert_eq!(rig.parts().len(), 2);
}

#[tokio::test]
async fn a_crash_between_writing_and_trimming_stores_no_row_twice() {
    let mut rig = Rig::new(policy(3));
    rig.accept(0..3);
    assert_eq!(rig.tick(0).await, Report::default());
    // The part is written, then the process stops before the spool is trimmed.
    rig.spool.crash_at(Some(Step::Written));
    rig.to_midnight();
    assert_eq!(rig.tick(1).await.retrying, 2);
    let first = rig.store.objects();
    assert_eq!(first.len(), 2);
    rig.restart(policy(3));
    // The same batches, written again at the same keys, with the same rows.
    assert_eq!(rig.flusher.pending(), 2);
    assert_eq!(rig.tick(0).await.written, 2);
    let second = rig.store.objects();
    assert_eq!(second, first);
    assert!(rig.parts().values().all(|rows| rows.len() == 3));
    assert_eq!(rig.pooled(), 0);
    assert_eq!(rig.flusher.pending(), 0);
}

#[tokio::test]
async fn shutdown_seals_nothing_and_retries_what_is_sealed() {
    // Pools that meet the minimum stay pooled: a shutdown isn't a scheduled time.
    let mut rig = Rig::new(policy(3));
    rig.accept(0..3);
    assert_eq!(rig.tick(0).await, Report::default());
    assert_eq!(rig.flusher.shutdown(rig.start).await, Report::default());
    assert!(rig.store.objects().is_empty());
    assert_eq!(rig.pooled(), 6);
    // Batches already sealed get one more try, whatever their backoff.
    let mut rig = sealed_with_failing_store(3).await;
    let report = rig.flusher.shutdown(rig.start).await;
    assert_eq!(report.written, 2);
    assert_eq!(rig.parts().len(), 2);
}

#[tokio::test]
async fn a_batch_that_cannot_be_read_is_set_aside() {
    let mut rig = sealed_with_failing_store(2).await;
    // Damage every sealed entry on disk.
    let sealed = rig.dir.path().join("v1/sealed");
    for batch in std::fs::read_dir(&sealed).expect("lists") {
        for entry in std::fs::read_dir(batch.expect("entry").path()).expect("lists") {
            let path = entry.expect("entry").path();
            if path.file_name().is_some_and(|n| n != "batch.json") {
                std::fs::write(path, b"not json").expect("writes");
            }
        }
    }
    let report = rig.tick(20).await;
    assert_eq!((report.written, report.failed), (0, 2));
    assert!(rig.store.objects().is_empty());
    assert_eq!(rig.flusher.pending(), 0);
    let failed = rig.dir.path().join("v1/failed");
    assert_eq!(std::fs::read_dir(failed).expect("lists").count(), 2);
}

#[tokio::test]
async fn run_ticks_until_stopped_then_shuts_down() {
    let rig = sealed_with_failing_store(3).await;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let flusher = rig.flusher;
    let running = tokio::spawn(flusher.run(Duration::from_millis(10), async move {
        let _ = stopped.await;
    }));
    let _ = stop.send(());
    let report = running.await.expect("runs");
    // Backing off on its ticks, but tried again at shutdown.
    assert_eq!(report.written, 2);
    assert_eq!(rig.store.objects().len(), 2);
}
