//! Tests of the spool's states and transitions, including a crash at each step.

use std::os::unix::fs::PermissionsExt;

use bytes::Bytes;
use tempfile::TempDir;
use valinor_trace_report::storage::{Stored, read_parquet};

use super::*;
use crate::testing::{upload, upload_json};

fn week(text: &str) -> IsoWeek {
    text.parse().expect("week")
}

fn w48() -> IsoWeek {
    week("2026-W48")
}

fn release() -> RoutingRelease {
    "2026-11-11".parse().expect("release")
}

/// A pool of week 48 and the test uploads' release.
fn key(table: Table) -> PoolKey {
    PoolKey {
        week: w48(),
        routing_release: release(),
        table,
    }
}

fn open(root: &Path) -> Opened {
    Spool::open(root).expect("opens")
}

/// Every directory and file under `dir`, relative to it, sorted (directories end in `/`).
fn tree(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for name in names(dir).expect("lists") {
            let path = dir.join(&name);
            let relative = path
                .strip_prefix(base)
                .expect("under base")
                .display()
                .to_string();
            if path.is_dir() {
                out.push(format!("{relative}/"));
                walk(base, &path, out);
            } else {
                out.push(relative);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

/// The files under one of the spool's state directories.
fn files_in(spool: &Spool, state: &str) -> Vec<String> {
    tree(&spool.dir(state))
        .into_iter()
        .filter(|p| !p.ends_with('/'))
        .collect()
}

fn counts(spool: &Spool) -> Vec<(IsoWeek, Table, usize)> {
    spool
        .pools()
        .into_iter()
        .map(|p| (p.key.week, p.key.table, p.entries.len()))
        .collect()
}

fn ids(spool: &Spool, table: Table) -> Vec<UploadId> {
    spool
        .pools()
        .into_iter()
        .filter(|p| p.key.table == table)
        .flat_map(|p| p.entries.into_iter().map(|(id, _)| id))
        .collect()
}

/// A spool holding uploads at hours `0..n`, filed in week 48.
fn spool_with(root: &Path, n: u8) -> Spool {
    let spool = open(root).spool;
    for hour in 0..n {
        spool.accept(w48(), &upload(hour)).expect("accepts");
    }
    spool
}

fn speed_rows_of(part: &EncodedPart) -> Vec<Stored<SpeedRow>> {
    let body = part.body.clone().expect("a part");
    read_parquet(Bytes::from(body)).expect("reads")
}

fn seal_speed(spool: &Spool) -> SealedBatch {
    spool
        .seal(key(Table::Speed), &ids(spool, Table::Speed))
        .expect("seals")
}

#[test]
fn upload_ids_are_32_hex_digits() {
    let id = UploadId::random().expect("random");
    let text = id.to_string();
    assert_eq!(text.len(), 32);
    assert_eq!(UploadId::parse(&text), Some(id));
    assert_ne!(UploadId::random().expect("random"), id);
    let bad = [
        String::new(),
        "0123".to_owned(),
        "A".repeat(32),
        "g".repeat(32),
        format!("{text}0"),
        text[1..].to_owned(),
    ];
    for bad in bad {
        assert_eq!(UploadId::parse(&bad), None, "{bad}");
    }
    assert!(random_part().is_ok());
}

#[test]
fn accepts_uploads_by_table_and_keeps_only_rows() {
    let dir = TempDir::new().expect("tmp");
    let spool = open(dir.path()).spool;
    let both = upload(41);
    let speed_only =
        ValidUpload::from_json(upload_json(42, true, false).as_bytes()).expect("valid");
    let control_only =
        ValidUpload::from_json(upload_json(43, false, true).as_bytes()).expect("valid");
    for u in [&both, &speed_only, &control_only] {
        spool.accept(w48(), u).expect("accepts");
    }
    assert_eq!(
        counts(&spool),
        [(w48(), Table::Speed, 2), (w48(), Table::Control, 2)]
    );
    assert!(files_in(&spool, TMP).is_empty());
    // Each entry is its table's rows, as JSON, and nothing else (its release is its path's).
    let pooled = files_in(&spool, POOL);
    assert_eq!(pooled.len(), 4);
    let contents: Vec<String> = pooled
        .iter()
        .map(|f| fs::read_to_string(spool.dir(POOL).join(f)).expect("reads"))
        .collect();
    for json in &contents {
        assert!(json.starts_with(r#"[{"tile":792230"#), "{json}");
        assert!(!json.contains("release"), "{json}");
    }
    assert!(pooled.iter().all(|f| f.starts_with("2026-W48/2026-11-11/")));
    let speed = serde_json::to_string(both.speed_rows()).expect("json");
    assert!(contents.contains(&speed));
    // Files and directories are the service's alone.
    for file in pooled {
        let path = spool.dir(POOL).join(&file);
        let mode = fs::metadata(&path).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, FILE_MODE, "{file}");
        let parent = path.parent().expect("parent");
        let mode = fs::metadata(parent).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, DIR_MODE, "{file}");
    }
    // Reopened, the pool is the same.
    let before = spool.pools();
    drop(spool);
    let opened = open(dir.path());
    assert_eq!(opened.spool.pools(), before);
    assert!(opened.sealed.is_empty());
    assert_eq!(opened.failed, 0);
    assert!(opened.other_versions.is_empty());
}

#[test]
fn a_crash_before_filing_keeps_nothing() {
    let dir = TempDir::new().expect("tmp");
    let spool = open(dir.path()).spool;
    spool.crash_at(Some(Step::Staged));
    assert!(matches!(
        spool.accept(w48(), &upload(0)),
        Err(SpoolError::Crash(Step::Staged))
    ));
    assert_eq!(files_in(&spool, TMP).len(), 2);
    drop(spool);
    // Never answered with 204, so the phone still has it.
    let spool = open(dir.path()).spool;
    assert!(spool.pools().is_empty());
    assert!(tree(&spool.dir(TMP)).is_empty());
    assert!(tree(&spool.dir(POOL)).is_empty());
}

#[test]
fn a_crash_after_filing_keeps_the_upload() {
    let dir = TempDir::new().expect("tmp");
    let spool = open(dir.path()).spool;
    spool.crash_at(Some(Step::Filed));
    assert!(matches!(
        spool.accept(w48(), &upload(0)),
        Err(SpoolError::Crash(Step::Filed))
    ));
    drop(spool);
    let spool = open(dir.path()).spool;
    assert_eq!(
        counts(&spool),
        [(w48(), Table::Speed, 1), (w48(), Table::Control, 1)]
    );
}

#[test]
fn seal_encode_and_finish() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 3);
    let batch = seal_speed(&spool);
    assert_eq!(batch.uploads(), 3);
    assert_eq!(batch.pool(), key(Table::Speed));
    let object_key = batch.key().to_string();
    assert!(
        object_key.starts_with("trace-priors/rows/v1/speed/week=2026-W48/part-"),
        "{object_key}"
    );
    // The speed entries left the pool; the control entries, and their uploads, stay.
    assert_eq!(counts(&spool), [(w48(), Table::Control, 3)]);
    let sealed = files_in(&spool, SEALED);
    assert_eq!(sealed.len(), 4);
    assert_eq!(
        sealed.iter().filter(|f| f.ends_with("/batch.json")).count(),
        1
    );
    let pooled = files_in(&spool, POOL);
    assert_eq!(pooled.len(), 3);
    assert!(pooled.iter().all(|f| f.ends_with("/control.json")));
    assert!(tree(&spool.dir(GATHERING)).is_empty());
    // The part holds every row, sorted, filed in the week.
    let part = spool.encode(&batch).expect("encodes");
    assert_eq!(part.dropped_rows, 0);
    let rows = speed_rows_of(&part);
    assert!(
        rows.iter()
            .all(|r| r.week == w48() && r.routing_release.to_string() == "2026-11-11")
    );
    let hours: Vec<u8> = rows
        .iter()
        .map(|r| r.row.hour_of_week.into_inner())
        .collect();
    assert_eq!(hours, [0, 1, 2]);
    spool.finish(batch).expect("finishes");
    assert!(tree(&spool.dir(SEALED)).is_empty());
    assert!(tree(&spool.dir(DONE)).is_empty());
    // Then the control entries: their uploads' directories go, and the week's when pruned.
    let control = ids(&spool, Table::Control);
    let batch = spool.seal(key(Table::Control), &control).expect("seals");
    spool.finish(batch).expect("finishes");
    assert!(spool.pools().is_empty());
    assert_eq!(
        tree(&spool.dir(POOL)),
        ["2026-W48/", "2026-W48/2026-11-11/"]
    );
    spool.prune_week(w48());
    assert!(tree(&spool.dir(POOL)).is_empty());
}

#[test]
fn prune_week_keeps_a_week_with_entries() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 1);
    spool.prune_week(w48());
    assert_eq!(counts(&spool).len(), 2);
    assert_eq!(files_in(&spool, POOL).len(), 2);
}

