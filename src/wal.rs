//! The write-ahead log. One record is one batch of operations, so a batch is atomic: after a crash
//! either all of it is replayed or none of it.
//!
//! Record: `crc32(payload) u32 | payload length u32 | payload`, little endian.
//! Payload: operations, each `1 | key length u32 | key | value length u32 | value` (put)
//! or `2 | key length u32 | key` (delete).

use crate::crc::crc32;
use crate::error::Result;
use crate::failpoint::Failpoints;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

pub const MAX_KEY: usize = 64 * 1024;
pub const MAX_VALUE: usize = 64 * 1024 * 1024;
const HEADER: usize = 8;
const MAX_RECORD: usize = 1 << 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Put(Vec<u8>, Vec<u8>),
    Delete(Vec<u8>),
}

pub fn encode_batch(ops: &[Op]) -> Vec<u8> {
    let mut out = Vec::new();
    for op in ops {
        match op {
            Op::Put(k, v) => {
                out.push(1);
                out.extend_from_slice(&(k.len() as u32).to_le_bytes());
                out.extend_from_slice(k);
                out.extend_from_slice(&(v.len() as u32).to_le_bytes());
                out.extend_from_slice(v);
            }
            Op::Delete(k) => {
                out.push(2);
                out.extend_from_slice(&(k.len() as u32).to_le_bytes());
                out.extend_from_slice(k);
            }
        }
    }
    out
}

fn take<'a>(buf: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if buf.len() < n {
        return None;
    }
    let (head, tail) = buf.split_at(n);
    *buf = tail;
    Some(head)
}

fn take_u32(buf: &mut &[u8]) -> Option<usize> {
    take(buf, 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize)
}

pub fn decode_batch(mut buf: &[u8]) -> Option<Vec<Op>> {
    let mut ops = Vec::new();
    while !buf.is_empty() {
        let tag = take(&mut buf, 1)?[0];
        let klen = take_u32(&mut buf)?;
        let key = take(&mut buf, klen)?.to_vec();
        match tag {
            1 => {
                let vlen = take_u32(&mut buf)?;
                let value = take(&mut buf, vlen)?.to_vec();
                ops.push(Op::Put(key, value));
            }
            2 => ops.push(Op::Delete(key)),
            _ => return None,
        }
    }
    if ops.is_empty() {
        None
    } else {
        Some(ops)
    }
}

pub struct Wal {
    file: File,
    sync: bool,
}

/// What a log held when it was read back.
pub struct Replay {
    pub batches: Vec<Vec<Op>>,
    /// Length of the valid prefix; anything after it is a torn or damaged tail.
    pub valid_len: u64,
}

impl Wal {
    pub fn create(path: &Path, sync: bool) -> Result<Wal> {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        Ok(Wal { file, sync })
    }

    /// Reopens a log for appending after cutting it back to its valid prefix.
    pub fn reopen(path: &Path, valid_len: u64, sync: bool) -> Result<Wal> {
        let file = OpenOptions::new().append(true).open(path)?;
        file.set_len(valid_len)?;
        file.sync_all()?;
        Ok(Wal { file, sync })
    }

    /// Appends one batch. Returns the bytes written.
    pub fn append(&mut self, ops: &[Op], fp: &Failpoints) -> Result<u64> {
        let payload = encode_batch(ops);
        let mut record = Vec::with_capacity(HEADER + payload.len());
        record.extend_from_slice(&crc32(&payload).to_le_bytes());
        record.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        record.extend_from_slice(&payload);
        if let Err(e) = fp.hit("wal_append") {
            // A crash in the middle of the write leaves a prefix of the record on disk.
            let n = fp.torn_len(record.len());
            let _ = self.file.write_all(&record[..n]);
            return Err(e);
        }
        self.file.write_all(&record)?;
        if self.sync {
            self.file.sync_data()?;
        }
        fp.hit("wal_synced")?;
        Ok(record.len() as u64)
    }

