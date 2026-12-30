//! The components of `COMPONENTS`, packed. A large file declares many million components,
//! so each is a few numbers and its name a range of shared text, not a record that holds
//! texts of its own. The names of a hierarchy share their path: each name is kept as the
//! number of its text up to the last `/` and the rest.

use std::borrow::Cow;
use std::hash::{BuildHasher as _, Hasher as _};

use crate::model::{Name, Placement};
use crate::{Span, Spanned};

/// The bytes of one block of name text: a name is never split between two blocks, and a
/// block, once full, is not moved again.
const BLOCK: usize = if cfg!(test) { 64 } else { 1 << 26 };

/// The components of a file, in file order.
#[derive(Clone, Default)]
pub struct Components {
    /// The names after their path ([`split`]), one after another, in blocks of [`BLOCK`] bytes.
    blocks: Vec<String>,
    /// Where the name of each starts: the block in the high 32 bits, the byte in the low ones.
    at: Vec<u64>,
    /// The length of the name of each after its path, in bytes.
    len: Vec<u32>,
    /// The path of the name of each, a number of `paths`.
    path: Vec<u32>,
    /// The paths by number, each once.
    paths: Vec<Name>,
    /// The number of each path by its text.
    path_ix: hashbrown::HashMap<Name, u32>,
    /// Where the name of each is in the file: its start, and its length as written there,
    /// which escapes make longer than the name.
    name_start: Vec<u64>,
    name_raw: Vec<u32>,
    /// The master of each, a number of `masters`, and where it is in the file: its distance
    /// from the end of the name and its length.
    master: Vec<u32>,
    master_gap: Vec<u32>,
    master_raw: Vec<u32>,
    /// The masters by number, each once.
    masters: Vec<Name>,
    /// The number of each master by its text.
    master_ix: hashbrown::HashMap<Name, u32>,
    /// Where each is.
    place: Vec<Placement>,
    /// The components by name, the first of each name.
    index: Index,
    /// Set when the components are not indexed by name: they are added to others later.
    unindexed: bool,
    /// The components whose name an earlier one has, in order.
    again: Vec<u32>,
}

/// One component of [`Components`].
#[derive(Clone, Debug, PartialEq)]
pub struct Component<'a> {
    /// The instance name.
    pub name: Spanned<Cow<'a, str>>,
    /// The LEF macro.
    pub master: Spanned<&'a str>,
    /// The number of the master in [`Components::masters`]: the components of one master
    /// have the same.
    pub master_id: u32,
    /// Where it is.
    pub place: Placement,
}

/// The components by name: the number of each, hashed by its name, which the table reads
/// from the components. One number per component and no second copy of the name.
#[derive(Clone, Default)]
struct Index {
    table: hashbrown::HashTable<u32>,
    /// Seeded keys of a fast hash, so a file cannot choose names that collide; no output
    /// depends on them.
    hasher: hashbrown::DefaultHashBuilder,
}

impl Components {
    /// The number of components.
    #[must_use]
    pub fn len(&self) -> usize {
        self.at.len()
    }

    /// True when there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }

