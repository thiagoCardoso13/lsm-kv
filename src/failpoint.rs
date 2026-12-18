//! Failure injection for tests: the n-th named point the engine passes through returns an error,
//! as if the process had died there.

use crate::error::{Error, Result};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug)]
pub struct Failpoints {
    countdown: AtomicI64,
    torn_permille: AtomicU64,
    hits: AtomicU64,
}

impl Failpoints {
    pub fn new() -> Arc<Failpoints> {
        Arc::new(Failpoints {
            countdown: AtomicI64::new(i64::MAX),
            torn_permille: AtomicU64::new(0),
            hits: AtomicU64::new(0),
        })
    }

    /// Makes the `after`-th point from now fail (1 = the very next one). When a log append is the
    /// one that fails, `torn_permille` of its bytes (0 to 1000) are written first.
    pub fn arm(&self, after: i64, torn_permille: u64) {
        self.torn_permille
            .store(torn_permille.min(1000), Ordering::SeqCst);
        self.countdown.store(after, Ordering::SeqCst);
    }

    pub fn disarm(&self) {
        self.countdown.store(i64::MAX, Ordering::SeqCst);
    }

    /// How many points have been passed since creation.
    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::SeqCst)
    }

    pub(crate) fn hit(&self, name: &'static str) -> Result<()> {
        self.hits.fetch_add(1, Ordering::SeqCst);
        if self.countdown.fetch_sub(1, Ordering::SeqCst) == 1 {
            return Err(Error::Injected(name));
        }
        Ok(())
    }

    pub(crate) fn torn_len(&self, total: usize) -> usize {
        total * self.torn_permille.load(Ordering::SeqCst) as usize / 1000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fires_once_at_the_requested_point() {
        let fp = Failpoints::new();
        fp.arm(3, 0);
        assert!(fp.hit("a").is_ok());
        assert!(fp.hit("b").is_ok());
        assert!(matches!(fp.hit("c"), Err(Error::Injected("c"))));
        assert!(fp.hit("d").is_ok());
        assert_eq!(fp.hits(), 4);
    }
}
