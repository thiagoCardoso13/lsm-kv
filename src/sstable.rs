//! Sorted table files: immutable, written once, read many times.
//!
//! ```text
//! data block*   entries, then crc32 of the entries
//! index block   first key, offset and length of every data block, then the largest key, then crc32
//! bloom block   the bloom filter, then crc32
//! footer        index offset and length, bloom offset and length, entry count, magic, crc32 (52 bytes)
//! ```
//!
//! An entry is `key length u32 | value length u32 | key | value`; a value length of `u32::MAX`
//! marks a tombstone. Every byte of the file is covered by a checksum.

use crate::bloom::{hash64, Bloom};
use crate::crc::crc32;
use crate::error::{corrupt, Error, Result};
use crate::stats::{add, Counters};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const TOMBSTONE: u32 = u32::MAX;
const MAGIC: u64 = 0x4c53_4d4b_5654_4231; // "LSMKVTB1"
const FOOTER_LEN: u64 = 52;

pub type Entry = (Vec<u8>, Option<Vec<u8>>);

#[derive(Debug, Clone)]
struct IndexEntry {
    first_key: Vec<u8>,
    offset: u64,
    len: u32,
}

/// What a finished table looks like from outside.
#[derive(Debug, Clone)]
pub struct TableInfo {
    pub size: u64,
}

pub struct TableBuilder {
    writer: BufWriter<File>,
    block: Vec<u8>,
    block_first: Option<Vec<u8>>,
    block_target: usize,
    bits_per_key: usize,
    index: Vec<IndexEntry>,
    hashes: Vec<u64>,
    offset: u64,
    entries: u64,
    last: Vec<u8>,
}

impl TableBuilder {
    pub fn create(path: &Path, block_target: usize, bits_per_key: usize) -> Result<TableBuilder> {
        let file = File::create(path)?;
        Ok(TableBuilder {
            writer: BufWriter::with_capacity(64 * 1024, file),
            block: Vec::new(),
            block_first: None,
            block_target: block_target.max(64),
            bits_per_key,
            index: Vec::new(),
            hashes: Vec::new(),
            offset: 0,
            entries: 0,
            last: Vec::new(),
        })
    }

    /// Adds the next entry. Keys must arrive in strictly increasing order.
    pub fn add(&mut self, key: &[u8], value: Option<&[u8]>) -> Result<()> {
        if self.entries > 0 && key <= self.last.as_slice() {
            return corrupt("table keys added out of order");
        }
        if self.block_first.is_none() {
            self.block_first = Some(key.to_vec());
        }
        self.block
            .extend_from_slice(&(key.len() as u32).to_le_bytes());
        match value {
            Some(v) => self
                .block
                .extend_from_slice(&(v.len() as u32).to_le_bytes()),
            None => self.block.extend_from_slice(&TOMBSTONE.to_le_bytes()),
        }
        self.block.extend_from_slice(key);
        if let Some(v) = value {
            self.block.extend_from_slice(v);
        }
        self.hashes.push(hash64(key));
        self.last.clear();
        self.last.extend_from_slice(key);
        self.entries += 1;
        if self.block.len() >= self.block_target {
            self.flush_block()?;
        }
        Ok(())
    }

    /// Bytes written so far plus the block being filled.
    pub fn estimated_size(&self) -> u64 {
        self.offset + self.block.len() as u64
    }

    fn write_checked(&mut self, mut bytes: Vec<u8>) -> Result<(u64, u32)> {
        bytes.extend_from_slice(&crc32(&bytes).to_le_bytes());
        let at = self.offset;
        self.writer.write_all(&bytes)?;
        self.offset += bytes.len() as u64;
        Ok((at, bytes.len() as u32))
    }

    fn flush_block(&mut self) -> Result<()> {
        if self.block.is_empty() {
            return Ok(());
        }
        let first = self
            .block_first
            .take()
            .expect("a block with entries has a first key");
        let block = std::mem::take(&mut self.block);
        let (offset, len) = self.write_checked(block)?;
        self.index.push(IndexEntry {
            first_key: first,
            offset,
            len,
        });
        Ok(())
    }