    /// Component `i`.
    #[must_use]
    pub fn get(&self, i: usize) -> Option<Component<'_>> {
        let name = self.name(i)?;
        let start = *self.name_start.get(i)?;
        let end = start + u64::from(*self.name_raw.get(i)?);
        let master_start = end + u64::from(*self.master_gap.get(i)?);
        let master_id = *self.master.get(i)?;
        let master = self.masters.get(master_id as usize)?;
        Some(Component {
            name: Spanned {
                value: name,
                span: Span { start, end },
            },
            master: Spanned {
                value: master,
                span: Span {
                    start: master_start,
                    end: master_start + u64::from(*self.master_raw.get(i)?),
                },
            },
            master_id,
            place: *self.place.get(i)?,
        })
    }

    /// The components in file order.
    pub fn iter(&self) -> impl Iterator<Item = Component<'_>> + '_ {
        (0..self.len()).filter_map(|i| self.get(i))
    }

    /// The name of component `i`.
    #[must_use]
    pub fn name(&self, i: usize) -> Option<Cow<'_, str>> {
        let (path, rest) = self.parts(i)?;
        Some(if path.is_empty() {
            Cow::Borrowed(rest)
        } else {
            Cow::Owned([path, rest].concat())
        })
    }

    /// The name of component `i` as its path and the rest ([`split`]).
    fn parts(&self, i: usize) -> Option<(&str, &str)> {
        parts_in(
            &self.blocks,
            &self.at,
            &self.len,
            (&self.path[..], &self.paths[..]),
            i,
        )
    }

    /// The masters by number ([`Component::master_id`]).
    #[must_use]
    pub fn masters(&self) -> &[Name] {
        &self.masters
    }

    /// The first component named `name`.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<usize> {
        self.find_parts(split(name))
    }

    /// The first component of the name of `parts` ([`split`]).
    fn find_parts(&self, parts: (&str, &str)) -> Option<usize> {
        let h = hash_parts(&self.index.hasher, parts);
        self.index
            .table
            .find(h, |&i| self.parts(i as usize) == Some(parts))
            .map(|&i| i as usize)
    }

    /// No components, and none indexed by name as they are added: these are added to others
    /// later ([`Components::append`]).
    pub(crate) fn unindexed() -> Self {
        Self {
            unindexed: true,
            ..Self::default()
        }
    }

    /// Adds the components of `other` after these, as if each was pushed here.
    pub(crate) fn append(&mut self, other: &Components) {
        let masters: Vec<u32> = other.masters.iter().map(|m| self.master_id(m)).collect();
        let paths: Vec<u32> = other.paths.iter().map(|p| self.path_id(p)).collect();
        for i in 0..other.len() {
            let Some((_, text)) = other.parts(i) else {
                continue;
            };
            let path = paths
                .get(other.path[i] as usize)
                .copied()
                .unwrap_or(u32::MAX);
            let master = masters
                .get(other.master[i] as usize)
                .copied()
                .unwrap_or(u32::MAX);
            self.push_row(
                path,
                text,
                (other.name_start[i], other.name_raw[i]),
                (master, other.master_gap[i], other.master_raw[i]),
                other.place[i],
            );
        }
    }

    /// The number of master `master`, given one the first time.
    fn master_id(&mut self, master: &Name) -> u32 {
        if let Some(&id) = self.master_ix.get(master) {
            return id;
        }
        let id = u32::try_from(self.masters.len()).unwrap_or(u32::MAX);
        self.masters.push(Name::clone(master));
        self.master_ix.insert(Name::clone(master), id);
        id
    }

    /// The number of path `path`, given one the first time.
    fn path_id(&mut self, path: &str) -> u32 {
        // The components of a module mostly come one after another.
        let last = self.path.last().copied();
        let same = last.filter(|&p| self.paths.get(p as usize).is_some_and(|q| &**q == path));
        if let Some(p) = same.or_else(|| self.path_ix.get(path).copied()) {
            return p;
        }
        let p = u32::try_from(self.paths.len()).unwrap_or(u32::MAX);
        let path = Name::from(path);
        self.paths.push(Name::clone(&path));
        self.path_ix.insert(path, p);
        p
    }

    /// Room for `n` more components.
    pub(crate) fn reserve(&mut self, n: usize) {
        self.at.reserve_exact(n);
        self.len.reserve_exact(n);
        self.path.reserve_exact(n);
        self.name_start.reserve_exact(n);
        self.name_raw.reserve_exact(n);
        self.master.reserve_exact(n);
        self.master_gap.reserve_exact(n);
        self.master_raw.reserve_exact(n);
        self.place.reserve_exact(n);
    }

    /// Adds a component named `name`, of master `master`, at `place`.
    pub(crate) fn push(&mut self, name: &Spanned<&str>, master: &Spanned<Name>, place: Placement) {
        let id = self.master_id(&master.value);
        let (path, text) = split(name.value);
        let path_id = self.path_id(path);
        let narrow = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        self.push_row(
            path_id,
            text,
            (name.span.start, narrow(name.span.end - name.span.start)),
            (
                id,
                narrow(master.span.start.saturating_sub(name.span.end)),
                narrow(master.span.end - master.span.start),
            ),
            place,
        );
    }

    /// Adds a component of path `path` and name `text` after it, whose name is at `name`
    /// (start and length) in the file and whose master is `master` (number, distance from
    /// the name and length).
    fn push_row(
        &mut self,
        path: u32,
        text: &str,
        name: (u64, u32),
        master: (u32, u32, u32),
        place: Placement,
    ) {
        let fits = self
            .blocks
            .last()
            .is_some_and(|b| b.len() + text.len() <= b.capacity());
        if !fits {
            self.blocks
                .push(String::with_capacity(BLOCK.max(text.len())));
        }
        let b = self.blocks.len() - 1;
        let block = &mut self.blocks[b];
        let at = ((b as u64) << 32) | block.len() as u64;
        block.push_str(text);
        self.at.push(at);
        self.len.push(u32::try_from(text.len()).unwrap_or(u32::MAX));
        self.path.push(path);
        self.name_start.push(name.0);
        self.name_raw.push(name.1);
        self.master.push(master.0);
        self.master_gap.push(master.1);
        self.master_raw.push(master.2);
        self.place.push(place);
        if self.unindexed {
            return;
        }
        let i = self.len() - 1;
        let parts = (self.paths.get(path as usize).map_or("", |p| &**p), text);
        if self.find_parts(parts).is_none() {
            self.index_last(i);
        } else {
            self.again.push(u32::try_from(i).unwrap_or(u32::MAX));
        }
    }

    /// True when component `i` is the first of its name.
    #[must_use]
    pub fn first_of_name(&self, i: usize) -> bool {
        u32::try_from(i).is_ok_and(|i| self.again.binary_search(&i).is_err())
    }

    /// The number of the master of component `i` ([`Component::master_id`]).
    #[must_use]
    pub fn master_of(&self, i: usize) -> Option<u32> {
        self.master.get(i).copied()
    }

    /// Where component `i` is.
    #[must_use]
    pub fn place_of(&self, i: usize) -> Option<Placement> {
        self.place.get(i).copied()
    }

    /// Where the name of component `i` is in the file.
    #[must_use]
    pub fn name_span(&self, i: usize) -> Option<Span> {
        let start = *self.name_start.get(i)?;
        Some(Span {
            start,
            end: start + u64::from(*self.name_raw.get(i)?),
        })
    }

    /// Adds component `i`, the last, to the index by name.
    fn index_last(&mut self, i: usize) {
        let Ok(k) = u32::try_from(i) else {
            return;
        };
        let Some(parts) = self.parts(i) else {
            return;
        };
        let hasher = &self.index.hasher;
        let h = hash_parts(hasher, parts);
        let (blocks, at, len) = (&self.blocks, &self.at, &self.len);
        let path: (&[u32], &[Name]) = (&self.path, &self.paths);
        let name_of = |&x: &u32| {
            parts_in(blocks, at, len, path, x as usize).map_or(0, |p| hash_parts(hasher, p))
        };
        self.index.table.insert_unique(h, k, name_of);
    }

    /// The components there is room for without growing.
    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        self.at.capacity()
    }

    /// Lets the room that `reserve` gave and no component took go.
    pub(crate) fn shrink(&mut self) {
        self.at.shrink_to_fit();
        self.len.shrink_to_fit();
        self.path.shrink_to_fit();
        self.name_start.shrink_to_fit();
        self.name_raw.shrink_to_fit();
        self.master.shrink_to_fit();
        self.master_gap.shrink_to_fit();
        self.master_raw.shrink_to_fit();
        self.place.shrink_to_fit();
        if let Some(b) = self.blocks.last_mut() {
            b.shrink_to_fit();
        }
    }
}

