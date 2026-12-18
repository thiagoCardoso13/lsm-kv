//! Runs the seeded random campaign over a range of seeds, on all cores, and prints one CSV row.
//!
//! `cargo run --release --example campaign -- <first seed> <count> [steps]`

use lsm_kv::campaign::{run_seed, Summary};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

fn main() {
    let args: Vec<u64> = std::env::args()
        .skip(1)
        .filter_map(|a| a.parse().ok())
        .collect();
    let start = args.first().copied().unwrap_or(0);
    let count = args.get(1).copied().unwrap_or(100);
    let steps = args.get(2).copied().unwrap_or(400) as usize;
    let next = AtomicU64::new(0);
    let total = Mutex::new(Summary::default());
    let failed = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= count {
                    break;
                }
                let seed = start + i;
                match run_seed(seed, steps) {
                    Ok(s) => total.lock().unwrap().add(&s),
                    Err(e) => {
                        eprintln!("{e}");
                        failed.lock().unwrap().push(seed);
                    }
                }
            });
        }
    });
    let total = total.into_inner().unwrap();
    let failed = failed.into_inner().unwrap();
    println!("first_seed,seeds,steps_per_seed,operations,crashes,reopens,flushes,full_compactions,full_checks,seeds_failed");
    println!(
        "{start},{count},{steps},{},{},{},{},{},{},{}",
        total.steps,
        total.crashes,
        total.reopens,
        total.flushes,
        total.compactions,
        total.checks,
        failed.len()
    );
    if !failed.is_empty() {
        std::process::exit(1);
    }
}