    pub fn finish(mut self, sync: bool) -> Result<TableInfo> {
        if self.entries == 0 {
            return Err(Error::Invalid("a table needs at least one entry".into()));
        }
        self.flush_block()?;
        let mut index = Vec::new();
        index.extend_from_slice(&(self.index.len() as u32).to_le_bytes());
        for e in &self.index {
            index.extend_from_slice(&(e.first_key.len() as u32).to_le_bytes());
            index.extend_from_slice(&e.first_key);
            index.extend_from_slice(&e.offset.to_le_bytes());
            index.extend_from_slice(&e.len.to_le_bytes());
        }
        index.extend_from_slice(&(self.last.len() as u32).to_le_bytes());
        index.extend_from_slice(&self.last);
        let (index_off, index_len) = self.write_checked(index)?;
        let bloom = Bloom::from_hashes(&self.hashes, self.bits_per_key).encode();
        let (bloom_off, bloom_len) = self.write_checked(bloom)?;

        let mut footer = Vec::with_capacity(FOOTER_LEN as usize);
        footer.extend_from_slice(&index_off.to_le_bytes());
        footer.extend_from_slice(&(index_len as u64).to_le_bytes());
        footer.extend_from_slice(&bloom_off.to_le_bytes());
        footer.extend_from_slice(&(bloom_len as u64).to_le_bytes());
        footer.extend_from_slice(&self.entries.to_le_bytes());
        footer.extend_from_slice(&MAGIC.to_le_bytes());
        footer.extend_from_slice(&crc32(&footer).to_le_bytes());
        self.writer.write_all(&footer)?;
        self.offset += footer.len() as u64;
        let file = self
            .writer
            .into_inner()
            .map_err(|e| Error::Io(e.into_error()))?;
        if sync {
            file.sync_all()?;
        }
        Ok(TableInfo { size: self.offset })
    }
}

/// A cursor over a byte slice that reports truncation as `None`.
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8)
            .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Checks the trailing checksum and returns the bytes before it.
fn verify<'a>(block: &'a [u8], what: &str) -> Result<&'a [u8]> {
    if block.len() < 4 {
        return corrupt(format!("{what} is too short"));
    }
    let (body, tail) = block.split_at(block.len() - 4);
    if crc32(body) != u32::from_le_bytes(tail.try_into().unwrap()) {
        return corrupt(format!("{what} checksum mismatch"));
    }
    Ok(body)
}

/// Parses the entries of a verified data block.
fn parse_block(body: &[u8]) -> Result<Vec<Entry>> {
    let mut c = Cursor(body);
    let mut out = Vec::new();
    while !c.is_empty() {
        let (Some(klen), Some(vlen)) = (c.u32(), c.u32()) else {
            return corrupt("truncated entry header");
        };
        let Some(key) = c.take(klen as usize) else {
            return corrupt("truncated key");
        };
        let value = if vlen == TOMBSTONE {
            None
        } else {
            match c.take(vlen as usize) {
                Some(v) => Some(v.to_vec()),
                None => return corrupt("truncated value"),
            }
        };
        out.push((key.to_vec(), value));
    }
    Ok(out)
}

pub struct Table {
    pub id: u64,
    pub path: PathBuf,
    file: File,
    index: Vec<IndexEntry>,
    bloom: Bloom,
    pub min: Vec<u8>,
    pub max: Vec<u8>,
    pub size: u64,
    pub entries: u64,
    counters: Arc<Counters>,
}

impl std::fmt::Debug for Table {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Table#{}", self.id)
    }
}

