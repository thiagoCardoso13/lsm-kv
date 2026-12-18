//! Merges several sorted sources into one sorted stream. When a key appears in more than one
//! source, the source that comes first in the list wins and the others are dropped.

use crate::error::{Error, Result};
use crate::sstable::Entry;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

pub type Source = Box<dyn Iterator<Item = Result<Entry>>>;

pub struct Merge {
    sources: Vec<Source>,
    heap: BinaryHeap<Reverse<(Vec<u8>, usize)>>,
    heads: Vec<Option<Option<Vec<u8>>>>,
    pending_error: Option<Error>,
    started: bool,
    finished: bool,
}

impl Merge {
    /// `sources[0]` is the newest.
    pub fn new(sources: Vec<Source>) -> Merge {
        let heads = sources.iter().map(|_| None).collect();
        Merge {
            sources,
            heap: BinaryHeap::new(),
            heads,
            pending_error: None,
            started: false,
            finished: false,
        }
    }

    fn advance(&mut self, i: usize) {
        match self.sources[i].next() {
            Some(Ok((key, value))) => {
                self.heads[i] = Some(value);
                self.heap.push(Reverse((key, i)));
            }
            Some(Err(e)) => self.pending_error = Some(e),
            None => {}
        }
    }
}

impl Iterator for Merge {
    type Item = Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        if !self.started {
            self.started = true;
            for i in 0..self.sources.len() {
                self.advance(i);
            }
        }
        if let Some(e) = self.pending_error.take() {
            self.finished = true;
            return Some(Err(e));
        }
        let Reverse((key, i)) = self.heap.pop()?;
        let value = self.heads[i]
            .take()
            .expect("a source in the heap has a head");
        self.advance(i);
        // Older versions of the same key are shadowed.
        while self.heap.peek().is_some_and(|Reverse((k, _))| *k == key) {
            let Reverse((_, j)) = self.heap.pop().unwrap();
            self.heads[j] = None;
            self.advance(j);
        }
        Some(Ok((key, value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(items: &[(&str, Option<&str>)]) -> Source {
        let v: Vec<Result<Entry>> = items
            .iter()
            .map(|(k, v)| Ok((k.as_bytes().to_vec(), v.map(|s| s.as_bytes().to_vec()))))
            .collect();
        Box::new(v.into_iter())
    }

    #[test]
    fn newest_source_wins_and_output_is_sorted() {
        let merged: Vec<Entry> = Merge::new(vec![
            src(&[("b", Some("new")), ("d", None)]),
            src(&[
                ("a", Some("1")),
                ("b", Some("old")),
                ("c", Some("2")),
                ("d", Some("4")),
            ]),
            src(&[("b", Some("older")), ("e", Some("5"))]),
        ])
        .map(Result::unwrap)
        .collect();
        let shown: Vec<(String, Option<String>)> = merged
            .into_iter()
            .map(|(k, v)| {
                (
                    String::from_utf8(k).unwrap(),
                    v.map(|v| String::from_utf8(v).unwrap()),
                )
            })
            .collect();
        assert_eq!(
            shown,
            vec![
                ("a".into(), Some("1".into())),
                ("b".into(), Some("new".into())),
                ("c".into(), Some("2".into())),
                ("d".into(), None),
                ("e".into(), Some("5".into())),
            ]
        );
    }

    #[test]
    fn an_error_in_a_source_ends_the_stream() {
        let bad: Source = Box::new(
            vec![
                Ok((b"a".to_vec(), None)),
                Err(Error::Corruption("x".into())),
            ]
            .into_iter(),
        );
        let mut m = Merge::new(vec![bad, src(&[("b", Some("1")), ("c", Some("2"))])]);
        assert!(m.next().unwrap().is_ok());
        assert!(m.next().unwrap().is_err());
        assert!(m.next().is_none());
    }

    #[test]
    fn empty_input() {
        assert!(Merge::new(vec![]).next().is_none());
        assert!(Merge::new(vec![src(&[])]).next().is_none());
    }
}
