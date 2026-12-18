#!/usr/bin/env python3
"""Breaks the engine on purpose, one change at a time, and records which tests notice.

A test suite that passes proves little unless it is known to fail when the code is wrong. Each
mutation below is a plausible mistake. The source is restored after each one.
Writes docs/mutations.csv. Standard library only; needs cargo.
"""
import csv
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

MUTATIONS = [
    ("tombstones dropped even when an older version may exist deeper", "src/db.rs",
     "let drop_tombstones = self.levels[out_level + 1..]",
     "let drop_tombstones = true; let _unused = self.levels[out_level + 1..]"),
    ("compaction lets the older table win a duplicate key", "src/db.rs",
     ".chain(&next)\n            .map(|t| Box::new(t.iter_from(b\"\")) as Source)",
     ".chain(&next)\n            .rev()\n            .map(|t| Box::new(t.iter_from(b\"\")) as Source)"),
    ("level 0 searched oldest table first", "src/db.rs",
     "for t in self.levels[0].iter().rev() {\n            if let Some(found) = t.get(key)? {",
     "for t in self.levels[0].iter() {\n            if let Some(found) = t.get(key)? {"),
    ("old log deleted before the manifest names the new table", "src/db.rs",
     "        let mut levels = self.levels.clone();\n        levels[0].push(table);",
     "        let _ = fs::remove_file(wal_path(&self.dir, self.wal_id));\n        let mut levels = self.levels.clone();\n        levels[0].push(table);"),
    ("log is not replayed on open", "src/db.rs",
     "for batch in replay.batches {",
     "for batch in replay.batches.into_iter().take(0) {"),
    ("data block checksum is not checked", "src/sstable.rs",
     "if crc32(body) != u32::from_le_bytes(tail.try_into().unwrap()) {",
     "if false && crc32(body) != u32::from_le_bytes(tail.try_into().unwrap()) {"),
    ("bloom filter sets fewer bits than it tests", "src/bloom.rs",
     "        for _ in 0..self.k {\n            let bit = x % nbits;\n            self.bits[(bit / 8) as usize] |=",
     "        for _ in 0..self.k.saturating_sub(1) {\n            let bit = x % nbits;\n            self.bits[(bit / 8) as usize] |="),
    ("log record accepted without its checksum matching", "src/wal.rs",
     "if crc32(payload) != crc {",
     "if false && crc32(payload) != crc {"),
    ("batch applied one operation per log record", "src/db.rs",
     "let wal_bytes = db.wal.append(&ops, &db.fp)?;\n            add(&db.counters.wal_bytes, wal_bytes);",
     "let mut wal_bytes = 0;\n            for op in &ops {\n                wal_bytes += db.wal.append(std::slice::from_ref(op), &db.fp)?;\n            }\n            add(&db.counters.wal_bytes, wal_bytes);"),
]

SUITES = [
    ("unit", ["cargo", "test", "--release", "--lib"]),
    ("basic", ["cargo", "test", "--release", "--test", "basic"]),
    ("crash", ["cargo", "test", "--release", "--test", "crash"]),
    ("corruption", ["cargo", "test", "--release", "--test", "corruption"]),
    ("model", ["cargo", "test", "--release", "--test", "model"]),
]


def run(cmd, env=None):
    import os
    e = dict(os.environ)
    e.update(env or {})
    return subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, env=e)


def main():
    out = []
    for name, rel, old, new in MUTATIONS:
        path = ROOT / rel
        original = path.read_text()
        if original.count(old) != 1:
            sys.exit(f"mutation not applicable ({original.count(old)} matches): {name}")
        path.write_text(original.replace(old, new))
        caught = []
        try:
            if run(["cargo", "build", "--release", "--lib"]).returncode != 0:
                sys.exit(f"mutation does not compile: {name}")
            for suite, cmd in SUITES:
                r = run(cmd, {"LSM_SEEDS": "20"})
                if r.returncode != 0:
                    caught.append(suite)
        finally:
            path.write_text(original)
        out.append({"mutation": name, "caught_by": " ".join(caught) or "NOTHING", "caught": "yes" if caught else "no"})
        print(f"{'caught ' if caught else 'MISSED '} {name}: {' '.join(caught)}", flush=True)
    run(["cargo", "build", "--release", "--lib"])
    with open(ROOT / "docs" / "mutations.csv", "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=["mutation", "caught", "caught_by"])
        w.writeheader()
        w.writerows(out)


if __name__ == "__main__":
    main()
