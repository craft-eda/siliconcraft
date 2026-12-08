//! The maximum fanout-free cone of the Aig package, read only: the one copy of the two mark
//! rules of the `dar` decisions.
//!
//! Source: ABC `src/aig/aig/aigMffc.c` (`Aig_NodeMffcLabelCut`, `Aig_NodeMffcSupp`) and
//! `aigUtil.c` (`Aig_NodeDeref_rec`, `Aig_NodeRef_rec`), `berkeley-abc/abc` at
//! `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
//!
//! ABC dereferences the cone in the network and labels nodes with the traversal id of the
//! network. [`AigMffc`] holds the same two things itself: the temporary reference changes and the
//! labels are sparse maps of the nodes one walk touches ([`IdMap`]), cleared at the start of a
//! walk. The network is read through `&S` only, so two threads may evaluate different roots of
//! one network at once, each with its own [`AigMffc`]. What a walk costs is the size of its cone
//! (and of the support that [`AigMffc::supp`] visits, and the depth of the walk for its stack);
//! nothing in the scratch is the size of the design, and a scratch keeps the size of the largest
//! walk it saw. The walks have no recursion: a deep cone does not use the stack of the thread.
//!
//! The two rules differ in what they label (the walks stop where
//! [`super::aigpkg`] stops them, a node of another region, a node a role holds, a frozen node):
//! - [`AigMffc::label`] (`Aig_NodeMffcLabelCut`, the rule above a given cut) labels the cone and
//!   nothing else;
//! - [`AigMffc::supp`] (`Aig_NodeMffcSupp`, the rule of a cone not looked at below a level)
//!   labels every node its support walk visits: the cone and the support (the nodes where the
//!   walk stopped).
//!
//! `AigPackage::aig_mffc_label` and `AigPackage::aig_mffc_supp` are the same two
//! walks on the network itself, as ABC runs them; they are the reference of the tests.

use super::aigpkg::mffc_stops;
use crate::network::LocalLit;
use crate::sparse::IdMap;
use crate::storage::{Obj, Storage};

/// The scratch of the cone walks: the labels of the last walk and the temporary reference changes
/// of the running one.
#[derive(Clone, Debug, Default)]
pub struct AigMffc {
    delta: IdMap<i32>,
    marks: IdMap<bool>,
    /// The frames of the dereference and the nodes still to visit of the support walk.
    frames: Vec<Frame>,
    work: Vec<u32>,
}

impl AigMffc {
    /// A scratch with no label.
    #[must_use]
    pub fn new() -> AigMffc {
        AigMffc::default()
    }

    /// Whether `id` carries a label of the last walk (`Aig_ObjIsTravIdCurrent`).
    #[must_use]
    pub fn contains(&self, id: u32) -> bool {
        self.marks.contains(id)
    }

    /// `Aig_NodeMffcLabelCut`: labels the cone of `root` above `leaves` (their references are
    /// raised by one meanwhile) and returns its size. Inputs are not labelled.
    pub fn label<S: Storage>(&mut self, s: &S, root: u32, leaves: &[u32]) -> u32 {
        self.marks.clear();
        self.delta.clear();
        for &l in leaves {
            *self.delta.entry(l) += 1;
        }
        let tag = s.tag(root);
        let count = self.deref(s, root, 0, tag, true);
        self.delta.clear();
        count
    }

    /// `Aig_NodeMffcSupp`: the size of the cone of `root` that nothing outside uses, not looking
    /// below `level_min` (0: no limit), and its support, in the order of the walk. The labels are
    /// the cone and the support.
    pub fn supp<S: Storage>(&mut self, s: &S, root: u32, level_min: u32) -> (u32, Vec<u32>) {
        self.marks.clear();
        self.delta.clear();
        let mut supp = Vec::new();
        if !s.is_and(root) {
            if s.obj(root) == Obj::Input {
                supp.push(root);
            }
            return (0, supp);
        }
        let tag = s.tag(root);
        let count = self.deref(s, root, level_min, tag, false);
        self.supp_rec(s, root, level_min, tag, &mut supp);
        self.delta.clear();
        (count, supp)
    }

    /// The references of `id`: the readers and the changes of the running walk.
    fn refs<S: Storage>(&self, s: &S, id: u32) -> i64 {
        s.refs(id) + i64::from(self.delta.get(id).unwrap_or(0))
    }

    /// Opens the node `id` for the dereference: its fanins (a buffer has one) and, when `label`,
    /// its label. `None` for a node that is neither a gate nor a buffer (nothing to remove).
    fn open<S: Storage>(&mut self, s: &S, id: u32, label: bool) -> Option<Frame> {
        let (fanins, n) = match s.obj(id) {
            Obj::And(f) => (f, 2),
            Obj::Buf(l) => ([l, l], 1),
            _ => return None,
        };
        if label {
            self.marks.insert(id, true);
        }
        Some(Frame {
            fanins,
            n,
            next: 0,
            count: 0,
        })
    }

    /// `Aig_NodeDeref_rec`: removes the references of the cone of `root` down to the nodes that
    /// keep one (nodes at or below `level_min` are kept when it is not 0); the nodes it passes
    /// are the nodes `Aig_NodeRefLabel_rec` labels, so `label` labels them here. The recursion
    /// of ABC is a stack of frames in the scratch, the first fanin first, so a deep cone does
    /// not use the stack of the thread.
    fn deref<S: Storage>(
        &mut self,
        s: &S,
        root: u32,
        level_min: u32,
        tag: u32,
        label: bool,
    ) -> u32 {
        let Some(first) = self.open(s, root, label) else {
            return 0;
        };
        self.frames.clear();
        self.frames.push(first);
        loop {
            let Some(top) = self.frames.last_mut() else {
                return 0;
            };
            if top.next < top.n {
                let n = top.fanins[usize::from(top.next)].node();
                top.next += 1;
                *self.delta.entry(n) -= 1;
                if self.refs(s, n) == 0
                    && (level_min == 0 || s.level(n) > level_min)
                    && !mffc_stops(s, n, tag)
                    && let Some(child) = self.open(s, n, label)
                {
                    self.frames.push(child);
                }
            } else {
                let Some(done) = self.frames.pop() else {
                    return 0;
                };
                // a buffer is no node of the cone, a gate is one
                let total = done.count + u32::from(done.n == 2);
                match self.frames.last_mut() {
                    Some(parent) => parent.count += total,
                    None => return total,
                }
            }
        }
    }

    /// The support walk of `Aig_NodeMffcSupp`: labels every node it visits, the first fanin
    /// first, on a stack of the scratch.
    fn supp_rec<S: Storage>(
        &mut self,
        s: &S,
        root: u32,
        level_min: u32,
        tag: u32,
        supp: &mut Vec<u32>,
    ) {
        self.work.clear();
        self.work.push(root);
        while let Some(id) = self.work.pop() {
            if self.marks.contains(id) {
                continue;
            }
            self.marks.insert(id, true);
            let f = s.and_fanins(id);
            if id != root
                && (f.is_none()
                    || self.refs(s, id) > 0
                    || s.level(id) <= level_min
                    || mffc_stops(s, id, tag))
            {
                supp.push(id);
                continue;
            }
            if let Some(f) = f {
                self.work.push(f[1].node());
                self.work.push(f[0].node());
            }
        }
    }
}

/// A node of the cone being dereferenced: its fanins, how many are done and what they counted.
#[derive(Copy, Clone, Debug)]
struct Frame {
    fanins: [LocalLit; 2],
    n: u8,
    next: u8,
    count: u32,
}