#[test]
fn an_upload_filed_after_its_week_was_pruned() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 1);
    for table in [Table::Speed, Table::Control] {
        let batch = spool.seal(key(table), &ids(&spool, table)).expect("seals");
        spool.finish(batch).expect("finishes");
    }
    spool.prune_week(w48());
    assert!(tree(&spool.dir(POOL)).is_empty());
    // A request that read the clock before the week ended makes the directory again.
    spool.accept(w48(), &upload(1)).expect("accepts");
    assert_eq!(files_in(&spool, POOL).len(), 2);
}

#[test]
fn crashes_while_gathering_return_every_entry() {
    for step in [Step::Manifest, Step::Gathering, Step::Gathered] {
        let dir = TempDir::new().expect("tmp");
        let spool = spool_with(dir.path(), 3);
        let before = spool.pools();
        spool.crash_at(Some(step));
        let speed = ids(&spool, Table::Speed);
        assert!(
            matches!(
                spool.seal(key(Table::Speed), &speed),
                Err(SpoolError::Crash(s)) if s == step
            ),
            "{step:?}"
        );
        assert!(!tree(&spool.dir(GATHERING)).is_empty(), "{step:?}");
        drop(spool);
        let opened = open(dir.path());
        assert_eq!(opened.spool.pools(), before, "{step:?}");
        assert!(opened.sealed.is_empty(), "{step:?}");
        assert!(tree(&opened.spool.dir(GATHERING)).is_empty(), "{step:?}");
        assert_eq!(files_in(&opened.spool, POOL).len(), 6, "{step:?}");
        // And they can be gathered again.
        let batch = opened.spool.seal(key(Table::Speed), &speed).expect("seals");
        assert_eq!(batch.uploads(), 3);
    }
}

