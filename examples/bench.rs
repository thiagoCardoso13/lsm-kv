//! Measurements for the report. Prints CSV: experiment,setting,metric,value.
//!
//! `cargo run --release --example bench > docs/bench.csv`. Takes a few minutes. Numbers depend
//! on the machine and the disk; the interesting part is the comparison inside each experiment.

use lsm_kv::testutil::TestDir;
use lsm_kv::{Db, Options};
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn row(experiment: &str, setting: &str, metric: &str, value: f64) {
    println!("{experiment},{setting},{metric},{value:.3}");
}

fn key(i: u64) -> String {
    format!("user:{i:010}")
}

fn value() -> Vec<u8> {
    vec![b'v'; 100]
}

fn base() -> Options {
    Options {
        memtable_bytes: 1 << 20,
        level_base_bytes: 8 << 20,
        target_file_bytes: 2 << 20,
        sync_files: false,
        ..Options::default()
    }
}

/// Lookups of present and absent keys, with and without bloom filters.
fn bloom() {
    const N: u64 = 200_000;
    const LOOKUPS: u64 = 100_000;
    for bits in [0usize, 10] {
        let dir = TestDir::new("bench-bloom");
        let mut opts = base();
        opts.bloom_bits_per_key = bits;
        let mut db = Db::open(dir.path(), opts).unwrap();
        // Every even number below 2N, in scrambled order: present keys are even, absent ones odd.
        for i in 0..N {
            db.put(key((i * 2_654_435_761 % N) * 2), value()).unwrap();
        }
        db.flush().unwrap();
        let label = if bits == 0 { "off" } else { "10 bits per key" };
        for (name, odd) in [("absent keys", 1u64), ("present keys", 0)] {
            let mut rng = Rng(99);
            let before = db.stats().block_reads;
            let t = Instant::now();
            let mut found = 0u64;
            for _ in 0..LOOKUPS {
                let k = if odd == 1 {
                    rng.next() % (N * 4) * 2 + 1
                } else {
                    rng.next() % (N * 4) * 2
                };
                if db.get(key(k)).unwrap().is_some() {
                    found += 1;
                }
            }
            let secs = t.elapsed().as_secs_f64();
            let reads = db.stats().block_reads - before;
            let _ = found;
            row(
                "bloom",
                label,
                &format!("{name}: lookups per second"),
                LOOKUPS as f64 / secs,
            );
            row(
                "bloom",
                label,
                &format!("{name}: blocks read per lookup"),
                reads as f64 / LOOKUPS as f64,
            );
        }
        let s = db.stats();
        row(
            "bloom",
            label,
            "tables",
            s.levels.iter().map(|l| l.0).sum::<usize>() as f64,
        );
    }
}

/// How much is written to disk for each byte the caller writes, for several settings.
fn amplification() {
    const WRITES: u64 = 400_000;
    for (l0, base_mb, mult) in [
        (4usize, 2u64, 2u64),
        (4, 2, 4),
        (4, 2, 10),
        (4, 8, 10),
        (2, 2, 10),
        (8, 2, 10),
    ] {
        let dir = TestDir::new("bench-wa");
        let mut opts = base();
        opts.l0_trigger = l0;
        opts.level_multiplier = mult;
        opts.level_base_bytes = base_mb << 20;
        let mut db = Db::open(dir.path(), opts).unwrap();
        let mut rng = Rng(5);
        let t = Instant::now();
        for _ in 0..WRITES {
            db.put(key(rng.next() % 150_000), value()).unwrap();
        }
        let secs = t.elapsed().as_secs_f64();
        let s = db.stats();
        let setting = format!("L0 trigger {l0} / level 1 {base_mb} MB / growth x{mult}");
        row(
            "amplification",
            &setting,
            "write amplification",
            s.write_amplification(),
        );
        row(
            "amplification",
            &setting,
            "writes per second",
            WRITES as f64 / secs,
        );
        row(
            "amplification",
            &setting,
            "compactions",
            s.compactions as f64,
        );
        row(
            "amplification",
            &setting,
            "tables at the end",
            s.levels.iter().map(|l| l.0).sum::<usize>() as f64,
        );
        row(
            "amplification",
            &setting,
            "tables on level 0 at the end",
            s.levels[0].0 as f64,
        );
    }
}

