use crate::crc::crc32;
use crate::error::{corrupt, Error, Result};
use crate::failpoint::Failpoints;
use crate::memtable::Memtable;
use crate::merge::{Merge, Source};
use crate::sstable::{Table, TableBuilder};
use crate::stats::{add, Counters, Stats};
use crate::wal::{Op, Wal, MAX_KEY, MAX_VALUE};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Settings. The defaults suit a laptop; tests shrink them to force many flushes and compactions.
#[derive(Clone)]
pub struct Options {
    /// The memtable becomes a table once it holds about this many bytes.
    pub memtable_bytes: usize,
    /// Target size of a data block in a table.
    pub block_bytes: usize,
    /// Bloom filter size; 0 turns the filters off.
    pub bloom_bits_per_key: usize,
    /// Flush the log to disk before acknowledging every write.
    pub sync_writes: bool,
    /// Flush tables, the manifest and directory entries to disk when they are created. Turning
    /// this off is safe against a crash of the process but not against power loss.
    pub sync_files: bool,
    /// Compact level 0 into level 1 when it holds this many tables.
    pub l0_trigger: usize,
    /// Size limit of level 1; each deeper level may be `level_multiplier` times larger.
    pub level_base_bytes: u64,
    pub level_multiplier: u64,
    /// Compaction output is cut into tables of about this size.
    pub target_file_bytes: u64,
    pub max_levels: usize,
    /// Compact automatically after a flush. Tests turn this off to drive compaction by hand.
    pub auto_compact: bool,
    /// Failure injection for tests.
    pub failpoints: Option<Arc<Failpoints>>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            memtable_bytes: 4 << 20,
            block_bytes: 4096,
            bloom_bits_per_key: 10,
            sync_writes: false,
            sync_files: true,
            l0_trigger: 4,
            level_base_bytes: 16 << 20,
            level_multiplier: 10,
            target_file_bytes: 4 << 20,
            max_levels: 6,
            auto_compact: true,
            failpoints: None,
        }
    }
}

/// Several operations applied atomically.
#[derive(Default, Clone)]
pub struct WriteBatch {
    ops: Vec<Op>,
}

impl WriteBatch {
    pub fn new() -> WriteBatch {
        WriteBatch::default()
    }
    pub fn put(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> &mut Self {
        self.ops.push(Op::Put(key.into(), value.into()));
        self
    }
    pub fn delete(&mut self, key: impl Into<Vec<u8>>) -> &mut Self {
        self.ops.push(Op::Delete(key.into()));
        self
    }
    pub fn len(&self) -> usize {
        self.ops.len()
    }
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}

type Levels = Vec<Vec<Arc<Table>>>;

pub struct Db {
    dir: PathBuf,
    opts: Options,
    mem: Memtable,
    wal: Wal,
    wal_id: u64,
    next_id: u64,
    levels: Levels,
    cursors: Vec<Vec<u8>>,
    counters: Arc<Counters>,
    fp: Arc<Failpoints>,
    poisoned: bool,
}

fn wal_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id:06}.wal"))
}

fn table_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id:06}.sst"))
}

