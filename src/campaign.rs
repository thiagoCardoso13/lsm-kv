//! A seeded random test against a plain `BTreeMap`, with crashes injected on the way.
//! Used by the test suite and by `examples/campaign.rs`; not part of the public interface.

use crate::error::Error;
use crate::failpoint::Failpoints;
use crate::testutil::TestDir;
use crate::{Db, Options, WriteBatch};
use std::collections::BTreeMap;
use std::sync::Arc;

type Model = BTreeMap<Vec<u8>, Vec<u8>>;

#[derive(Debug, Default, Clone)]
pub struct Summary {
    pub steps: u64,
    pub reopens: u64,
    pub crashes: u64,
    pub flushes: u64,
    pub compactions: u64,
    pub checks: u64,
}

impl Summary {
    pub fn add(&mut self, other: &Summary) {
        self.steps += other.steps;
        self.reopens += other.reopens;
        self.crashes += other.crashes;
        self.flushes += other.flushes;
        self.compactions += other.compactions;
        self.checks += other.checks;
    }
}

/// Tiny sizes, so a few hundred operations cause many flushes and compactions on several levels.
pub fn small_options(fp: Arc<Failpoints>) -> Options {
    Options {
        memtable_bytes: 2048,
        block_bytes: 256,
        bloom_bits_per_key: 10,
        sync_writes: false,
        sync_files: false,
        l0_trigger: 3,
        level_base_bytes: 6000,
        level_multiplier: 4,
        target_file_bytes: 2000,
        max_levels: 4,
        auto_compact: true,
        failpoints: Some(fp),
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const KEYS: u64 = 160;

#[derive(Clone, Debug)]
enum Step {
    Put(Vec<u8>, Vec<u8>),
    Delete(Vec<u8>),
    Batch(Vec<(Vec<u8>, Option<Vec<u8>>)>),
    Flush,
    CompactAll,
}

fn apply_to_model(model: &mut Model, step: &Step) {
    match step {
        Step::Put(k, v) => {
            model.insert(k.clone(), v.clone());
        }
        Step::Delete(k) => {
            model.remove(k);
        }
        Step::Batch(ops) => {
            for (k, v) in ops {
                match v {
                    Some(v) => model.insert(k.clone(), v.clone()),
                    None => model.remove(k),
                };
            }
        }
        Step::Flush | Step::CompactAll => {}
    }
}

fn apply_to_db(db: &mut Db, step: &Step) -> crate::Result<()> {
    match step {
        Step::Put(k, v) => db.put(k, v),
        Step::Delete(k) => db.delete(k),
        Step::Batch(ops) => {
            let mut b = WriteBatch::new();
            for (k, v) in ops {
                match v {
                    Some(v) => b.put(k.clone(), v.clone()),
                    None => b.delete(k.clone()),
                };
            }
            db.write(&b)
        }
        Step::Flush => db.flush(),
        Step::CompactAll => db.compact_all(),
    }
}

struct Gen {
    rng: Rng,
    version: u64,
}

impl Gen {
    fn key(&mut self) -> Vec<u8> {
        format!("key{:03}", self.rng.below(KEYS)).into_bytes()
    }

    fn value(&mut self) -> Vec<u8> {
        self.version += 1;
        let pad = self.rng.below(90) as usize;
        let mut v = format!("v{}-", self.version).into_bytes();
        v.extend(std::iter::repeat_n(b'x', pad));
        v
    }

    fn write_step(&mut self) -> Step {
        match self.rng.below(100) {
            0..=59 => Step::Put(self.key(), self.value()),
            60..=79 => Step::Delete(self.key()),
            80..=91 => {
                let n = 2 + self.rng.below(5);
                let ops = (0..n)
                    .map(|_| {
                        let k = self.key();
                        if self.rng.below(4) == 0 {
                            (k, None)
                        } else {
                            (k, Some(self.value()))
                        }
                    })
                    .collect();
                Step::Batch(ops)
            }
            92..=96 => Step::Flush,
            _ => Step::CompactAll,
        }
    }
}

fn dump(db: &Db) -> Result<Model, String> {
    db.scan(b"", None)
        .map_err(|e| e.to_string())?
        .collect::<crate::Result<Vec<_>>>()
        .map(|v| v.into_iter().collect())
        .map_err(|e| e.to_string())
}

fn show(m: &Model) -> String {
    format!("{} keys", m.len())
}

/// Compares everything the store can answer with the model.
fn check(db: &Db, model: &Model, g: &mut Gen, sum: &mut Summary) -> Result<(), String> {
    sum.checks += 1;
    let all = dump(db)?;
    if &all != model {
        let first = all.iter().zip(model.iter()).find(|(a, b)| a != b);
        return Err(format!(
            "full scan differs: store {} vs model {}; first difference {:?}",
            show(&all),
            show(model),
            first
        ));
    }
    for i in 0..KEYS {
        let k = format!("key{i:03}").into_bytes();
        let got = db.get(&k).map_err(|e| e.to_string())?;
        if got.as_ref() != model.get(&k) {
            return Err(format!(
                "get({}) = {:?}, model has {:?}",
                String::from_utf8_lossy(&k),
                got,
                model.get(&k)
            ));
        }
    }
    if db.get(b"nope").map_err(|e| e.to_string())?.is_some() {
        return Err("a key that was never written was found".into());
    }
    for _ in 0..3 {
        let (a, b) = (g.key(), g.key());
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let got: Vec<_> = db
            .scan(&lo, Some(&hi))
            .map_err(|e| e.to_string())?
            .collect::<crate::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?;
        let want: Vec<_> = model
            .range(lo.clone()..hi.clone())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if got != want {
            return Err(format!(
                "range scan {:?}..{:?} differs",
                String::from_utf8_lossy(&lo),
                String::from_utf8_lossy(&hi)
            ));
        }
    }
    Ok(())
}

/// One seeded run of `steps` operations. Returns what happened, or a description of the first
/// disagreement with the model.
pub fn run_seed(seed: u64, steps: usize) -> Result<Summary, String> {
    let dir = TestDir::new(&format!("campaign-{seed}"));
    let fp = Failpoints::new();
    let mut g = Gen {
        rng: Rng(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0xABCD),
        version: 0,
    };
    let mut db = Db::open(dir.path(), small_options(fp.clone()))
        .map_err(|e| format!("seed {seed}: open: {e}"))?;
    let mut model = Model::new();
    let mut sum = Summary::default();
    let fail = |step: usize, msg: String| format!("seed {seed}, step {step}: {msg}");

    for i in 0..steps {
        sum.steps += 1;
        match g.rng.below(100) {
            0..=69 => {
                let step = g.write_step();
                match &step {
                    Step::Flush => sum.flushes += 1,
                    Step::CompactAll => sum.compactions += 1,
                    _ => {}
                }
                apply_to_db(&mut db, &step)
                    .map_err(|e| fail(i, format!("{step:?} failed: {e}")))?;
                apply_to_model(&mut model, &step);
            }
            70..=84 => {
                let k = g.key();
                let got = db.get(&k).map_err(|e| fail(i, e.to_string()))?;
                if got.as_ref() != model.get(&k) {
                    return Err(fail(
                        i,
                        format!(
                            "get({}) = {:?}, model {:?}",
                            String::from_utf8_lossy(&k),
                            got,
                            model.get(&k)
                        ),
                    ));
                }
            }
            85..=89 => check(&db, &model, &mut g, &mut sum).map_err(|m| fail(i, m))?,
            90..=93 => {
                drop(db);
                sum.reopens += 1;
                db = Db::open(dir.path(), small_options(fp.clone()))
                    .map_err(|e| fail(i, format!("reopen: {e}")))?;
                check(&db, &model, &mut g, &mut sum)
                    .map_err(|m| fail(i, format!("after reopen: {m}")))?;
            }
            _ => {
                // Crash somewhere in the next few operations.
                fp.arm(1 + g.rng.below(25) as i64, g.rng.below(1001));
                let mut pending = None;
                for _ in 0..30 {
                    let step = g.write_step();
                    match apply_to_db(&mut db, &step) {
                        Ok(()) => apply_to_model(&mut model, &step),
                        Err(Error::Injected(_)) => {
                            pending = Some(step);
                            break;
                        }
                        Err(e) => return Err(fail(i, format!("unexpected error {e}"))),
                    }
                }
                fp.disarm();
                if let Some(step) = pending {
                    sum.crashes += 1;
                    if !matches!(db.get(b"k"), Err(Error::Poisoned))
                        || !matches!(db.put("a", "b"), Err(Error::Poisoned))
                    {
                        return Err(fail(
                            i,
                            "the store kept working after a failed write".into(),
                        ));
                    }
                    drop(db);
                    db = Db::open(dir.path(), small_options(fp.clone()))
                        .map_err(|e| fail(i, format!("open after crash: {e}")))?;
                    let state = dump(&db).map_err(|m| fail(i, m))?;
                    if state != model {
                        // The interrupted write may have reached the log in full: then all of it
                        // is there. Anything in between is a bug.
                        let mut with = model.clone();
                        apply_to_model(&mut with, &step);
                        if state != with {
                            return Err(fail(i, format!("after a crash during {step:?} the state is neither the old nor the new one")));
                        }
                        model = with;
                    }
                    check(&db, &model, &mut g, &mut sum)
                        .map_err(|m| fail(i, format!("after crash: {m}")))?;
                }
            }
        }
    }
    check(&db, &model, &mut g, &mut sum).map_err(|m| fail(steps, m))?;
    drop(db);
    let db = Db::open(dir.path(), small_options(fp))
        .map_err(|e| fail(steps, format!("final reopen: {e}")))?;
    check(&db, &model, &mut g, &mut sum).map_err(|m| fail(steps, format!("final reopen: {m}")))?;
    Ok(sum)
}
