use lsm_kv::testutil::TestDir;
use lsm_kv::{Db, Error, Failpoints, Options, WriteBatch};

fn small() -> Options {
    Options {
        memtable_bytes: 1024,
        block_bytes: 128,
        l0_trigger: 3,
        level_base_bytes: 4000,
        level_multiplier: 4,
        target_file_bytes: 1500,
        max_levels: 4,
        sync_files: false,
        ..Options::default()
    }
}

fn files(dir: &TestDir, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(ext))
        .collect();
    v.sort();
    v
}

#[test]
fn put_get_overwrite_delete() {
    let dir = TestDir::new("basic");
    let mut db = Db::open(dir.path(), Options::default()).unwrap();
    assert_eq!(db.get("a").unwrap(), None);
    db.put("a", "1").unwrap();
    db.put("a", "2").unwrap();
    db.put("b", "").unwrap();
    assert_eq!(db.get("a").unwrap(), Some(b"2".to_vec()));
    assert_eq!(
        db.get("b").unwrap(),
        Some(Vec::new()),
        "an empty value is a value, not a delete"
    );
    db.delete("a").unwrap();
    db.delete("never-existed").unwrap();
    assert_eq!(db.get("a").unwrap(), None);
}

#[test]
fn data_survives_reopen_with_and_without_flush() {
    let dir = TestDir::new("reopen");
    let mut db = Db::open(dir.path(), small()).unwrap();
    for i in 0..300 {
        db.put(format!("k{i:04}"), format!("v{i}")).unwrap();
    }
    db.delete("k0007").unwrap();
    drop(db);
    let mut db = Db::open(dir.path(), small()).unwrap();
    for i in 0..300 {
        let want = if i == 7 {
            None
        } else {
            Some(format!("v{i}").into_bytes())
        };
        assert_eq!(db.get(format!("k{i:04}")).unwrap(), want, "key {i}");
    }
    db.put("late", "write").unwrap();
    drop(db);
    let db = Db::open(dir.path(), small()).unwrap();
    assert_eq!(db.get("late").unwrap(), Some(b"write".to_vec()));
}

#[test]
fn newer_levels_shadow_older_ones() {
    let dir = TestDir::new("shadow");
    let mut opts = small();
    opts.auto_compact = false;
    let mut db = Db::open(dir.path(), opts).unwrap();
    db.put("x", "old").unwrap();
    db.flush().unwrap();
    db.put("x", "new").unwrap();
    db.put("gone", "1").unwrap();
    db.flush().unwrap();
    db.delete("gone").unwrap();
    assert_eq!(db.get("x").unwrap(), Some(b"new".to_vec()));
    assert_eq!(db.get("gone").unwrap(), None);
    db.flush().unwrap();
    assert_eq!(db.get("gone").unwrap(), None);
    db.compact_all().unwrap();
    assert_eq!(db.get("x").unwrap(), Some(b"new".to_vec()));
    assert_eq!(db.get("gone").unwrap(), None);
}

#[test]
fn compaction_drops_tombstones_and_old_versions() {
    let dir = TestDir::new("gc");
    let mut db = Db::open(dir.path(), small()).unwrap();
    for round in 0..5 {
        for i in 0..100 {
            db.put(format!("k{i:03}"), format!("round {round} value {i}"))
                .unwrap();
        }
    }
    for i in 0..100 {
        if i % 2 == 0 {
            db.delete(format!("k{i:03}")).unwrap();
        }
    }
    let before = db.stats().entries_on_disk;
    db.compact_all().unwrap();
    let after = db.stats();
    assert!(
        after.entries_on_disk < before,
        "{} entries before, {} after",
        before,
        after.entries_on_disk
    );
    assert_eq!(
        after.entries_on_disk, 50,
        "only the live keys should remain"
    );
    assert_eq!(db.scan(b"", None).unwrap().count(), 50);
    assert!(
        after.levels[..after.levels.len() - 1]
            .iter()
            .all(|l| l.0 == 0),
        "everything is on the last level"
    );
}

#[test]
fn scan_is_ordered_bounded_and_skips_deleted_keys() {
    let dir = TestDir::new("scan");
    let mut db = Db::open(dir.path(), small()).unwrap();
    for i in (0..200).rev() {
        db.put(format!("k{i:03}"), format!("{i}")).unwrap();
    }
    for i in 50..60 {
        db.delete(format!("k{i:03}")).unwrap();
    }
    let got: Vec<String> = db
        .scan(b"k045", Some(b"k065"))
        .unwrap()
        .map(|r| String::from_utf8(r.unwrap().0).unwrap())
        .collect();
    let want: Vec<String> = (45..65)
        .filter(|i| !(50..60).contains(i))
        .map(|i| format!("k{i:03}"))
        .collect();
    assert_eq!(got, want);
    assert_eq!(db.scan(b"k199", None).unwrap().count(), 1);
    assert_eq!(db.scan(b"zzz", None).unwrap().count(), 0);
}

