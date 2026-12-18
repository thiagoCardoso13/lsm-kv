use std::collections::BTreeMap;

/// The newest writes, in memory and sorted. A `None` value is a tombstone (a delete).
#[derive(Debug, Default)]
pub struct Memtable {
    map: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    bytes: usize,
}

fn cost(key: &[u8], value: &Option<Vec<u8>>) -> usize {
    key.len() + value.as_ref().map_or(0, Vec::len) + 24
}

impl Memtable {
    pub fn new() -> Memtable {
        Memtable::default()
    }

    pub fn set(&mut self, key: Vec<u8>, value: Option<Vec<u8>>) {
        let added = cost(&key, &value);
        if let Some(old) = self.map.get(&key) {
            self.bytes -= cost(&key, old);
        }
        self.bytes += added;
        self.map.insert(key, value);
    }

    pub fn get(&self, key: &[u8]) -> Option<&Option<Vec<u8>>> {
        self.map.get(key)
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Vec<u8>, &Option<Vec<u8>>)> {
        self.map.iter()
    }

    /// Entries with `start <= key < end`, copied, so a scan does not borrow the store.
    pub fn range_copy(&self, start: &[u8], end: Option<&[u8]>) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
        self.map
            .range::<[u8], _>((std::ops::Bound::Included(start), std::ops::Bound::Unbounded))
            .take_while(|(k, _)| end.is_none_or(|e| k.as_slice() < e))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overwrite_replaces_and_size_follows() {
        let mut m = Memtable::new();
        m.set(b"a".to_vec(), Some(vec![0; 100]));
        let big = m.bytes();
        m.set(b"a".to_vec(), Some(vec![0; 10]));
        assert!(m.bytes() < big);
        m.set(b"a".to_vec(), None);
        assert_eq!(m.get(b"a"), Some(&None));
        assert_eq!(m.bytes(), cost(b"a", &None));
    }

    #[test]
    fn range_is_half_open_and_sorted() {
        let mut m = Memtable::new();
        for k in ["d", "a", "c", "b", "e"] {
            m.set(k.as_bytes().to_vec(), Some(k.as_bytes().to_vec()));
        }
        let keys: Vec<_> = m
            .range_copy(b"b", Some(b"e"))
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, vec![b"b".to_vec(), b"c".to_vec(), b"d".to_vec()]);
        assert_eq!(m.range_copy(b"d", None).len(), 2);
    }
}