/// A name as its path, up to and with the last `/`, and the rest. The path is empty when the
/// name has no `/`.
fn split(name: &str) -> (&str, &str) {
    let at = name.rfind('/').map_or(0, |k| k + 1);
    name.split_at(at)
}

/// The hash of the name of `parts` ([`split`]).
fn hash_parts(hasher: &hashbrown::DefaultHashBuilder, (path, rest): (&str, &str)) -> u64 {
    let mut h = hasher.build_hasher();
    h.write(path.as_bytes());
    h.write_u8(0xff);
    h.write(rest.as_bytes());
    h.finish()
}

/// The name of component `i` of the columns `at`, `len` and `path` of [`Components`], as
/// its path and the rest.
fn parts_in<'a>(
    blocks: &'a [String],
    at: &[u64],
    len: &[u32],
    (path, paths): (&[u32], &'a [Name]),
    i: usize,
) -> Option<(&'a str, &'a str)> {
    let at = *at.get(i)?;
    let block = blocks.get(usize::try_from(at >> 32).ok()?)?;
    let start = usize::try_from(at & u64::from(u32::MAX)).ok()?;
    let rest = block.get(start..start + *len.get(i)? as usize)?;
    Some((paths.get(*path.get(i)? as usize)?, rest))
}

impl PartialEq for Components {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && (0..self.len()).all(|i| self.get(i) == other.get(i))
    }
}

