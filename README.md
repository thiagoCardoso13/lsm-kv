# lsm-kv

[![CI](https://github.com/thiagoCardoso13/lsm-kv/actions/workflows/ci.yml/badge.svg)](https://github.com/thiagoCardoso13/lsm-kv/actions/workflows/ci.yml)

A key-value store built on a log-structured merge tree (the design behind LevelDB and RocksDB), in Rust,
with no dependencies. Writes go to a write-ahead log and to memory, then to sorted files on disk; a
compaction step merges the files level by level; bloom filters let a lookup skip files that cannot hold
the key.

**[Test and benchmark report](https://thiagocardoso13.github.io/lsm-kv/)**

This is a study project. It is not a database to trust with data.

![Demo](docs/demo.gif)

## Results

- **Random workloads against a `BTreeMap`:** 5,000 seeded runs, 2,000,000 operations (puts, deletes, atomic batches,
  flushes, compactions, reopens) and 119,293 injected crashes. 0 runs disagreed with the map. The seeds
  were not used while writing the code.
- **A crash at every failpoint** of a fixed workload (9 points in the log, flush, manifest and compaction
  code, the log append torn at four places): after each crash the store holds exactly the state before the
  interrupted write or exactly the state after it.
- **A flipped byte at every position** of every table and of the manifest: 2,993 flips, all refused with a
  checksum error, none returned wrong data.
- **Deliberately broken code:** 9 plausible mistakes were put into the engine one at a time. The tests catch all
  9. The first run caught 8: no failpoint sat between writing the new manifest and renaming it, so no test could
  crash there. That point was added.
- **Bloom filters:** with 10 bits per key, a lookup of a missing key reads 0.01 blocks instead of
  1.09 and runs 50 times as fast.

## How it works

```
put/delete -> write-ahead log (checksummed, one record per batch)
           -> memtable (sorted, in memory)
                | full
                v
           level 0: new sorted tables (may overlap)
                | 4 tables
                v
           level 1, 2, ...: tables that do not overlap, each level 10x larger
get -> memtable -> level 0, newest first -> one table per deeper level (bloom filter first)
```

- **Log:** every batch is one record with a checksum. On open, the log is replayed up to the first bad
  record, so a torn write at the end is dropped and a batch is applied whole or not at all.
- **Tables:** 4 KB data blocks, a sparse index, a bloom filter and a footer. Every byte has a checksum.
- **Manifest:** the list of live tables, written to a new file and renamed over the old one. It is the single
  point that decides which files count; anything else found on open is deleted.
- **Compaction:** level 0 into level 1 when it holds 4 tables, then a table at a time down the levels when
  one is over its size limit. Tombstones are dropped only when no deeper table could hold an older version.
- **Failure handling:** any failed write poisons the store (every later call fails) until it is reopened,
  because memory and disk may no longer agree.

```rust
let mut db = lsm_kv::Db::open("data", lsm_kv::Options::default())?;
db.put("city", "Elche")?;
assert_eq!(db.get("city")?, Some(b"Elche".to_vec()));
for row in db.scan(b"a", Some(b"n"))? {
    let (key, value) = row?;
}
```

## Run it

```bash
cargo test --release          # unit, scenario, crash, corruption and random tests
cargo run --release --bin lsm -- data   # a small shell: put, get, del, scan, fill, compact, stats
```

Other targets (see the `Makefile`): `make campaign` (random runs on a seed range), `make bench`,
`make mutations` (break the code on purpose and see which tests notice), `make report` (rebuild
`docs/index.html`). The demo is `scripts/make_demo_gif.py` (needs Pillow).

## Limits

- One process and one writer, no locking between processes, no background threads: flushes and
  compactions run inside the write that triggers them.
- Crashes are simulated by failing at named points. Power loss, which can drop data the operating system
  had not yet written, is not simulated.
- A bad record in the middle of the log also loses what follows it. It never invents data.
- No compression, no block cache, no snapshots across reopen. Unix only.
- Tests and code share one author and therefore assumptions.

## License

MIT
