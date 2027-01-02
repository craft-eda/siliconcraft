//! The exact names of the objects of one kind, for the lookups of the constraints.
//!
//! One sorted list of `(name, object)` pairs, looked up with `partition_point` (a literal is a
//! binary search, the names of a pattern with a literal prefix are one range), and two small
//! overlays for the edits of a patched source: the pairs added since the list was built and the
//! pairs of the list that were taken away. A rebuild folds them in. There is no list of objects
//! for each name and no second copy of the names.
//!
//! The objects under one name keep their order of making: the list is sorted with a stable
//! sort, and an added pair comes after the pairs of the list. So a lookup gives the same objects
//! in the same order as the map of vectors that this replaces, at any thread count.

use std::collections::BTreeMap;

use crate::source::{NameTable, ObjRef};

/// See the module documentation.
#[derive(Debug, Default)]
pub(crate) struct NameIndex {
    /// Sorted by name; equal names in the order they were made.
    base: Vec<(String, ObjRef)>,
    /// Pairs added by an edit, by name.
    added: BTreeMap<String, Vec<ObjRef>>,
    /// Pairs of `base` that an edit took away, by name.
    gone: BTreeMap<String, Vec<ObjRef>>,
}

impl NameIndex {
    /// The index of `items`, sorted by name with a stable parallel sort.
    pub(crate) fn new(mut items: Vec<(String, ObjRef)>) -> NameIndex {
        craft_kernel::sort_by(&mut items, |a, b| a.0.cmp(&b.0));
        NameIndex {
            base: items,
            added: BTreeMap::new(),
            gone: BTreeMap::new(),
        }
    }

    /// The objects with exactly this name: those of the list in their order, then the added ones.
    pub(crate) fn get(&self, name: &str) -> Vec<ObjRef> {
        self.rows_named(name).into_iter().map(|(_, o)| *o).collect()
    }

    fn rows_named<'a>(&'a self, name: &str) -> Vec<(&'a str, &'a ObjRef)> {
        let lo = self.base.partition_point(|e| e.0.as_str() < name);
        let mut out: Vec<(&str, &ObjRef)> = self.base[lo..]
            .iter()
            .take_while(|e| e.0 == name)
            .filter(|e| !self.is_gone(name, e.1))
            .map(|e| (e.0.as_str(), &e.1))
            .collect();
        if let Some((k, v)) = self.added.get_key_value(name) {
            out.extend(v.iter().map(|o| (k.as_str(), o)));
        }
        out
    }

    /// The pairs whose name starts with `prefix` (all of them for the empty prefix), the list
    /// first and then the added ones; equal names are next to each other within each part.
    pub(crate) fn with_prefix<'a>(
        &'a self,
        prefix: &str,
    ) -> impl Iterator<Item = (&'a str, &'a ObjRef)> + 'a {
        let prefix = prefix.to_owned();
        let p = prefix.clone();
        let lo = self
            .base
            .partition_point(|e| e.0.as_str() < prefix.as_str());
        let listed = self.base[lo..]
            .iter()
            .take_while(move |e| e.0.starts_with(&p))
            .filter(|e| !self.is_gone(&e.0, e.1))
            .map(|e| (e.0.as_str(), &e.1));
        let added = self
            .added
            .range::<str, _>((
                std::ops::Bound::Included(prefix.as_str()),
                std::ops::Bound::Unbounded,
            ))
            .take_while(move |(k, _)| k.starts_with(&prefix))
            .flat_map(|(k, v)| v.iter().map(move |o| (k.as_str(), o)));
        listed.chain(added)
    }

    /// Adds the pair after those that exist.
    pub(crate) fn insert(&mut self, name: String, o: ObjRef) {
        self.added.entry(name).or_default().push(o);
    }

    /// Takes every pair `(name, o)` away.
    pub(crate) fn remove(&mut self, name: &str, o: ObjRef) {
        if let Some(v) = self.added.get_mut(name) {
            v.retain(|x| *x != o);
            if v.is_empty() {
                self.added.remove(name);
            }
        }
        let lo = self.base.partition_point(|e| e.0.as_str() < name);
        let listed = self.base[lo..]
            .iter()
            .take_while(|e| e.0 == name)
            .any(|e| e.1 == o);
        if listed && !self.is_gone(name, o) {
            self.gone.entry(name.to_owned()).or_default().push(o);
        }
    }

    fn is_gone(&self, name: &str, o: ObjRef) -> bool {
        !self.gone.is_empty() && self.gone.get(name).is_some_and(|v| v.contains(&o))
    }

    /// The names with their objects as a map (the check of a patched source against a fresh one,
    /// and the tests): the order under a name is that of [`NameIndex::get`].
    pub(crate) fn to_map(&self) -> BTreeMap<String, Vec<ObjRef>> {
        let mut out: BTreeMap<String, Vec<ObjRef>> = BTreeMap::new();
        for (n, o) in self.with_prefix("") {
            out.entry(n.to_owned()).or_default().push(*o);
        }
        out
    }
}

impl NameTable for NameIndex {
    type Row = ObjRef;

    fn rows_named<'a>(&'a self, name: &str) -> Vec<(&'a str, &'a ObjRef)> {
        NameIndex::rows_named(self, name)
    }

    fn rows_with_prefix<'a>(
        &'a self,
        prefix: &str,
    ) -> Box<dyn Iterator<Item = (&'a str, &'a ObjRef)> + 'a> {
        Box::new(self.with_prefix(prefix))
    }
}
