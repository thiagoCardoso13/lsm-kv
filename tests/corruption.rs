//! Flip one byte at a time in every table and in the manifest. The store must either refuse to
//! open or refuse the read, or return exactly the right data. It must never return wrong data.

use lsm_kv::testutil::TestDir;
use lsm_kv::{Db, Options};
use std::collections::BTreeMap;

fn options() -> Options {
    Options {
        memtable_bytes: 700,
        block_bytes: 128,
        l0_trigger: 3,
        level_base_bytes: 2000,
        level_multiplier: 4,
        target_file_bytes: 900,
        max_levels: 3,
        sync_files: false,
        ..Options::default()
    }
}

fn read_everything(
    dir: &std::path::Path,
    want: &BTreeMap<Vec<u8>, Vec<u8>>,
) -> Result<(), lsm_kv::Error> {
    let db = Db::open(dir, options())?;
    let rows = db.scan(b"", None)?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        rows.iter().cloned().collect::<BTreeMap<_, _>>(),
        *want,
        "a scan returned wrong data"
    );
    for i in 0..60 {
        let key = format!("key{i:02}").into_bytes();
        assert_eq!(
            db.get(&key)?.as_ref(),
            want.get(&key),
            "a lookup returned wrong data"
        );
    }
    Ok(())
}

#[test]
fn a_flipped_byte_is_never_returned_as_data() {
    let dir = TestDir::new("flip");
    let mut want = BTreeMap::new();
    {
        let mut db = Db::open(dir.path(), options()).unwrap();
        for i in 0..60 {
            let (k, v) = (
                format!("key{i:02}"),
                format!("value {i} {}", "z".repeat(i % 25)),
            );
            db.put(&k, &v).unwrap();
            want.insert(k.into_bytes(), v.into_bytes());
        }
        for i in (0..60).step_by(5) {
            db.delete(format!("key{i:02}")).unwrap();
            want.remove(format!("key{i:02}").as_bytes());
        }
        db.flush().unwrap();
    }
    read_everything(dir.path(), &want).unwrap();

    let mut flipped = 0u32;
    let mut refused = 0u32;
    let victims: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.extension().is_some_and(|e| e == "sst")
                || p.file_name().is_some_and(|n| n == "MANIFEST")
        })
        .collect();
    assert!(victims.len() >= 3, "the test needs several tables");
    for path in victims {
        let original = std::fs::read(&path).unwrap();
        for i in 0..original.len() {
            let mut bad = original.clone();
            bad[i] ^= 0x04;
            std::fs::write(&path, &bad).unwrap();
            flipped += 1;
            if read_everything(dir.path(), &want).is_err() {
                refused += 1;
            }
        }
        std::fs::write(&path, &original).unwrap();
    }
    println!(
        "{flipped} flipped bytes, {refused} refused, {} harmless",
        flipped - refused
    );
    assert!(refused > flipped * 9 / 10, "most flips must be detected");
}