impl std::fmt::Debug for Components {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries((0..self.len()).filter_map(|i| self.get(i)))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DefOrient, Pt};

    fn spanned<T>(value: T, start: u64, end: u64) -> Spanned<T> {
        Spanned {
            value,
            span: Span { start, end },
        }
    }

    #[test]
    fn a_component_reads_back_as_it_was_added_and_the_first_of_a_name_is_found() {
        let mut c = Components::default();
        let buf: Name = Name::from("BUF");
        let at = Placement::Placed(Pt { x: 1, y: 2 }, DefOrient::Fs);
        c.push(
            &spanned("u\\[1\\]", 2, 9),
            &spanned(Name::clone(&buf), 10, 13),
            at,
        );
        c.push(
            &spanned("v", 20, 21),
            &spanned(Name::from("INV"), 25, 28),
            Placement::Unplaced,
        );
        c.push(
            &spanned("u[1]", 30, 34),
            &spanned(Name::clone(&buf), 35, 38),
            Placement::Unplaced,
        );
        assert_eq!(c.len(), 3);
        let first = c.get(0).unwrap();
        assert_eq!(first.name, spanned(Cow::Borrowed("u\\[1\\]"), 2, 9));
        assert_eq!(first.master, spanned("BUF", 10, 13));
        assert_eq!(first.place, at);
        assert_eq!(c.get(1).unwrap().master, spanned("INV", 25, 28));
        assert_eq!(c.get(2).unwrap().master_id, first.master_id);
        assert_eq!(c.masters().len(), 2);
        assert_eq!(c.find("v"), Some(1));
        assert_eq!(c.find("w"), None);
        assert!(c.get(3).is_none());
        assert_eq!(c.iter().count(), 3);
    }

    #[test]
    fn the_first_component_of_a_name_declared_twice_is_found() {
        let mut c = Components::default();
        for (i, n) in ["a", "b", "a"].into_iter().enumerate() {
            let s = i as u64 * 10;
            c.push(
                &spanned(n, s, s + 1),
                &spanned(Name::from("M"), s + 2, s + 3),
                Placement::Unplaced,
            );
        }
        assert_eq!(c.find("a"), Some(0));
        assert_eq!(c.find("b"), Some(1));
        let first: Vec<bool> = (0..3).map(|i| c.first_of_name(i)).collect();
        assert_eq!(first, [true, true, false]);
    }

    #[test]
    fn names_fill_blocks_without_being_split() {
        let mut c = Components::default();
        let long = "x".repeat(BLOCK - 3);
        c.push(
            &spanned(&long, 0, long.len() as u64),
            &spanned(Name::from("M"), 0, 0),
            Placement::Unplaced,
        );
        c.push(
            &spanned("abcd", 0, 4),
            &spanned(Name::from("M"), 0, 0),
            Placement::Unplaced,
        );
        assert_eq!(c.blocks.len(), 2);
        assert_eq!(c.name(1).as_deref(), Some("abcd"));
        assert_eq!(c.find("abcd"), Some(1));
    }

    #[test]
    fn names_of_a_hierarchy_share_their_path() {
        let mut c = Components::default();
        let names = [
            "top/a/u1", "top/a/u2", "top/b/u1", "u1", "top/a/u1", "/x", "y/",
        ];
        for (i, n) in names.into_iter().enumerate() {
            let s = i as u64 * 20;
            c.push(
                &spanned(n, s, s + n.len() as u64),
                &spanned(Name::from("M"), s + 15, s + 16),
                Placement::Unplaced,
            );
        }
        assert_eq!(c.paths.len(), 5, "{:?}", c.paths);
        for (i, n) in names.into_iter().enumerate() {
            assert_eq!(c.name(i).as_deref(), Some(n));
            assert_eq!(
                c.get(i).map(|x| x.name.value.into_owned()).as_deref(),
                Some(n)
            );
        }
        assert_eq!(c.find("top/a/u1"), Some(0));
        assert_eq!(c.find("top/b/u1"), Some(2));
        assert_eq!(c.find("u1"), Some(3));
        assert_eq!(c.find("y/"), Some(6));
        assert_eq!(c.find("top/a/u3"), None);
        assert_eq!(c.find("top/u1"), None);
        assert_eq!(c.find("top/a"), None);
    }
}