#[test]
fn a_crash_after_sealing_keeps_the_batch_sealed() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 3);
    spool.crash_at(Some(Step::Sealed));
    let speed = ids(&spool, Table::Speed);
    assert!(matches!(
        spool.seal(key(Table::Speed), &speed),
        Err(SpoolError::Crash(Step::Sealed))
    ));
    let part = names(&spool.dir(SEALED)).expect("lists");
    assert_eq!(part.len(), 1);
    drop(spool);
    let opened = open(dir.path());
    assert_eq!(opened.sealed.len(), 1);
    let batch = &opened.sealed[0];
    assert_eq!(batch.uploads(), 3);
    assert_eq!(
        batch.key().to_string(),
        format!(
            "trace-priors/rows/v1/speed/week=2026-W48/part-{}.parquet",
            part[0]
        )
    );
    assert_eq!(counts(&opened.spool), [(w48(), Table::Control, 3)]);
    let part = opened.spool.encode(batch).expect("encodes");
    assert_eq!(speed_rows_of(&part).len(), 3);
}

#[test]
fn a_crash_after_writing_keeps_the_batch_sealed_with_every_entry() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 3);
    let batch = seal_speed(&spool);
    let key = batch.key();
    spool.crash_at(Some(Step::Written));
    let Err(FinishError::StillSealed(batch, SpoolError::Crash(Step::Written))) =
        spool.finish(batch)
    else {
        panic!("still sealed");
    };
    assert_eq!(batch.key(), key);
    drop(spool);
    // The same batch, whole, at the same key: writing it again writes the same rows.
    let opened = open(dir.path());
    assert_eq!(opened.sealed.len(), 1);
    assert_eq!(opened.sealed[0].key(), key);
    assert_eq!(opened.sealed[0].uploads(), 3);
}

