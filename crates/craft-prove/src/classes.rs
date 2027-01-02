//! The candidate classes: the nodes that have the same values on every pattern so far, up to
//! complement.

use crate::cone::{Cone, Lit};
use crate::sim::Values;

/// No class.
pub(crate) const NONE: u32 = u32::MAX;

/// The candidate classes: per node its class (or [`NONE`]) and whether it is in it complemented,
/// and per class its members of the first side in order, each complemented by its flip. The first
/// member is the representative (the constant for class 0).
#[derive(Clone)]
pub(crate) struct Classes {
    /// The first node of the second side.
    split: u32,
    class: Vec<u32>,
    flip: Vec<bool>,
    pub(crate) members: Vec<Vec<Lit>>,
}

/// The values of `n` over all patterns, flipped so that bit 0 of word 0 is 0, and whether it
/// was flipped. A node and its complement have the same normalised row.
fn signature(v: &Values, n: u32) -> (Vec<u64>, bool) {
    let row = v.node(n);
    let flip = row.first().is_some_and(|w| w & 1 == 1);
    let key = row.iter().map(|&w| if flip { !w } else { w }).collect();
    (key, flip)
}

impl Classes {
    /// The classes of the simulation values that a gate of the second side marked by `mark` has:
    /// every marked node of the first side with such values, and every marked gate of the second
    /// whose values a node of the first (or the constant) has.
    pub(crate) fn new(cone: &Cone, v: &Values, mark: &[bool]) -> Classes {
        // The values of the gates of the second side first: a class that none of them is in is
        // never asked, so only the nodes of the first side with one of these values get a class,
        // numbered in their order. The constant is class 0.
        let second = || (cone.split()..cone.end()).filter(|&n| mark[n as usize] && cone.is_gate(n));
        let mut ids: std::collections::BTreeMap<Vec<u64>, u32> = std::collections::BTreeMap::new();
        ids.insert(vec![0; v.node(0).len()], 0);
        for n in second() {
            ids.entry(signature(v, n).0).or_insert(NONE);
        }
        let mut c = Classes {
            split: cone.split(),
            class: vec![NONE; cone.len()],
            flip: vec![false; cone.len()],
            members: vec![vec![Lit::FALSE]],
        };
        for n in (1..cone.split()).filter(|&n| mark[n as usize]) {
            let (key, flip) = signature(v, n);
            if let Some(id) = ids.get_mut(&key) {
                if *id == NONE {
                    *id = u32::try_from(c.members.len()).unwrap_or(NONE);
                    c.members.push(Vec::new());
                }
                c.members[*id as usize].push(Lit::new(n, flip));
                c.class[n as usize] = *id;
                c.flip[n as usize] = flip;
            }
        }
        for n in second() {
            let (key, flip) = signature(v, n);
            if let Some(&id) = ids.get(&key)
                && id != NONE
            {
                c.class[n as usize] = id;
                c.flip[n as usize] = flip;
            }
        }
        c
    }

    /// The classes of the digests (`digest(n)`: equal for two nodes that the patterns do not tell
    /// apart up to complement, and whether `n` is complemented) that a node of `asked` has. The
    /// nodes of the first side with such a digest are the members; of the second side only the
    /// nodes of `asked` are in a class.
    pub(crate) fn of_digests(
        cone: &Cone,
        digest: impl Fn(u32) -> (u64, bool),
        asked: &[bool],
    ) -> Classes {
        let mut ids: std::collections::BTreeMap<u64, u32> = std::collections::BTreeMap::new();
        for n in (1..cone.end()).filter(|&n| asked[n as usize]) {
            ids.insert(digest(n).0, NONE);
        }
        ids.insert(digest(0).0, 0);
        let mut c = Classes {
            split: cone.split(),
            class: vec![NONE; cone.len()],
            flip: vec![false; cone.len()],
            members: vec![vec![Lit::FALSE]],
        };
        for n in 1..cone.end() {
            let second = n >= cone.split();
            if second && !asked[n as usize] {
                continue;
            }
            let (d, flip) = digest(n);
            let Some(id) = ids.get_mut(&d) else { continue };
            if !second {
                if *id == NONE {
                    *id = u32::try_from(c.members.len()).unwrap_or(NONE);
                    c.members.push(Vec::new());
                }
                c.members[*id as usize].push(Lit::new(n, flip));
            }
            c.class[n as usize] = *id;
            c.flip[n as usize] = flip;
        }
        c
    }

    /// The class of node `n` and whether it is in it complemented.
    pub(crate) fn of(&self, n: u32) -> (u32, bool) {
        (self.class[n as usize], self.flip[n as usize])
    }

    /// Per class, whether one of `nodes` is in it.
    pub(crate) fn met(&self, nodes: &[u32]) -> Vec<bool> {
        let mut met = vec![false; self.members.len()];
        for &n in nodes {
            let (c, _) = self.of(n);
            if c != NONE {
                met[c as usize] = true;
            }
        }
        met
    }

    /// Splits the classes by one more word of values: the nodes of the first side, and the nodes
    /// `rest` of the second that may still be asked (the class of any other node of the second is
    /// stale afterwards and is never read).
    ///
    /// The new classes of an old class are found from its index, each with its word: a class
    /// splits into a few, so a short list per old class (linked in one table) is searched
    /// instead of an ordered map of all of them. The new classes are numbered in the order of
    /// their first member.
    pub(crate) fn refine(&mut self, v: &Values, rest: impl Iterator<Item = u32>) {
        let mut split = Split::new(self.members.len());
        split.add(0, 0, 0);
        let mut members = vec![vec![Lit::FALSE]];
        for n in 1..self.split {
            let (c, flip) = self.of(n);
            if c == NONE {
                continue;
            }
            let l = Lit::new(n, flip);
            let w = v.word(l, 0);
            let id = if let Some(id) = split.find(c, w) {
                id
            } else {
                let next = u32::try_from(members.len()).unwrap_or(NONE);
                split.add(c, w, next);
                members.push(Vec::new());
                next
            };
            members[id as usize].push(l);
            self.class[n as usize] = id;
        }
        for n in rest {
            debug_assert!(n >= self.split, "a node of the first side is split above");
            let (c, flip) = self.of(n);
            if c != NONE {
                let w = v.word(Lit::new(n, flip), 0);
                self.class[n as usize] = split.find(c, w).unwrap_or(NONE);
            }
        }
        self.members = members;
    }
}

/// The new classes of each old class in a refinement: per old class the head of a list of
/// (word, new class) entries in one table.
struct Split {
    head: Vec<u32>,
    /// The entries: word, new class, next entry of the same old class (`NONE` ends a list).
    entries: Vec<(u64, u32, u32)>,
}

impl Split {
    fn new(classes: usize) -> Split {
        Split {
            head: vec![NONE; classes],
            entries: Vec::new(),
        }
    }

    /// The new class of the members of old class `c` with word `w`.
    fn find(&self, c: u32, w: u64) -> Option<u32> {
        let mut e = *self.head.get(c as usize)?;
        while e != NONE {
            let (word, id, next) = self.entries[e as usize];
            if word == w {
                return Some(id);
            }
            e = next;
        }
        None
    }

    /// Records new class `id` for the members of old class `c` with word `w`.
    fn add(&mut self, c: u32, w: u64, id: u32) {
        let Some(h) = self.head.get_mut(c as usize) else {
            return;
        };
        let e = u32::try_from(self.entries.len()).unwrap_or(NONE);
        self.entries.push((w, id, *h));
        *h = e;
    }
}
