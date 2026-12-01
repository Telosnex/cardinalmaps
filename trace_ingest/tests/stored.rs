//! What is stored of uploads: a part depends only on the week and the rows, never on when
//! the uploads arrived, in what order, or when the part was written.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use trace_ingest::clock::ManualClock;
use trace_ingest::flush::{Flusher, Policy};
use trace_ingest::spool::Spool;
use trace_ingest::store::MemoryStore;
use valinor_trace_report::storage::ObjectKey;
use valinor_trace_report::{Table, ValidUpload};

fn upload(hour: u8) -> ValidUpload {
    let json = format!(
        r#"{{"schema_version": 1, "routing_release": "2026-11-11",
            "speed_rows": [{{"tile": 792230, "district": 6, "class": "primary",
              "default_kph": 56, "hour_of_week": {hour}, "pace_bin": 2,
              "metres": 1840, "seconds": 162}}],
            "control_rows": [{{"tile": 792230, "district": 6, "control": "signal",
              "movement": "left", "hour_of_week": {hour}, "count": 2, "queued_seconds": 71}}]}}"#
    );
    ValidUpload::from_json(json.as_bytes()).expect("valid")
}

/// Accepts the uploads at `hours`, in that order, pausing between them, then writes the parts
/// (by closing the week) and returns them by table.
async fn store(hours: &[u8], pause: Duration) -> BTreeMap<Table, Vec<u8>> {
    let dir = TempDir::new().expect("tmp");
    let opened = Spool::open(dir.path()).expect("opens");
    let spool = Arc::new(opened.spool);
    let clock = Arc::new(ManualClock::new("2026-W48".parse().expect("week")));
    let week = "2026-W48".parse().expect("week");
    for hour in hours {
        spool.accept(week, &upload(*hour)).expect("accepts");
        tokio::time::sleep(pause).await;
    }
    let memory = Arc::new(MemoryStore::default());
    let policy = Policy {
        min_uploads: hours.len(),
        ..Policy::default()
    };
    let mut flusher = Flusher::new(
        spool,
        memory.clone(),
        clock.clone(),
        policy,
        opened.sealed,
        Instant::now(),
    );
    clock.set("2026-W49".parse().expect("week"));
    assert_eq!(flusher.tick(Instant::now()).await.written, 2);
    memory
        .objects()
        .into_iter()
        .map(|(key, body)| {
            let key: ObjectKey = key.parse().expect("a part's key");
            // The week is the only time in the key.
            assert_eq!(key.week().to_string(), "2026-W48");
            (key.table(), body)
        })
        .collect()
}

#[tokio::test]
async fn a_part_keeps_no_time_but_its_week() {
    let hours: Vec<u8> = (0..20).map(|h| h * 7).collect();
    let first = store(&hours, Duration::ZERO).await;
    // Another arrival order, at other times, written more than a second later.
    let mut reversed = hours.clone();
    reversed.reverse();
    reversed.swap(3, 11);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let second = store(&reversed, Duration::from_millis(60)).await;
    assert_eq!(first.len(), 2);
    // The same bytes: nothing in a part says when or in what order its rows came.
    assert_eq!(first, second);
}