impl Table {
    pub(crate) fn open(path: &Path, id: u64, counters: Arc<Counters>) -> Result<Table> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        if size < FOOTER_LEN {
            return corrupt(format!("{} is too short to be a table", path.display()));
        }
        let mut footer = [0u8; FOOTER_LEN as usize];
        file.read_exact_at(&mut footer, size - FOOTER_LEN)?;
        let body = verify(&footer, "footer")?;
        let mut c = Cursor(body);
        let (index_off, index_len, bloom_off, bloom_len, entries, magic) = (
            c.u64().unwrap(),
            c.u64().unwrap(),
            c.u64().unwrap(),
            c.u64().unwrap(),
            c.u64().unwrap(),
            c.u64().unwrap(),
        );
        if magic != MAGIC {
            return corrupt("bad table magic");
        }
        let limit = size - FOOTER_LEN;
        let fits =
            |off: u64, len: u64| len >= 4 && off.checked_add(len).is_some_and(|e| e <= limit);
        if !fits(index_off, index_len) || !fits(bloom_off, bloom_len) {
            return corrupt("footer points outside the file");
        }
        let mut raw = vec![0u8; index_len as usize];
        file.read_exact_at(&mut raw, index_off)?;
        let body = verify(&raw, "index block")?;
        let mut c = Cursor(body);
        let bad = || Error::Corruption("malformed index block".into());
        let count = c.u32().ok_or_else(bad)? as usize;
        let mut index = Vec::with_capacity(count.min(1 << 20));
        for _ in 0..count {
            let klen = c.u32().ok_or_else(bad)? as usize;
            let first_key = c.take(klen).ok_or_else(bad)?.to_vec();
            let offset = c.u64().ok_or_else(bad)?;
            let len = c.u32().ok_or_else(bad)?;
            if !fits(offset, len as u64) || offset + len as u64 > index_off.min(bloom_off) {
                return corrupt("index entry points outside the data blocks");
            }
            index.push(IndexEntry {
                first_key,
                offset,
                len,
            });
        }
        let mlen = c.u32().ok_or_else(bad)? as usize;
        let max = c.take(mlen).ok_or_else(bad)?.to_vec();
        if !c.is_empty() || index.is_empty() {
            return Err(bad());
        }
        let mut raw = vec![0u8; bloom_len as usize];
        file.read_exact_at(&mut raw, bloom_off)?;
        let bloom = Bloom::decode(verify(&raw, "bloom block")?)?;
        let min = index[0].first_key.clone();
        Ok(Table {
            id,
            path: path.to_path_buf(),
            file,
            index,
            bloom,
            min,
            max,
            size,
            entries,
            counters,
        })
    }

    fn read_block(&self, i: usize) -> Result<Vec<u8>> {
        let e = &self.index[i];
        let mut raw = vec![0u8; e.len as usize];
        self.file.read_exact_at(&mut raw, e.offset)?;
        add(&self.counters.block_reads, 1);
        let body_len = verify(&raw, "data block")?.len();
        raw.truncate(body_len);
        Ok(raw)
    }

    /// `None`: the key is not in this table. `Some(None)`: it was deleted. `Some(Some(v))`: found.
    pub fn get(&self, key: &[u8]) -> Result<Option<Option<Vec<u8>>>> {
        if key < self.min.as_slice() || key > self.max.as_slice() {
            return Ok(None);
        }
        add(&self.counters.bloom_checks, 1);
        if !self.bloom.may_contain(key) {
            add(&self.counters.bloom_skips, 1);
            return Ok(None);
        }
        let i = self
            .index
            .partition_point(|e| e.first_key.as_slice() <= key)
            - 1;
        let body = self.read_block(i)?;
        let mut c = Cursor(&body);
        while !c.is_empty() {
            let (Some(klen), Some(vlen)) = (c.u32(), c.u32()) else {
                return corrupt("truncated entry header");
            };
            let Some(k) = c.take(klen as usize) else {
                return corrupt("truncated key");
            };
            let value = if vlen == TOMBSTONE {
                None
            } else {
                match c.take(vlen as usize) {
                    Some(v) => Some(v),
                    None => return corrupt("truncated value"),
                }
            };
            match k.cmp(key) {
                std::cmp::Ordering::Equal => return Ok(Some(value.map(<[u8]>::to_vec))),
                std::cmp::Ordering::Greater => break,
                std::cmp::Ordering::Less => {}
            }
        }
        Ok(None)
    }

    pub fn overlaps(&self, start: &[u8], end: Option<&[u8]>) -> bool {
        self.max.as_slice() >= start && end.is_none_or(|e| self.min.as_slice() < e)
    }

    /// Reads every entry in order, starting at the first key `>= start`.
    pub fn iter_from(self: &Arc<Self>, start: &[u8]) -> TableIter {
        let block = self
            .index
            .partition_point(|e| e.first_key.as_slice() <= start)
            .saturating_sub(1);
        TableIter {
            table: self.clone(),
            block,
            start: start.to_vec(),
            pending: Vec::new().into_iter(),
            failed: false,
        }
    }
}

pub struct TableIter {
    table: Arc<Table>,
    block: usize,
    start: Vec<u8>,
    pending: std::vec::IntoIter<Entry>,
    failed: bool,
}

