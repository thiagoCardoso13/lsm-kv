//! A bloom filter: says "definitely absent" or "maybe present".

use crate::error::{corrupt, Result};

/// 64-bit hash of a key (FNV-1a followed by a finaliser that spreads the bits).
pub fn hash64(key: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in key {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^ (h >> 33)
}

#[derive(Debug, Clone)]
pub struct Bloom {
    /// 0 means "no filter": every key may be present.
    k: u8,
    bits: Vec<u8>,
}

impl Bloom {
    /// Builds a filter for the given key hashes. `bits_per_key == 0` builds the empty filter.
    pub fn from_hashes(hashes: &[u64], bits_per_key: usize) -> Bloom {
        if bits_per_key == 0 || hashes.is_empty() {
            return Bloom {
                k: 0,
                bits: Vec::new(),
            };
        }
        let nbits = (hashes.len() * bits_per_key).max(64);
        let nbytes = nbits.div_ceil(8);
        let k = ((bits_per_key as f64 * 0.69).round() as usize).clamp(1, 30) as u8;
        let mut bloom = Bloom {
            k,
            bits: vec![0; nbytes],
        };
        for &h in hashes {
            bloom.insert(h);
        }
        bloom
    }

    fn nbits(&self) -> u64 {
        self.bits.len() as u64 * 8
    }

    fn insert(&mut self, h: u64) {
        let nbits = self.nbits();
        let delta = h.rotate_left(32) | 1;
        let mut x = h;
        for _ in 0..self.k {
            let bit = x % nbits;
            self.bits[(bit / 8) as usize] |= 1 << (bit % 8);
            x = x.wrapping_add(delta);
        }
    }

    pub fn may_contain(&self, key: &[u8]) -> bool {
        if self.k == 0 {
            return true;
        }
        let h = hash64(key);
        let nbits = self.nbits();
        let delta = h.rotate_left(32) | 1;
        let mut x = h;
        for _ in 0..self.k {
            let bit = x % nbits;
            if self.bits[(bit / 8) as usize] & (1 << (bit % 8)) == 0 {
                return false;
            }
            x = x.wrapping_add(delta);
        }
        true
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(1 + self.bits.len());
        out.push(self.k);
        out.extend_from_slice(&self.bits);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Bloom> {
        match bytes.split_first() {
            None => corrupt("empty bloom filter block"),
            Some((&0, [])) => Ok(Bloom {
                k: 0,
                bits: Vec::new(),
            }),
            Some((&k, rest)) if (1..=30).contains(&k) && !rest.is_empty() => Ok(Bloom {
                k,
                bits: rest.to_vec(),
            }),
            _ => corrupt("malformed bloom filter block"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(prefix: &str, n: usize) -> Vec<Vec<u8>> {
        (0..n)
            .map(|i| format!("{prefix}{i:08}").into_bytes())
            .collect()
    }

    #[test]
    fn no_false_negatives() {
        let present = keys("in-", 5000);
        let hashes: Vec<u64> = present.iter().map(|k| hash64(k)).collect();
        let bloom = Bloom::from_hashes(&hashes, 10);
        assert!(present.iter().all(|k| bloom.may_contain(k)));
    }

    #[test]
    fn false_positive_rate_is_near_one_percent_at_ten_bits() {
        let present = keys("in-", 10_000);
        let hashes: Vec<u64> = present.iter().map(|k| hash64(k)).collect();
        let bloom = Bloom::from_hashes(&hashes, 10);
        let absent = keys("out-", 100_000);
        let fp = absent.iter().filter(|k| bloom.may_contain(k)).count();
        let rate = fp as f64 / absent.len() as f64;
        assert!(rate < 0.02, "false positive rate {rate}");
        assert!(
            rate > 0.001,
            "suspiciously low {rate}: is the filter being tested?"
        );
    }

    #[test]
    fn roundtrip_and_empty_filter() {
        let hashes: Vec<u64> = keys("k", 100).iter().map(|k| hash64(k)).collect();
        let bloom = Bloom::from_hashes(&hashes, 10);
        let back = Bloom::decode(&bloom.encode()).unwrap();
        assert_eq!(back.bits, bloom.bits);
        let none = Bloom::from_hashes(&hashes, 0);
        assert!(none.may_contain(b"anything"));
        assert!(Bloom::decode(&none.encode()).unwrap().may_contain(b"x"));
        assert!(Bloom::decode(&[]).is_err());
        assert!(Bloom::decode(&[99, 1, 2]).is_err());
    }
}
