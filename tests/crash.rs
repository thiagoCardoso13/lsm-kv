//! Crash at every failpoint of a fixed workload, one at a time, and check what comes back.
//!
//! For each n, the n-th failpoint passed fails, as if the process died there. The store is
//! reopened and must hold exactly the state before the interrupted write or exactly the state
//! after it, never something in between. Then the workload continues on the reopened store.

use lsm_kv::testutil::TestDir;
use lsm_kv::{Db, Error, Failpoints, Options, WriteBatch};
use std::collections::{BTreeMap, BTreeSet};

type Model = BTreeMap<Vec<u8>, Vec<u8>>;

#[derive(Clone, Debug)]
enum Step {
    Put(String, String),
    Delete(String),
    Batch(Vec<(String, Option<String>)>),
    Flush,
    CompactAll,
}

fn options(fp: &std::sync::Arc<Failpoints>) -> Options {
    Options {
        memtable_bytes: 600,
        block_bytes: 128,
        l0_trigger: 2,
        level_base_bytes: 1500,
        level_multiplier: 3,
        target_file_bytes: 700,
        max_levels: 4,
        sync_files: false,
        failpoints: Some(fp.clone()),
        ..Options::default()
    }
}

fn workload() -> Vec<Step> {
    let mut steps = Vec::new();
    for i in 0..60 {
        let key = format!("key{:02}", (i * 7) % 23);
        match i % 6 {
            0..=2 => steps.push(Step::Put(
                key,
                format!("value-{i}-{}", "x".repeat(20 + i % 30)),
            )),
            3 => steps.push(Step::Delete(key)),
            4 => steps.push(Step::Batch(vec![
                (format!("key{:02}", i % 23), Some(format!("batch-{i}"))),
                (format!("key{:02}", (i + 5) % 23), None),
                (
                    format!("key{:02}", (i + 9) % 23),
                    Some(format!("batch-{i}-b")),
                ),
            ])),
            _ => steps.push(if i % 12 == 5 {
                Step::Flush
            } else {
                Step::Put(key, "short".into())
            }),
        }
        if i == 45 {
            steps.push(Step::CompactAll);
        }
    }
    steps
}

fn apply_model(m: &mut Model, s: &Step) {
    match s {
        Step::Put(k, v) => {
            m.insert(k.clone().into_bytes(), v.clone().into_bytes());
        }
        Step::Delete(k) => {
            m.remove(k.as_bytes());
        }
        Step::Batch(ops) => {
            for (k, v) in ops {
                match v {
                    Some(v) => m.insert(k.clone().into_bytes(), v.clone().into_bytes()),
                    None => m.remove(k.as_bytes()),
                };
            }
        }
        Step::Flush | Step::CompactAll => {}
    }
}

fn apply_db(db: &mut Db, s: &Step) -> lsm_kv::Result<()> {
    match s {
        Step::Put(k, v) => db.put(k, v),
        Step::Delete(k) => db.delete(k),
        Step::Batch(ops) => {
            let mut b = WriteBatch::new();
            for (k, v) in ops {
                match v {
                    Some(v) => b.put(k.as_bytes(), v.as_bytes()),
                    None => b.delete(k.as_bytes()),
                };
            }
            db.write(&b)
        }
        Step::Flush => db.flush(),
        Step::CompactAll => db.compact_all(),
    }
}

fn dump(db: &Db) -> Model {
    db.scan(b"", None).unwrap().map(Result::unwrap).collect()
}

/// Runs the workload with the n-th failpoint armed. Returns the name of the point that fired, or
/// `None` if the workload finished without reaching n points.
fn run(n: i64, torn_permille: u64) -> Option<&'static str> {
    let dir = TestDir::new(&format!("crash-{n}-{torn_permille}"));
    let fp = Failpoints::new();
    let mut db = Db::open(dir.path(), options(&fp)).unwrap();
    let mut model = Model::new();
    fp.arm(n, torn_permille);
    let steps = workload();
    for (i, step) in steps.iter().enumerate() {
        match apply_db(&mut db, step) {
            Ok(()) => apply_model(&mut model, step),
            Err(Error::Injected(point)) => {
                fp.disarm();
                assert!(
                    matches!(db.put("a", "b"), Err(Error::Poisoned)),
                    "the store must refuse writes after a failure"
                );
                drop(db);
                let mut db = Db::open(dir.path(), options(&fp)).unwrap();
                let state = dump(&db);
                let mut after = model.clone();
                apply_model(&mut after, step);
                assert!(
                    state == model || state == after,
                    "crash {n} at {point} during step {i} {step:?}: the state is neither before nor after"
                );
                model = state;
                // Carry on from the next step on the recovered store.
                for step in &steps[i + 1..] {
                    apply_db(&mut db, step).unwrap();
                    apply_model(&mut model, step);
                }
                assert_eq!(
                    dump(&db),
                    model,
                    "crash {n}: the store diverged after recovery"
                );
                drop(db);
                let db = Db::open(dir.path(), options(&fp)).unwrap();
                assert_eq!(
                    dump(&db),
                    model,
                    "crash {n}: the store diverged after a second reopen"
                );
                return Some(point);
            }
            Err(e) => panic!("unexpected error {e}"),
        }
    }
    assert_eq!(dump(&db), model);
    None
}

#[test]
fn every_failpoint_leaves_a_consistent_store() {
    let mut points = BTreeSet::new();
    let mut runs = 0;
    for torn in [0u64, 300, 700, 1000] {
        let mut n = 1;
        while let Some(point) = run(n, torn) {
            points.insert(point);
            runs += 1;
            n += 1;
        }
    }
    println!(
        "{runs} crashes over {} distinct points: {points:?}",
        points.len()
    );
    for expected in [
        "wal_append",
        "wal_synced",
        "flush_table_written",
        "manifest_tmp_written",
        "flush_manifest_written",
        "flush_old_log_removed",
        "compact_tables_written",
        "compact_manifest_written",
        "compact_inputs_removed",
    ] {
        assert!(
            points.contains(expected),
            "the workload never crashed at {expected}"
        );
    }
}