impl Iterator for TableIter {
    type Item = Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        loop {
            if let Some(entry) = self.pending.next() {
                return Some(Ok(entry));
            }
            if self.block >= self.table.index.len() {
                return None;
            }
            let parsed = self
                .table
                .read_block(self.block)
                .and_then(|b| parse_block(&b));
            self.block += 1;
            match parsed {
                Ok(entries) => {
                    let start = std::mem::take(&mut self.start);
                    let skip = entries.partition_point(|(k, _)| k.as_slice() < start.as_slice());
                    self.pending = entries
                        .into_iter()
                        .skip(skip)
                        .collect::<Vec<_>>()
                        .into_iter();
                }
                Err(e) => {
                    self.failed = true;
                    return Some(Err(e));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestDir;

    fn build(path: &Path, n: usize, block: usize, bits: usize) -> Vec<Entry> {
        let mut b = TableBuilder::create(path, block, bits).unwrap();
        let mut expected = Vec::new();
        for i in 0..n {
            let key = format!("key-{i:06}").into_bytes();
            let value = if i % 7 == 3 {
                None
            } else {
                Some(vec![(i % 251) as u8; i % 40])
            };
            b.add(&key, value.as_deref()).unwrap();
            expected.push((key, value));
        }
        b.finish(false).unwrap();
        expected
    }

    #[test]
    fn get_finds_every_entry_and_tombstone() {
        let dir = TestDir::new("sst-get");
        let path = dir.path().join("t.sst");
        let expected = build(&path, 2000, 256, 10);
        let t = Table::open(&path, 1, Arc::default()).unwrap();
        assert_eq!(t.entries, 2000);
        for (k, v) in &expected {
            assert_eq!(
                t.get(k).unwrap(),
                Some(v.clone()),
                "{:?}",
                String::from_utf8_lossy(k)
            );
        }
        assert_eq!(t.get(b"key-000000a").unwrap(), None);
        assert_eq!(t.get(b"aaa").unwrap(), None);
        assert_eq!(t.get(b"zzz").unwrap(), None);
    }

    #[test]
    fn iteration_from_any_key_matches_the_data() {
        let dir = TestDir::new("sst-iter");
        let path = dir.path().join("t.sst");
        let expected = build(&path, 500, 200, 10);
        let t = Arc::new(Table::open(&path, 1, Arc::default()).unwrap());
        let all: Vec<Entry> = t.iter_from(b"").map(Result::unwrap).collect();
        assert_eq!(all, expected);
        for from in [0usize, 1, 77, 250, 499] {
            let start = &expected[from].0;
            let got: Vec<Entry> = t.iter_from(start).map(Result::unwrap).collect();
            assert_eq!(got, expected[from..].to_vec());
        }
        let got: Vec<Entry> = t.iter_from(b"key-000100x").map(Result::unwrap).collect();
        assert_eq!(got, expected[101..].to_vec());
        assert_eq!(t.iter_from(b"zzz").count(), 0);
    }

    #[test]
    fn out_of_order_keys_are_refused() {
        let dir = TestDir::new("sst-order");
        let mut b = TableBuilder::create(&dir.path().join("t.sst"), 256, 10).unwrap();
        b.add(b"b", Some(b"1")).unwrap();
        assert!(b.add(b"a", Some(b"1")).is_err());
        assert!(b.add(b"b", Some(b"1")).is_err());
    }

    #[test]
    fn any_flipped_byte_is_caught_or_harmless() {
        let dir = TestDir::new("sst-flip");
        let path = dir.path().join("t.sst");
        let expected = build(&path, 120, 128, 10);
        let good = std::fs::read(&path).unwrap();
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0x01;
            let p = dir.path().join("bad.sst");
            std::fs::write(&p, &bad).unwrap();
            let outcome = Table::open(&p, 1, Arc::default()).and_then(|t| {
                let t = Arc::new(t);
                let all = t.iter_from(b"").collect::<Result<Vec<_>>>()?;
                for (k, v) in &expected {
                    assert_eq!(
                        t.get(k)?,
                        Some(v.clone()),
                        "byte {i} changed a lookup silently"
                    );
                }
                Ok(all)
            });
            if let Ok(all) = outcome {
                assert_eq!(all, expected, "byte {i} changed the answer silently");
            }
        }
    }
}