#[test]
fn a_crash_after_done_deletes_the_batch() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 3);
    let batch = seal_speed(&spool);
    spool.crash_at(Some(Step::Done));
    assert!(matches!(
        spool.finish(batch),
        Err(FinishError::Cleanup(SpoolError::Crash(Step::Done)))
    ));
    assert_eq!(files_in(&spool, DONE).len(), 4);
    drop(spool);
    let opened = open(dir.path());
    assert!(opened.sealed.is_empty());
    assert!(tree(&opened.spool.dir(DONE)).is_empty());
    assert_eq!(counts(&opened.spool), [(w48(), Table::Control, 3)]);
}

#[test]
fn a_failed_finish_keeps_the_batch_sealed() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 2);
    let batch = seal_speed(&spool);
    fs::remove_dir(spool.dir(DONE)).expect("removes done/");
    let Err(FinishError::StillSealed(batch, SpoolError::Io { .. })) = spool.finish(batch) else {
        panic!("still sealed");
    };
    assert_eq!(files_in(&spool, SEALED).len(), 3);
    ensure_dir(&spool.dir(DONE)).expect("makes done/");
    spool.finish(batch).expect("finishes");
    assert!(tree(&spool.dir(SEALED)).is_empty());
}

#[test]
fn failures_before_sealing_return_the_entries() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 3);
    let before = spool.pools();
    let speed = ids(&spool, Table::Speed);
    // An entry that isn't pooled: nothing is claimed.
    let mut with_stranger = speed.clone();
    with_stranger.push(UploadId::random().expect("random"));
    assert!(matches!(
        spool.seal(key(Table::Speed), &with_stranger),
        Err(SpoolError::Corrupt(_))
    ));
    assert_eq!(spool.pools(), before);
    assert!(matches!(
        spool.seal(key(Table::Speed), &[]),
        Err(SpoolError::NothingToGather)
    ));
    // Sealing fails after gathering: every entry goes back.
    fs::remove_dir(spool.dir(SEALED)).expect("removes sealed/");
    assert!(matches!(
        spool.seal(key(Table::Speed), &speed),
        Err(SpoolError::Io { .. })
    ));
    assert_eq!(spool.pools(), before);
    assert!(tree(&spool.dir(GATHERING)).is_empty());
    assert_eq!(files_in(&spool, POOL).len(), 6);
    ensure_dir(&spool.dir(SEALED)).expect("makes sealed/");
    assert!(spool.seal(key(Table::Speed), &speed).is_ok());
}

#[test]
fn an_entry_gone_from_disk_leaves_the_pool() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 3);
    let speed = ids(&spool, Table::Speed);
    // Removed behind the spool's back.
    let gone = spool
        .upload_dir(key(Table::Speed), speed[1])
        .join("speed.json");
    fs::remove_file(gone).expect("removes");
    assert!(matches!(
        spool.seal(key(Table::Speed), &speed),
        Err(SpoolError::Io { .. })
    ));
    // The others are back, and the next batch can be sealed.
    let left = ids(&spool, Table::Speed);
    assert_eq!(left, [speed[0], speed[2]]);
    assert_eq!(
        spool
            .seal(key(Table::Speed), &left)
            .expect("seals")
            .uploads(),
        2
    );
}

#[test]
fn a_failed_filing_keeps_nothing() {
    let dir = TempDir::new().expect("tmp");
    let spool = open(dir.path()).spool;
    // The pool can't hold a week's directory.
    fs::remove_dir(spool.dir(POOL)).expect("removes pool/");
    fs::write(spool.dir(POOL), b"").expect("a file instead");
    assert!(matches!(
        spool.accept(w48(), &upload(0)),
        Err(SpoolError::Io { .. })
    ));
    assert!(spool.pools().is_empty());
    assert!(tree(&spool.dir(TMP)).is_empty());
}

