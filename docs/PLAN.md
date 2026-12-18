# Plan

A key-value store built on a log-structured merge tree (LSM tree), in Rust, with no dependencies.
Writes go to a write-ahead log and an in-memory table, then to sorted files on disk, which a
background-style compaction merges level by level. It is a study project, not a database to trust
with data.

## Constraints

- Standard library only. Unix only (reads use `pread`).
- One process, one writer. No locking between processes, no background threads.
- Durability is a setting: `sync_writes` makes every acknowledged write survive a crash.
- Every byte on disk is covered by a checksum. Corruption must produce an error, never a wrong answer.

## Phases

0. Repository, CI.
1. Checksum, bloom filter, write-ahead log, memtable.
2. Sorted table file format with block index and bloom filter.
3. The engine: flush, manifest, read path, merged scans.
4. Leveled compaction with tombstone dropping.
5. Tests: seeded model test against a `BTreeMap`, a crash at every failpoint of a fixed workload,
   a flipped byte at every position of a table file.
6. Benchmarks, written to a CSV and read by the report: bloom filter on and off, write amplification
   against the compaction settings, cost of syncing every write.
7. Command-line shell, demo animation and a report on GitHub Pages.

## What is measured and what is not

Crashes are simulated by failing at named points inside the engine (including a torn write of the
log). Power loss, which can drop data the operating system had not yet written, is not simulated.
