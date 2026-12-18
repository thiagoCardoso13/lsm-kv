use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub user_bytes: AtomicU64,
    pub wal_bytes: AtomicU64,
    pub flush_bytes: AtomicU64,
    pub compaction_read: AtomicU64,
    pub compaction_written: AtomicU64,
    pub flushes: AtomicU64,
    pub compactions: AtomicU64,
    pub bloom_checks: AtomicU64,
    pub bloom_skips: AtomicU64,
    pub block_reads: AtomicU64,
}

pub(crate) fn add(counter: &AtomicU64, n: u64) {
    counter.fetch_add(n, Ordering::Relaxed);
}

/// A copy of the counters at one moment.
#[derive(Debug, Clone, Default)]
pub struct Stats {
    /// Key and value bytes the caller wrote.
    pub user_bytes: u64,
    /// Bytes appended to the write-ahead log.
    pub wal_bytes: u64,
    /// Bytes written when the memtable became a table.
    pub flush_bytes: u64,
    /// Bytes compaction read and wrote.
    pub compaction_read: u64,
    pub compaction_written: u64,
    pub flushes: u64,
    pub compactions: u64,
    /// Table lookups that consulted a bloom filter, and how many it ruled out.
    pub bloom_checks: u64,
    pub bloom_skips: u64,
    /// Data blocks read from disk.
    pub block_reads: u64,
    /// Entries in all tables, counting tombstones and superseded versions.
    pub entries_on_disk: u64,
    /// Number of tables and their total bytes, per level.
    pub levels: Vec<(usize, u64)>,
}

impl Stats {
    /// Bytes written to disk per byte the caller wrote (log, flushes and compactions together).
    pub fn write_amplification(&self) -> f64 {
        if self.user_bytes == 0 {
            return 0.0;
        }
        (self.wal_bytes + self.flush_bytes + self.compaction_written) as f64
            / self.user_bytes as f64
    }
}

impl Counters {
    pub(crate) fn snapshot(&self, levels: Vec<(usize, u64)>) -> Stats {
        let g = |c: &AtomicU64| c.load(Ordering::Relaxed);
        Stats {
            user_bytes: g(&self.user_bytes),
            wal_bytes: g(&self.wal_bytes),
            flush_bytes: g(&self.flush_bytes),
            compaction_read: g(&self.compaction_read),
            compaction_written: g(&self.compaction_written),
            flushes: g(&self.flushes),
            compactions: g(&self.compactions),
            bloom_checks: g(&self.bloom_checks),
            bloom_skips: g(&self.bloom_skips),
            block_reads: g(&self.block_reads),
            entries_on_disk: 0,
            levels,
        }
    }
}