#[test]
fn unreadable_entries_fail_their_batch() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 2);
    let batch = seal_speed(&spool);
    let entry = files_in(&spool, SEALED)
        .into_iter()
        .find(|f| !f.ends_with(MANIFEST))
        .expect("an entry");
    fs::write(spool.dir(SEALED).join(entry), b"[{\"tile\": \"a secret\"}]").expect("writes");
    let err = spool.encode(&batch).expect_err("unreadable");
    assert!(matches!(err, SpoolError::Unreadable { .. }), "{err}");
    // The error never quotes the entry.
    assert!(!err.to_string().contains("secret"), "{err}");
    spool.fail(batch).expect("fails");
    assert!(tree(&spool.dir(SEALED)).is_empty());
    drop(spool);
    let opened = open(dir.path());
    assert_eq!(opened.failed, 1);
    assert!(opened.sealed.is_empty());
}

#[test]
fn rows_failing_this_builds_checks_are_left_out() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 2);
    let batch = seal_speed(&spool);
    let entries: Vec<_> = files_in(&spool, SEALED)
        .into_iter()
        .filter(|f| !f.ends_with(MANIFEST))
        .collect();
    // A row whose bounds a later build tightened, say.
    let bad = r#"[{"tile": 792230, "district": 6, "class": "primary", "default_kph": 56,
                   "hour_of_week": 9, "pace_bin": 2, "metres": 0, "seconds": 162}]"#;
    fs::write(spool.dir(SEALED).join(&entries[0]), bad).expect("writes");
    let part = spool.encode(&batch).expect("encodes");
    assert_eq!(part.dropped_rows, 1);
    assert_eq!(speed_rows_of(&part).len(), 1);
    fs::write(spool.dir(SEALED).join(&entries[1]), bad).expect("writes");
    let part = spool.encode(&batch).expect("encodes");
    assert_eq!(part.dropped_rows, 2);
    assert!(part.body.is_none());
}

#[test]
fn refuses_a_spool_its_states_cannot_explain() {
    // A stray file in the pool.
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 1);
    let release_dir = spool.release_dir(w48(), release());
    drop(spool);
    fs::write(release_dir.join("stray"), b"").expect("writes");
    assert!(matches!(
        Spool::open(dir.path()),
        Err(SpoolError::Corrupt(_))
    ));
    // Entries gathered without a manifest.
    let dir = TempDir::new().expect("tmp");
    let spool = open(dir.path()).spool;
    let batch = spool
        .dir(GATHERING)
        .join("00112233445566778899aabbccddeeff");
    fs::create_dir(&batch).expect("mkdir");
    let entry = format!("{}.json", UploadId::random().expect("random"));
    fs::write(batch.join(entry), b"[]").expect("writes");
    drop(spool);
    assert!(matches!(
        Spool::open(dir.path()),
        Err(SpoolError::Corrupt(_))
    ));
    // A sealed batch without entries.
    let dir = TempDir::new().expect("tmp");
    let spool = open(dir.path()).spool;
    let batch = spool.dir(SEALED).join("00112233445566778899aabbccddeeff");
    fs::create_dir(&batch).expect("mkdir");
    fs::write(
        batch.join(MANIFEST),
        br#"{"week": "2026-W48", "routing_release": "2026-11-11", "table": "speed"}"#,
    )
    .expect("writes");
    drop(spool);
    assert!(matches!(
        Spool::open(dir.path()),
        Err(SpoolError::Corrupt(_))
    ));
}

#[test]
fn an_empty_gathering_batch_is_deleted() {
    // A crash while its manifest was written.
    let dir = TempDir::new().expect("tmp");
    let spool = open(dir.path()).spool;
    let batch = spool
        .dir(GATHERING)
        .join("00112233445566778899aabbccddeeff");
    fs::create_dir(&batch).expect("mkdir");
    fs::write(batch.join(MANIFEST_TMP), b"{\"we").expect("writes");
    drop(spool);
    let spool = open(dir.path()).spool;
    assert!(tree(&spool.dir(GATHERING)).is_empty());
}

#[test]
fn other_schema_versions_are_left_alone() {
    let dir = TempDir::new().expect("tmp");
    for name in ["v0", "lost+found", "v"] {
        fs::create_dir(dir.path().join(name)).expect("mkdir");
    }
    let opened = open(dir.path());
    assert_eq!(opened.other_versions, ["v0"]);
    assert!(dir.path().join("v0").is_dir());
    assert!(dir.path().join(format!("v{SCHEMA_VERSION}")).is_dir());
}

