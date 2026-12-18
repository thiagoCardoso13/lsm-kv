//! Random operations, reopens and crashes against a `BTreeMap` that serves as the reference.
//!
//! `LSM_SEEDS` and `LSM_SEED_START` choose the seeds (100 from 0 by default).

use lsm_kv::campaign::{run_seed, Summary};

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
fn random_workloads_agree_with_a_btreemap() {
    let (start, count, steps) = (
        env("LSM_SEED_START", 0),
        env("LSM_SEEDS", 100),
        env("LSM_STEPS", 400) as usize,
    );
    let mut total = Summary::default();
    let mut failures = Vec::new();
    for seed in start..start + count {
        match run_seed(seed, steps) {
            Ok(s) => total.add(&s),
            Err(e) => failures.push(e),
        }
    }
    println!("{total:?}");
    assert!(
        failures.is_empty(),
        "{} of {count} seeds failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(
        total.crashes > count,
        "the campaign barely crashed anything: {total:?}"
    );
    assert!(total.compactions > 0 && total.reopens > 0);
}
