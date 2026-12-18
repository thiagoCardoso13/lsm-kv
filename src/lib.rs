//! A key-value store built on a log-structured merge tree.
//!
//! Writes go to a write-ahead log and an in-memory table. When that table is full it is written as
//! a sorted file; files are merged level by level in the background-free `compact` step. Reads
//! check memory, then the files from newest to oldest, skipping files a bloom filter rules out.
//!
//! ```
//! use lsm_kv::{Db, Options};
//! # let dir = std::env::temp_dir().join(format!("lsm-kv-doc-{}", std::process::id()));
//! let mut db = Db::open(&dir, Options::default()).unwrap();
//! db.put("hello", "world").unwrap();
//! assert_eq!(db.get("hello").unwrap(), Some(b"world".to_vec()));
//! db.delete("hello").unwrap();
//! assert_eq!(db.get("hello").unwrap(), None);
//! # drop(db); std::fs::remove_dir_all(&dir).unwrap();
//! ```

mod bloom;
#[doc(hidden)]
pub mod campaign;
mod crc;
mod db;
mod error;
mod failpoint;
mod memtable;
mod merge;
mod sstable;
mod stats;
mod wal;

#[doc(hidden)]
pub mod testutil;

pub use db::{Db, Options, Scan, WriteBatch};
pub use error::{Error, Result};
pub use failpoint::Failpoints;
pub use stats::Stats;