#[test]
fn releases_pool_apart() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 2);
    let later_release: RoutingRelease = "2026-11-25.1".parse().expect("release");
    let later = upload_json(5, true, false).replace("2026-11-11", "2026-11-25.1");
    let later = ValidUpload::from_json(later.as_bytes()).expect("valid");
    spool.accept(w48(), &later).expect("accepts");
    let pools: Vec<_> = spool
        .pools()
        .into_iter()
        .map(|p| (p.key, p.entries.len()))
        .collect();
    let later_key = PoolKey {
        routing_release: later_release,
        ..key(Table::Speed)
    };
    assert_eq!(
        pools,
        [
            (key(Table::Speed), 2),
            (key(Table::Control), 2),
            (later_key, 1)
        ]
    );
    // A batch of one release holds only its rows, each with that release.
    let later_ids = ids(&spool, Table::Speed)
        .into_iter()
        .filter(|id| spool.upload_dir(later_key, *id).exists())
        .collect::<Vec<_>>();
    let batch = spool.seal(later_key, &later_ids).expect("seals");
    let rows = speed_rows_of(&spool.encode(&batch).expect("encodes"));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].routing_release, later_release);
    let batch = seal_speed(&spool);
    let rows = speed_rows_of(&spool.encode(&batch).expect("encodes"));
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.routing_release == release()));
    // Reopened, the pools are rebuilt from their paths.
    drop(spool);
    let opened = open(dir.path());
    assert_eq!(counts(&opened.spool), [(w48(), Table::Control, 2)]);
    assert_eq!(opened.sealed.len(), 2);
    let mut releases: Vec<_> = opened
        .sealed
        .iter()
        .map(|b| b.pool().routing_release)
        .collect();
    releases.sort();
    assert_eq!(releases, [release(), later_release]);
}

#[test]
fn health_checks_write_and_log_changes() {
    let dir = TempDir::new().expect("tmp");
    let spool = open(dir.path()).spool;
    assert!(spool.check_health());
    assert!(tree(&spool.dir(TMP)).is_empty());
    fs::remove_dir(spool.dir(TMP)).expect("removes tmp/");
    fs::write(spool.dir(TMP), b"").expect("a file instead");
    assert!(!spool.check_health());
    assert!(!spool.check_health());
    fs::remove_file(spool.dir(TMP)).expect("removes");
    fs::create_dir(spool.dir(TMP)).expect("mkdir");
    assert!(spool.check_health());
}

#[test]
fn a_lost_batch_is_found_again_unsynced() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 2);
    let mut batch = seal_speed(&spool);
    assert!(batch.is_durable());
    let id = batch.id().clone();
    let found = spool.find_sealed(&id).expect("finds").expect("sealed");
    assert_eq!(found.id(), &id);
    assert_eq!(found.uploads(), 2);
    // Not known to be synced, so it is synced again before its part is written.
    assert!(!found.is_durable());
    spool.confirm_sealed(&mut batch).expect("syncs");
    spool.finish(batch).expect("finishes");
    assert!(spool.find_sealed(&id).expect("finds").is_none());
}

#[test]
fn an_unsynced_seal_waits_for_its_sync() {
    let dir = TempDir::new().expect("tmp");
    let spool = spool_with(dir.path(), 2);
    let mut batch = seal_speed(&spool);
    let mut found = spool
        .find_sealed(batch.id())
        .expect("finds")
        .expect("sealed");
    // sealed/ can't be synced: the batch stays unconfirmed, and can be tried again.
    let sealed = spool.dir(SEALED);
    let moved = dir.path().join("elsewhere");
    fs::rename(&sealed, &moved).expect("moves sealed/");
    assert!(spool.confirm_sealed(&mut found).is_err());
    assert!(!found.is_durable());
    fs::rename(&moved, &sealed).expect("moves it back");
    spool.confirm_sealed(&mut found).expect("syncs");
    assert!(found.is_durable());
    spool.confirm_sealed(&mut batch).expect("already");
}