fn sync_dir(dir: &Path, enabled: bool) -> Result<()> {
    if enabled {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Writes the manifest in a new file and renames it over the old one, so it is replaced whole.
fn write_manifest(
    dir: &Path,
    next_id: u64,
    wal_id: u64,
    levels: &Levels,
    sync: bool,
    fp: &Failpoints,
) -> Result<()> {
    let mut text = format!("lsm-kv manifest v1\nnext_id {next_id}\nwal_id {wal_id}\n");
    for (level, tables) in levels.iter().enumerate() {
        for t in tables {
            text.push_str(&format!("table {level} {}\n", t.id));
        }
    }
    let crc = crc32(text.as_bytes());
    text.push_str(&format!("crc {crc:08x}\n"));
    let tmp = dir.join("MANIFEST.tmp");
    let mut f = File::create(&tmp)?;
    f.write_all(text.as_bytes())?;
    if sync {
        f.sync_all()?;
    }
    drop(f);
    fp.hit("manifest_tmp_written")?;
    fs::rename(&tmp, dir.join("MANIFEST"))?;
    sync_dir(dir, sync)
}

struct Manifest {
    next_id: u64,
    wal_id: u64,
    tables: Vec<(usize, u64)>,
}

fn read_manifest(path: &Path) -> Result<Manifest> {
    let text = fs::read_to_string(path)
        .map_err(|_| Error::Corruption("manifest is not readable text".into()))?;
    let Some(at) = text.rfind("crc ") else {
        return corrupt("manifest has no checksum");
    };
    let (body, tail) = text.split_at(at);
    let want = u32::from_str_radix(tail.trim_start_matches("crc ").trim(), 16)
        .map_err(|_| Error::Corruption("manifest checksum is not a number".into()))?;
    if crc32(body.as_bytes()) != want {
        return corrupt("manifest checksum mismatch");
    }
    let mut lines = body.lines();
    if lines.next() != Some("lsm-kv manifest v1") {
        return corrupt("unknown manifest version");
    }
    let (mut next_id, mut wal_id, mut tables) = (None, None, Vec::new());
    for line in lines {
        let parts: Vec<&str> = line.split(' ').collect();
        let num = |s: &str| {
            s.parse::<u64>()
                .map_err(|_| Error::Corruption(format!("bad manifest line: {line}")))
        };
        match parts.as_slice() {
            ["next_id", n] => next_id = Some(num(n)?),
            ["wal_id", n] => wal_id = Some(num(n)?),
            ["table", l, id] => tables.push((num(l)? as usize, num(id)?)),
            _ => return corrupt(format!("bad manifest line: {line}")),
        }
    }
    match (next_id, wal_id) {
        (Some(next_id), Some(wal_id)) => Ok(Manifest {
            next_id,
            wal_id,
            tables,
        }),
        _ => corrupt("manifest is missing fields"),
    }
}

fn check_key_value(key: &[u8], value: Option<&[u8]>) -> Result<()> {
    if key.len() > MAX_KEY {
        return Err(Error::Invalid(format!("key longer than {MAX_KEY} bytes")));
    }
    if value.is_some_and(|v| v.len() > MAX_VALUE) {
        return Err(Error::Invalid(format!(
            "value longer than {MAX_VALUE} bytes"
        )));
    }
    Ok(())
}

impl Db {
    pub fn open(dir: impl AsRef<Path>, mut opts: Options) -> Result<Db> {
        opts.l0_trigger = opts.l0_trigger.max(1);
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let counters = Arc::new(Counters::default());
        let fp = opts.failpoints.clone().unwrap_or_else(Failpoints::new);
        let manifest_path = dir.join("MANIFEST");
        let manifest = if manifest_path.exists() {
            read_manifest(&manifest_path)?
        } else {
            let m = Manifest {
                next_id: 2,
                wal_id: 1,
                tables: Vec::new(),
            };
            write_manifest(&dir, m.next_id, m.wal_id, &Vec::new(), opts.sync_files, &fp)?;
            m
        };

        let mut levels: Levels = vec![Vec::new(); opts.max_levels.max(2)];
        for &(level, id) in &manifest.tables {
            if level >= levels.len() {
                return corrupt(format!(
                    "table {id} is on level {level}, which this configuration does not have"
                ));
            }
            levels[level].push(Arc::new(Table::open(
                &table_path(&dir, id),
                id,
                counters.clone(),
            )?));
        }
        levels[0].sort_by_key(|t| t.id);
        for l in levels.iter_mut().skip(1) {
            l.sort_by(|a, b| a.min.cmp(&b.min));
            if l.windows(2).any(|w| w[0].max >= w[1].min) {
                return corrupt("tables overlap on a level that must not overlap");
            }
        }

        // Leftovers of a crash: tables the manifest does not list, logs it does not use.
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            let id = name.split('.').next().and_then(|s| s.parse::<u64>().ok());
            let stale = match (name.rsplit('.').next(), id) {
                (Some("sst"), Some(id)) => !manifest.tables.iter().any(|&(_, t)| t == id),
                (Some("wal"), Some(id)) => id != manifest.wal_id,
                _ => name == "MANIFEST.tmp",
            };
            if stale {
                fs::remove_file(&path)?;
            }
        }

        let mut mem = Memtable::new();
        let path = wal_path(&dir, manifest.wal_id);
        let wal = if path.exists() {
            let replay = Wal::read_all(&path)?;
            for batch in replay.batches {
                for op in batch {
                    match op {
                        Op::Put(k, v) => mem.set(k, Some(v)),
                        Op::Delete(k) => mem.set(k, None),
                    }
                }
            }
            Wal::reopen(&path, replay.valid_len, opts.sync_writes)?
        } else {
            let wal = Wal::create(&path, opts.sync_writes)?;
            sync_dir(&dir, opts.sync_files)?;
            wal
        };

        let max_levels = levels.len();
        let mut db = Db {
            dir,
            opts,
            mem,
            wal,
            wal_id: manifest.wal_id,
            next_id: manifest.next_id,
            levels,
            cursors: vec![Vec::new(); max_levels],
            counters,
            fp,
            poisoned: false,
        };
        if db.mem.bytes() >= db.opts.memtable_bytes {
            db.finish_write(|db| db.flush_inner())?;
        }
        Ok(db)
    }

    pub fn put(&mut self, key: impl AsRef<[u8]>, value: impl AsRef<[u8]>) -> Result<()> {
        let (k, v) = (key.as_ref(), value.as_ref());
        check_key_value(k, Some(v))?;
        self.apply(vec![Op::Put(k.to_vec(), v.to_vec())])
    }

    pub fn delete(&mut self, key: impl AsRef<[u8]>) -> Result<()> {
        check_key_value(key.as_ref(), None)?;
        self.apply(vec![Op::Delete(key.as_ref().to_vec())])
    }

    /// Applies the batch atomically: after a crash all of it is there or none of it.
    pub fn write(&mut self, batch: &WriteBatch) -> Result<()> {
        for op in &batch.ops {
            match op {
                Op::Put(k, v) => check_key_value(k, Some(v))?,
                Op::Delete(k) => check_key_value(k, None)?,
            }
        }
        if batch.is_empty() {
            return Ok(());
        }
        self.apply(batch.ops.clone())
    }

    fn apply(&mut self, ops: Vec<Op>) -> Result<()> {
        self.finish_write(|db| {
            let wal_bytes = db.wal.append(&ops, &db.fp)?;
            add(&db.counters.wal_bytes, wal_bytes);
            for op in ops {
                match op {
                    Op::Put(k, v) => {
                        add(&db.counters.user_bytes, (k.len() + v.len()) as u64);
                        db.mem.set(k, Some(v));
                    }
                    Op::Delete(k) => {
                        add(&db.counters.user_bytes, k.len() as u64);
                        db.mem.set(k, None);
                    }
                }
            }
            if db.mem.bytes() >= db.opts.memtable_bytes {
                db.flush_inner()?;
            }
            Ok(())
        })
    }

    /// Runs a state-changing step. A failure leaves memory and disk possibly out of step, so the
    /// store refuses everything afterwards and must be reopened (which replays the log).
    fn finish_write(&mut self, step: impl FnOnce(&mut Db) -> Result<()>) -> Result<()> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let result = step(self).and_then(|()| {
            if self.opts.auto_compact {
                self.compact_inner()
            } else {
                Ok(())
            }
        });
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }

    pub fn get(&self, key: impl AsRef<[u8]>) -> Result<Option<Vec<u8>>> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let key = key.as_ref();
        if let Some(v) = self.mem.get(key) {
            return Ok(v.clone());
        }
        for t in self.levels[0].iter().rev() {
            if let Some(found) = t.get(key)? {
                return Ok(found);
            }
        }
        for level in &self.levels[1..] {
            let i = level.partition_point(|t| t.max.as_slice() < key);
            if let Some(t) = level.get(i) {
                if let Some(found) = t.get(key)? {
                    return Ok(found);
                }
            }
        }
        Ok(None)
    }

    /// Live entries with `start <= key < end` (`None` = to the end), in key order. The scan sees
    /// the store as it was when the call was made.
    pub fn scan(&self, start: &[u8], end: Option<&[u8]>) -> Result<Scan> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let mut sources: Vec<Source> = Vec::new();
        sources.push(Box::new(
            self.mem.range_copy(start, end).into_iter().map(Ok),
        ));
        for t in self.levels[0].iter().rev() {
            if t.overlaps(start, end) {
                sources.push(Box::new(t.iter_from(start)));
            }
        }
        for level in &self.levels[1..] {
            for t in level {
                if t.overlaps(start, end) {
                    sources.push(Box::new(t.iter_from(start)));
                }
            }
        }
        Ok(Scan {
            merge: Merge::new(sources),
            end: end.map(<[u8]>::to_vec),
            done: false,
        })
    }

    /// Writes the memtable to a new level-0 table.
    pub fn flush(&mut self) -> Result<()> {
        self.finish_write(|db| db.flush_inner())
    }

    /// Compacts until no level is over its limit.
    pub fn compact(&mut self) -> Result<()> {
        self.finish_write(|db| db.compact_inner())
    }

    /// Pushes everything down to the deepest level (flushing first), so tombstones and old
    /// versions disappear.
    pub fn compact_all(&mut self) -> Result<()> {
        self.finish_write(|db| {
            db.flush_inner()?;
            let mut ordered = db.levels[0].clone();
            ordered.sort_by_key(|t| std::cmp::Reverse(t.id));
            for level in &db.levels[1..] {
                ordered.extend(level.iter().cloned());
            }
            if ordered.is_empty() {
                return Ok(());
            }
            let last = db.levels.len() - 1;
            db.run_merge(ordered, last)
        })
    }

    pub fn stats(&self) -> Stats {
        let levels = self
            .levels
            .iter()
            .map(|l| (l.len(), l.iter().map(|t| t.size).sum()))
            .collect();
        let mut stats = self.counters.snapshot(levels);
        stats.entries_on_disk = self.levels.iter().flatten().map(|t| t.entries).sum();
        stats
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn flush_inner(&mut self) -> Result<()> {
        if self.mem.is_empty() {
            return Ok(());
        }
        let new_wal_id = self.alloc_id();
        let table_id = self.alloc_id();
        let new_wal = Wal::create(&wal_path(&self.dir, new_wal_id), self.opts.sync_writes)?;

        let path = table_path(&self.dir, table_id);
        let mut builder =
            TableBuilder::create(&path, self.opts.block_bytes, self.opts.bloom_bits_per_key)?;
        for (k, v) in self.mem.iter() {
            builder.add(k, v.as_deref())?;
        }
        let info = builder.finish(self.opts.sync_files)?;
        self.fp.hit("flush_table_written")?;
        let table = Arc::new(Table::open(&path, table_id, self.counters.clone())?);

        let mut levels = self.levels.clone();
        levels[0].push(table);
        write_manifest(
            &self.dir,
            self.next_id,
            new_wal_id,
            &levels,
            self.opts.sync_files,
            &self.fp,
        )?;
        self.fp.hit("flush_manifest_written")?;

        let old_wal = wal_path(&self.dir, self.wal_id);
        self.wal = new_wal;
        self.wal_id = new_wal_id;
        self.levels = levels;
        self.mem = Memtable::new();
        let _ = fs::remove_file(old_wal);
        add(&self.counters.flushes, 1);
        add(&self.counters.flush_bytes, info.size);
        self.fp.hit("flush_old_log_removed")?;
        Ok(())
    }

    fn level_limit(&self, level: usize) -> u64 {
        self.opts.level_base_bytes * self.opts.level_multiplier.pow(level as u32 - 1)
    }

    fn overlapping(&self, level: usize, inputs: &[Arc<Table>]) -> Vec<Arc<Table>> {
        let (Some(lo), Some(hi)) = (
            inputs.iter().map(|t| &t.min).min(),
            inputs.iter().map(|t| &t.max).max(),
        ) else {
            return Vec::new();
        };
        self.levels[level]
            .iter()
            .filter(|t| t.max >= *lo && t.min <= *hi)
            .cloned()
            .collect()
    }

    fn compact_inner(&mut self) -> Result<()> {
        loop {
            let last = self.levels.len() - 1;
            let task = if self.levels[0].len() >= self.opts.l0_trigger {
                let inputs = self.levels[0].clone();
                Some((0, inputs))
            } else {
                (1..last)
                    .find(|&l| {
                        self.levels[l].iter().map(|t| t.size).sum::<u64>() > self.level_limit(l)
                    })
                    .map(|l| {
                        let cursor = &self.cursors[l];
                        let pick = self.levels[l]
                            .iter()
                            .find(|t| t.min > *cursor)
                            .unwrap_or(&self.levels[l][0])
                            .clone();
                        (l, vec![pick])
                    })
            };
            let Some((level, inputs)) = task else {
                return Ok(());
            };
            if let Some(t) = inputs.last() {
                self.cursors[level] = t.max.clone();
            }
            let next = self.overlapping(level + 1, &inputs);
            self.run_compaction(level, inputs, next)?;
        }
    }

    /// Merges `inputs` (from `level`) and `next` (from `level + 1`) into new tables on `level + 1`.
    fn run_compaction(
        &mut self,
        level: usize,
        inputs: Vec<Arc<Table>>,
        next: Vec<Arc<Table>>,
    ) -> Result<()> {
        let mut ordered = inputs;
        if level == 0 {
            // Level 0 tables overlap: the newest must come first.
            ordered.sort_by_key(|t| std::cmp::Reverse(t.id));
        }
        ordered.extend(next);
        self.run_merge(ordered, level + 1)
    }

    /// Merges tables into new ones on `out_level`. `ordered` runs from the newest data to the
    /// oldest: where a key is in several tables, the first one wins.
    fn run_merge(&mut self, ordered: Vec<Arc<Table>>, out_level: usize) -> Result<()> {
        let lo = ordered
            .iter()
            .map(|t| &t.min)
            .min()
            .cloned()
            .unwrap_or_default();
        let hi = ordered
            .iter()
            .map(|t| &t.max)
            .max()
            .cloned()
            .unwrap_or_default();
        // A tombstone may only be dropped if no deeper table could hold an older version.
        let drop_tombstones = self.levels[out_level + 1..]
            .iter()
            .all(|l| l.iter().all(|t| t.max < lo || t.min > hi));

        let sources: Vec<Source> = ordered
            .iter()
            .map(|t| Box::new(t.iter_from(b"")) as Source)
            .collect();
        let read_bytes: u64 = ordered.iter().map(|t| t.size).sum();

        let mut outputs: Vec<Arc<Table>> = Vec::new();
        let mut written = 0u64;
        let mut builder: Option<(TableBuilder, u64)> = None;
        for item in Merge::new(sources) {
            let (key, value) = item?;
            if value.is_none() && drop_tombstones {
                continue;
            }
            if builder.is_none() {
                let id = self.alloc_id();
                let b = TableBuilder::create(
                    &table_path(&self.dir, id),
                    self.opts.block_bytes,
                    self.opts.bloom_bits_per_key,
                )?;
                builder = Some((b, id));
            }
            let (b, _) = builder.as_mut().unwrap();
            b.add(&key, value.as_deref())?;
            if b.estimated_size() >= self.opts.target_file_bytes {
                let (b, id) = builder.take().unwrap();
                written += b.finish(self.opts.sync_files)?.size;
                outputs.push(Arc::new(Table::open(
                    &table_path(&self.dir, id),
                    id,
                    self.counters.clone(),
                )?));
            }
        }
        if let Some((b, id)) = builder.take() {
            written += b.finish(self.opts.sync_files)?.size;
            outputs.push(Arc::new(Table::open(
                &table_path(&self.dir, id),
                id,
                self.counters.clone(),
            )?));
        }
        self.fp.hit("compact_tables_written")?;

        let mut levels = self.levels.clone();
        for l in levels.iter_mut() {
            l.retain(|t| !ordered.iter().any(|g| g.id == t.id));
        }
        levels[out_level].extend(outputs);
        levels[out_level].sort_by(|a, b| a.min.cmp(&b.min));
        write_manifest(
            &self.dir,
            self.next_id,
            self.wal_id,
            &levels,
            self.opts.sync_files,
            &self.fp,
        )?;
        self.fp.hit("compact_manifest_written")?;

        self.levels = levels;
        for t in &ordered {
            let _ = fs::remove_file(&t.path);
        }
        add(&self.counters.compactions, 1);
        add(&self.counters.compaction_read, read_bytes);
        add(&self.counters.compaction_written, written);
        self.fp.hit("compact_inputs_removed")?;
        Ok(())
    }
}

/// An iterator over live key-value pairs. See [`Db::scan`].
pub struct Scan {
    merge: Merge,
    end: Option<Vec<u8>>,
    done: bool,
}

impl Iterator for Scan {
    type Item = Result<(Vec<u8>, Vec<u8>)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        loop {
            match self.merge.next() {
                None => {
                    self.done = true;
                    return None;
                }
                Some(Err(e)) => {
                    self.done = true;
                    return Some(Err(e));
                }
                Some(Ok((key, value))) => {
                    if self.end.as_ref().is_some_and(|e| key >= *e) {
                        self.done = true;
                        return None;
                    }
                    if let Some(v) = value {
                        return Some(Ok((key, v)));
                    }
                }
            }
        }
    }
}