#[test]
fn a_scan_keeps_seeing_the_store_as_it_was() {
    let dir = TestDir::new("snapshot");
    let mut db = Db::open(dir.path(), small()).unwrap();
    for i in 0..100 {
        db.put(format!("k{i:03}"), "old").unwrap();
    }
    let scan = db.scan(b"", None).unwrap();
    for i in 0..100 {
        db.put(format!("k{i:03}"), "new").unwrap();
    }
    db.compact_all().unwrap();
    let rows: Vec<_> = scan.map(Result::unwrap).collect();
    assert_eq!(rows.len(), 100);
    assert!(rows.iter().all(|(_, v)| v == b"old"));
}

#[test]
fn a_batch_is_applied_whole() {
    let dir = TestDir::new("batch");
    let mut db = Db::open(dir.path(), small()).unwrap();
    db.put("keep", "1").unwrap();
    let mut b = WriteBatch::new();
    b.put("a", "1").put("b", "2").delete("keep");
    db.write(&b).unwrap();
    assert_eq!(db.get("a").unwrap(), Some(b"1".to_vec()));
    assert_eq!(db.get("keep").unwrap(), None);
    assert!(db.write(&WriteBatch::new()).is_ok());
}

#[test]
fn oversized_keys_are_refused_without_harm() {
    let dir = TestDir::new("limits");
    let mut db = Db::open(dir.path(), small()).unwrap();
    assert!(matches!(
        db.put(vec![b'k'; 70_000], "v"),
        Err(Error::Invalid(_))
    ));
    db.put("ok", "1").unwrap();
    assert_eq!(db.get("ok").unwrap(), Some(b"1".to_vec()));
}

#[test]
fn leftovers_of_a_crash_are_removed_on_open() {
    let dir = TestDir::new("orphans");
    let mut db = Db::open(dir.path(), small()).unwrap();
    for i in 0..100 {
        db.put(format!("k{i:03}"), "v".repeat(30)).unwrap();
    }
    drop(db);
    std::fs::write(dir.path().join("999999.sst"), b"half a table").unwrap();
    std::fs::write(dir.path().join("999998.wal"), b"an old log").unwrap();
    std::fs::write(dir.path().join("MANIFEST.tmp"), b"half a manifest").unwrap();
    let db = Db::open(dir.path(), small()).unwrap();
    assert_eq!(db.scan(b"", None).unwrap().count(), 100);
    assert!(!files(&dir, ".sst").contains(&"999999.sst".to_string()));
    assert_eq!(files(&dir, ".wal").len(), 1);
    assert!(!dir.path().join("MANIFEST.tmp").exists());
}

#[test]
fn a_failed_write_poisons_the_store_until_reopen() {
    let dir = TestDir::new("poison");
    let fp = Failpoints::new();
    let mut opts = small();
    opts.failpoints = Some(fp.clone());
    let mut db = Db::open(dir.path(), opts.clone()).unwrap();
    db.put("before", "1").unwrap();
    fp.arm(1, 0);
    assert!(matches!(db.put("lost", "1"), Err(Error::Injected(_))));
    assert!(matches!(db.get("before"), Err(Error::Poisoned)));
    assert!(matches!(db.put("x", "y"), Err(Error::Poisoned)));
    assert!(matches!(db.scan(b"", None), Err(Error::Poisoned)));
    drop(db);
    let db = Db::open(dir.path(), opts).unwrap();
    assert_eq!(db.get("before").unwrap(), Some(b"1".to_vec()));
    assert_eq!(db.get("lost").unwrap(), None);
}

#[test]
fn compaction_keeps_levels_ordered_and_bounded() {
    let dir = TestDir::new("levels");
    let mut db = Db::open(dir.path(), small()).unwrap();
    let mut x = 12345u64;
    for _ in 0..3000 {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        db.put(format!("k{:05}", (x >> 33) % 800), "v".repeat(40))
            .unwrap();
    }
    let s = db.stats();
    assert!(s.compactions > 0 && s.flushes > 5);
    assert!(
        s.levels[0].0 < 3,
        "level 0 holds {} tables, the trigger is 3",
        s.levels[0].0
    );
    assert!(
        s.levels[1].1 <= 4000 + 1500,
        "level 1 holds {} bytes",
        s.levels[1].1
    );
    assert!(s.write_amplification() > 1.0);
}

#[test]
fn a_wrong_manifest_is_refused() {
    let dir = TestDir::new("manifest");
    let mut db = Db::open(dir.path(), small()).unwrap();
    db.put("a", "1").unwrap();
    db.flush().unwrap();
    drop(db);
    let path = dir.path().join("MANIFEST");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text = text.replace("wal_id", "wal_ie");
    std::fs::write(&path, text).unwrap();
    assert!(matches!(
        Db::open(dir.path(), small()),
        Err(Error::Corruption(_))
    ));
}