    pub fn read_all(path: &Path) -> Result<Replay> {
        let data = std::fs::read(path)?;
        let mut batches = Vec::new();
        let mut pos = 0usize;
        while pos + HEADER <= data.len() {
            let crc = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
            let len = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if len > MAX_RECORD || pos + HEADER + len > data.len() {
                break;
            }
            let payload = &data[pos + HEADER..pos + HEADER + len];
            if crc32(payload) != crc {
                break;
            }
            match decode_batch(payload) {
                Some(ops) => batches.push(ops),
                None => break,
            }
            pos += HEADER + len;
        }
        Ok(Replay {
            batches,
            valid_len: pos as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestDir;

    fn sample() -> Vec<Vec<Op>> {
        vec![
            vec![Op::Put(b"a".to_vec(), b"1".to_vec())],
            vec![
                Op::Put(b"b".to_vec(), vec![9; 300]),
                Op::Delete(b"a".to_vec()),
            ],
            vec![Op::Delete(b"zzz".to_vec())],
            vec![Op::Put(b"".to_vec(), b"".to_vec())],
        ]
    }

    #[test]
    fn batches_roundtrip() {
        let dir = TestDir::new("wal-roundtrip");
        let path = dir.path().join("x.wal");
        let fp = Failpoints::new();
        let mut wal = Wal::create(&path, true).unwrap();
        for b in sample() {
            wal.append(&b, &fp).unwrap();
        }
        let replay = Wal::read_all(&path).unwrap();
        assert_eq!(replay.batches, sample());
        assert_eq!(replay.valid_len, std::fs::metadata(&path).unwrap().len());
    }

    #[test]
    fn cutting_the_file_at_every_byte_yields_a_prefix_of_whole_batches() {
        let dir = TestDir::new("wal-cut");
        let path = dir.path().join("x.wal");
        let fp = Failpoints::new();
        let mut wal = Wal::create(&path, false).unwrap();
        let mut ends = vec![0u64];
        for b in sample() {
            let n = wal.append(&b, &fp).unwrap();
            ends.push(ends.last().unwrap() + n);
        }
        let full = std::fs::read(&path).unwrap();
        for cut in 0..=full.len() {
            let cut_path = dir.path().join("cut.wal");
            std::fs::write(&cut_path, &full[..cut]).unwrap();
            let replay = Wal::read_all(&cut_path).unwrap();
            let whole = ends.iter().rposition(|&e| e <= cut as u64).unwrap();
            assert_eq!(replay.batches, sample()[..whole].to_vec(), "cut at {cut}");
            assert_eq!(replay.valid_len, ends[whole]);
        }
    }

    #[test]
    fn a_flipped_byte_never_yields_wrong_data() {
        let dir = TestDir::new("wal-flip");
        let path = dir.path().join("x.wal");
        let fp = Failpoints::new();
        let mut wal = Wal::create(&path, false).unwrap();
        for b in sample() {
            wal.append(&b, &fp).unwrap();
        }
        let full = std::fs::read(&path).unwrap();
        for i in 0..full.len() {
            let mut bad = full.clone();
            bad[i] ^= 0x10;
            let p = dir.path().join("bad.wal");
            std::fs::write(&p, &bad).unwrap();
            let replay = Wal::read_all(&p).unwrap();
            // Whatever is replayed must be an unmodified prefix of what was written.
            assert!(replay.batches.len() <= sample().len());
            assert_eq!(
                replay.batches,
                sample()[..replay.batches.len()].to_vec(),
                "flip at {i}"
            );
        }
    }

    #[test]
    fn decode_rejects_garbage() {
        assert!(decode_batch(&[]).is_none());
        assert!(decode_batch(&[1, 5, 0, 0, 0, b'a']).is_none());
        assert!(decode_batch(&[7, 0, 0, 0, 0]).is_none());
    }
}