/// The price of making every write durable.
fn sync() {
    for (sync, n) in [(false, 20_000u64), (true, 300)] {
        let dir = TestDir::new("bench-sync");
        let mut opts = base();
        opts.sync_writes = sync;
        let mut db = Db::open(dir.path(), opts).unwrap();
        let t = Instant::now();
        for i in 0..n {
            db.put(key(i), value()).unwrap();
        }
        let secs = t.elapsed().as_secs_f64();
        let label = if sync {
            "every write synced"
        } else {
            "log not synced"
        };
        row("durability", label, "writes per second", n as f64 / secs);
    }
}

/// Write order and scans.
fn fill_and_scan() {
    const N: u64 = 300_000;
    for (label, random) in [("sequential keys", false), ("random keys", true)] {
        let dir = TestDir::new("bench-fill");
        let mut db = Db::open(dir.path(), base()).unwrap();
        let mut rng = Rng(11);
        let t = Instant::now();
        for i in 0..N {
            let k = if random { rng.next() % 10_000_000 } else { i };
            db.put(key(k), value()).unwrap();
        }
        row(
            "writes",
            label,
            "writes per second",
            N as f64 / t.elapsed().as_secs_f64(),
        );
        row(
            "writes",
            label,
            "write amplification",
            db.stats().write_amplification(),
        );
        let t = Instant::now();
        let rows = db.scan(b"", None).unwrap().fold(0u64, |n, r| {
            r.unwrap();
            n + 1
        });
        row(
            "scan",
            label,
            "entries per second",
            rows as f64 / t.elapsed().as_secs_f64(),
        );
    }
}

/// Latency of lookups once the store has several levels.
fn latency() {
    const N: u64 = 300_000;
    let dir = TestDir::new("bench-lat");
    let mut db = Db::open(dir.path(), base()).unwrap();
    let mut rng = Rng(3);
    let mut writes = Vec::new();
    for _ in 0..N {
        let k = key(rng.next() % 200_000);
        let t = Instant::now();
        db.put(k, value()).unwrap();
        writes.push(t.elapsed().as_nanos() as f64 / 1000.0);
    }
    writes.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let wpct = |p: f64| writes[((writes.len() - 1) as f64 * p) as usize];
    row("latency", "random writes", "median microseconds", wpct(0.5));
    row(
        "latency",
        "random writes",
        "99th percentile microseconds",
        wpct(0.99),
    );
    row(
        "latency",
        "random writes",
        "99.9th percentile microseconds",
        wpct(0.999),
    );
    row(
        "latency",
        "random writes",
        "slowest microseconds",
        *writes.last().unwrap(),
    );
    let mut times = Vec::new();
    for _ in 0..50_000 {
        let k = key(rng.next() % 200_000);
        let t = Instant::now();
        let _ = db.get(&k).unwrap();
        times.push(t.elapsed().as_nanos() as f64 / 1000.0);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pct = |p: f64| times[((times.len() - 1) as f64 * p) as usize];
    row("latency", "random reads", "median microseconds", pct(0.5));
    row(
        "latency",
        "random reads",
        "99th percentile microseconds",
        pct(0.99),
    );
    row(
        "latency",
        "random reads",
        "99.9th percentile microseconds",
        pct(0.999),
    );
    row(
        "latency",
        "random reads",
        "levels in use",
        db.stats().levels.iter().filter(|l| l.0 > 0).count() as f64,
    );
}

fn main() {
    println!("experiment,setting,metric,value");
    bloom();
    amplification();
    sync();
    fill_and_scan();
    latency();
}
