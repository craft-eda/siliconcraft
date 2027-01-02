//! One walk over an instance tree, for every form of the design.
//!
//! A form (the design, the Bit IR, the Word IR) says its tops and the instances of a module
//! ([`HierSource`]). Four functions read the tree from that:
//!
//! - [`occurrences`] lists every occurrence of every module, depth first, instances in their
//!   order. The table grows with the number of occurrences.
//! - [`occurrence_counts`] counts the occurrences of each module on the definition graph, with
//!   no table of occurrences.
//! - [`by_depth`] groups the modules by height on the definition graph, leaves first.
//! - [`callee_first`] lists the modules reached from given roots, each after the modules it
//!   instantiates, from a function that gives the child modules of a module (no [`HierSource`]
//!   needed, so no list of leaf cells).
//!
//! On a hierarchy with a loop (a verifier error) the walk cuts an instance per path and the
//! graph functions cut the edges that close a loop in their own depth-first order, so
//! [`occurrence_counts`] and the walk may differ; on a tree they agree.
//!
//! An instance of a module that is on its own path would make the tree infinite. The walk and
//! the graph functions leave such an instance out; [`occurrences`] records each one
//! ([`Occurrences::cuts`]), so nothing is dropped without a trace.
//!
//! Parallelism: the walk is inherently ordered (depth first, ids in visit order), and its cost
//! is one call of [`HierSource::instances`] and a few vector pushes per occurrence, small next
//! to the work any caller does for an occurrence. The graph functions cost one call per
//! module. Peak memory of the walk is the table plus the depth times the largest instance list.

use std::collections::{BTreeMap, BTreeSet};
use std::vec::IntoIter;

use craft_core::hier_name::{self, HierPath, SegError};
use craft_core::id::{InstId, ModuleId};

use crate::design::Design;
use crate::tables::MasterRef;

/// The parent of a top occurrence in [`Occurrences::parents`].
pub const NO_PARENT: u32 = u32::MAX;

/// A form of the design that has an instance tree.
pub trait HierSource {
    /// A module of the form. Small and ordered, so maps over modules are deterministic.
    type Module: Copy + Ord;

    /// The top modules, in order. Each is the root of one tree.
    fn tops(&self) -> Vec<Self::Module>;

    /// The instances of module `m`, in instance order: the name and the module it
    /// instantiates, `None` for a leaf cell (a library cell), which has no occurrence.
    fn instances(&self, m: Self::Module) -> Vec<(&str, Option<Self::Module>)>;
}

/// The text of a name in [`Occurrences`]: a range of its shared text, no allocation per name.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct NameRef {
    start: usize,
    len: usize,
}

/// Why the walk left an instance out.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CutKind {
    /// Its module is on its own path: the tree would be infinite.
    OnPath,
    /// Its module is already in the table ([`occurrences_once`] only).
    Repeat,
}

/// An instance the walk left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cut<M> {
    /// Why it was left out.
    pub kind: CutKind,
    /// The module the instance instantiates.
    pub module: M,
    /// The occurrence that holds the instance; [`NO_PARENT`] for a top that is listed twice
    /// ([`occurrences_once`] only), with an empty name.
    pub parent: u32,
    /// The instance name.
    pub name: NameRef,
    /// The number of occurrences made before this instance was met: where it stands in the
    /// order of the walk.
    pub at: u32,
}

/// Every occurrence of every module below the tops, depth first, instances in their order. The
/// vectors are indexed by occurrence; occurrence ids are the visit order.
#[derive(Clone, Debug)]
pub struct Occurrences<M> {
    module: Vec<M>,
    parent: Vec<u32>,
    name: Vec<NameRef>,
    text: String,
    cuts: Vec<Cut<M>>,
}

impl<M: Copy> Occurrences<M> {
    /// The number of occurrences, the tops included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.module.len()
    }

    /// No occurrence (no top).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.module.is_empty()
    }

    /// The module of each occurrence.
    #[must_use]
    pub fn modules(&self) -> &[M] {
        &self.module
    }

    /// The parent occurrence of each occurrence, [`NO_PARENT`] for a top.
    #[must_use]
    pub fn parents(&self) -> &[u32] {
        &self.parent
    }

    /// The name of occurrence `o`: the instance name, empty for a top.
    ///
    /// # Panics
    /// Panics when `o` is not an occurrence.
    #[must_use]
    pub fn name(&self, o: u32) -> &str {
        self.text_of(self.name[o as usize])
    }

    /// The text of a name of this table.
    #[must_use]
    pub fn text_of(&self, n: NameRef) -> &str {
        &self.text[n.start..n.start + n.len]
    }

    /// The instances left out because their module is on their own path, in walk order.
    #[must_use]
    pub fn cuts(&self) -> &[Cut<M>] {
        &self.cuts
    }

    /// The instance path of occurrence `o`, empty for a top.
    ///
    /// # Errors
    /// [`SegError`] when an instance name on the path is empty or has a `/`.
    ///
    /// # Panics
    /// Panics when `o` is not an occurrence.
    pub fn path(&self, o: u32) -> Result<HierPath, SegError> {
        self.path_to(o, None)
    }

    /// The path of the instance `leaf` held by occurrence `o`.
    ///
    /// # Errors
    /// As [`Occurrences::path`].
    #[doc(hidden)]
    pub fn path_of_cut(&self, c: &Cut<M>) -> Result<HierPath, SegError> {
        if c.parent == NO_PARENT {
            return Ok(HierPath::root());
        }
        self.path_to(c.parent, Some(self.text_of(c.name)))
    }

    /// The instance names from the top to occurrence `o`, each followed by `sep`: `a.b.` for the
    /// occurrence `b` in `a` with `sep` `.`. Empty for a top. Unchecked text.
    ///
    /// # Panics
    /// Panics when `o` is not an occurrence.
    #[must_use]
    pub fn joined(&self, mut o: u32, sep: &str) -> String {
        let mut names = Vec::new();
        while self.parent[o as usize] != NO_PARENT {
            names.push(self.name(o));
            o = self.parent[o as usize];
        }
        let mut out = String::new();
        for n in names.into_iter().rev() {
            out.push_str(n);
            out.push_str(sep);
        }
        out
    }

    /// The path prefix of every occurrence, by occurrence: the instance names from the top,
    /// each followed by the separator (`a/b/` for the occurrence `b` in `a`), empty for a top.
    /// One pass, each prefix is its parent's prefix and the name: a parent comes before its
    /// children in the table. Unchecked text, like [`Occurrences::joined`].
    #[must_use]
    pub fn prefixes(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(self.len());
        for (o, &p) in (0u32..).zip(&self.parent) {
            let prefix = if p == NO_PARENT {
                String::new()
            } else {
                hier_name::scope_prefix_parts(&out[p as usize], self.name(o)).concat()
            };
            out.push(prefix);
        }
        out
    }

    fn path_to(&self, mut o: u32, leaf: Option<&str>) -> Result<HierPath, SegError> {
        let mut parts: Vec<&str> = leaf.into_iter().collect();
        while self.parent[o as usize] != NO_PARENT {
            parts.push(self.name(o));
            o = self.parent[o as usize];
        }
        parts.reverse();
        parts.into_iter().try_fold(HierPath::root(), |p, n| {
            hier_name::seg(n).map(|s| p.join(s))
        })
    }
}

/// The occurrences below the tops of `s`: a depth-first walk, a top first and then its
/// instances in order, each followed by everything below it. A leaf cell has no occurrence. An
/// instance of a module on its own path is left out and recorded in [`Occurrences::cuts`].
#[must_use]
pub fn occurrences<S: HierSource>(s: &S) -> Occurrences<S::Module> {
    walk(s, false)
}

/// Like [`occurrences`], but each module is expanded once: an instance of a module that is
/// already in the table is left out and recorded as [`CutKind::Repeat`]. The table has at most
/// one occurrence per module, so its size is the size of the definition graph, whatever the
/// sharing. For a hierarchy that is a tree it is the same table as [`occurrences`].
#[must_use]
pub fn occurrences_once<S: HierSource>(s: &S) -> Occurrences<S::Module> {
    walk(s, true)
}

/// A frame of the walk: the occurrence, its module and the instances of the module still to visit.
type WalkFrame<'a, M> = (u32, M, IntoIter<(&'a str, Option<M>)>);

fn walk<S: HierSource>(s: &S, once: bool) -> Occurrences<S::Module> {
    let mut seen: BTreeSet<S::Module> = BTreeSet::new();
    let mut out = Occurrences {
        module: Vec::new(),
        parent: Vec::new(),
        name: Vec::new(),
        text: String::new(),
        cuts: Vec::new(),
    };
    for top in s.tops() {
        let mut on_path: BTreeSet<S::Module> = BTreeSet::new();
        if once && !seen.insert(top) {
            let at = next_id(&out);
            let name = intern(&mut out.text, "");
            out.cuts.push(Cut {
                kind: CutKind::Repeat,
                module: top,
                parent: NO_PARENT,
                name,
                at,
            });
            continue;
        }
        let root = push(&mut out, top, NO_PARENT, "");
        on_path.insert(top);
        let mut stack: Vec<WalkFrame<'_, S::Module>> =
            vec![(root, top, s.instances(top).into_iter())];
        while let Some((o, m, it)) = stack.last_mut() {
            let (o, m) = (*o, *m);
            let Some((name, child)) = it.next() else {
                on_path.remove(&m);
                stack.pop();
                continue;
            };
            let Some(c) = child else { continue };
            let kind = if on_path.contains(&c) {
                Some(CutKind::OnPath)
            } else if once && !seen.insert(c) {
                Some(CutKind::Repeat)
            } else {
                None
            };
            if let Some(kind) = kind {
                let at = next_id(&out);
                let name = intern(&mut out.text, name);
                out.cuts.push(Cut {
                    kind,
                    module: c,
                    parent: o,
                    name,
                    at,
                });
                continue;
            }
            let id = push(&mut out, c, o, name);
            on_path.insert(c);
            stack.push((id, c, s.instances(c).into_iter()));
        }
    }
    out
}

fn intern(text: &mut String, name: &str) -> NameRef {
    let start = text.len();
    text.push_str(name);
    NameRef {
        start,
        len: name.len(),
    }
}

/// The id the next occurrence of `out` gets. A table of `u32::MAX` occurrences (more than 80 GiB
/// of rows) is never built, so the id saturates only at a size the walk cannot reach; a debug
/// build asserts it.
fn next_id<M>(out: &Occurrences<M>) -> u32 {
    let id = u32::try_from(out.module.len()).unwrap_or(NO_PARENT);
    debug_assert!(id != NO_PARENT, "the occurrence table has u32::MAX entries");
    id
}

fn push<M: Copy>(out: &mut Occurrences<M>, m: M, parent: u32, name: &str) -> u32 {
    let id = next_id(out);
    let n = intern(&mut out.text, name);
    out.module.push(m);
    out.parent.push(parent);
    out.name.push(n);
    id
}

/// The definition graph below the tops: the modules in post order (a module after every module
/// it instantiates) and the module instances of each, one entry per instance, an instance that
/// closes a loop left out.
/// The modules of [`graph`] in post order and the module instances of each.
type Graph<M> = (Vec<M>, BTreeMap<M, Vec<M>>);

fn graph<S: HierSource>(s: &S) -> Graph<S::Module> {
    let mut edges: BTreeMap<S::Module, Vec<S::Module>> = BTreeMap::new();
    let mut post = Vec::new();
    let mut open: BTreeSet<S::Module> = BTreeSet::new();
    for top in s.tops() {
        if edges.contains_key(&top) {
            continue;
        }
        edges.insert(top, Vec::new());
        open.insert(top);
        let mut stack = vec![(top, kids(s, top).into_iter())];
        while let Some((m, it)) = stack.last_mut() {
            let m = *m;
            let Some(c) = it.next() else {
                open.remove(&m);
                post.push(m);
                stack.pop();
                continue;
            };
            if open.contains(&c) {
                continue;
            }
            if let Some(list) = edges.get_mut(&m) {
                list.push(c);
            }
            if let std::collections::btree_map::Entry::Vacant(e) = edges.entry(c) {
                e.insert(Vec::new());
                open.insert(c);
                stack.push((c, kids(s, c).into_iter()));
            }
        }
    }
    (post, edges)
}

fn kids<S: HierSource>(s: &S, m: S::Module) -> Vec<S::Module> {
    s.instances(m).into_iter().filter_map(|(_, c)| c).collect()
}

/// The number of occurrences of each module below the tops, from the definition graph: parents
/// before children, no table of occurrences. A top counts once. A module the tops do not reach
/// has no entry. Counts saturate at `u64::MAX`.
#[must_use]
pub fn occurrence_counts<S: HierSource>(s: &S) -> BTreeMap<S::Module, u64> {
    let (post, edges) = graph(s);
    let mut count: BTreeMap<S::Module, u64> = post.iter().map(|&m| (m, 0)).collect();
    for top in s.tops() {
        if let Some(c) = count.get_mut(&top) {
            *c += 1;
        }
    }
    for m in post.iter().rev() {
        let n = count.get(m).copied().unwrap_or(0);
        for c in edges.get(m).into_iter().flatten() {
            if let Some(slot) = count.get_mut(c) {
                *slot = slot.saturating_add(n);
            }
        }
    }
    count
}

/// The modules reached from `roots`, each after every module it instantiates (post order of a
/// depth first walk of the definition graph, roots and children in the order given). `children`
/// gives the modules a module instantiates, one entry per instance. An instance that closes a
/// loop is left out, like in [`by_depth`].
#[must_use]
pub fn callee_first<M: Copy + Ord>(roots: Vec<M>, children: impl Fn(M) -> Vec<M>) -> Vec<M> {
    struct Adapter<M, F>(Vec<M>, F);
    impl<M: Copy + Ord, F: Fn(M) -> Vec<M>> HierSource for Adapter<M, F> {
        type Module = M;
        fn tops(&self) -> Vec<M> {
            self.0.clone()
        }
        fn instances(&self, m: M) -> Vec<(&str, Option<M>)> {
            (self.1)(m).into_iter().map(|c| ("", Some(c))).collect()
        }
    }
    graph(&Adapter(roots, children)).0
}

/// The modules below the tops by height on the definition graph: level 0 has the modules with
/// no module instance, level `k` the modules whose tallest child is at level `k - 1`. Modules
/// of a level are in ascending order. Every module comes after all it instantiates.
#[must_use]
pub fn by_depth<S: HierSource>(s: &S) -> Vec<Vec<S::Module>> {
    let (post, edges) = graph(s);
    let mut level: BTreeMap<S::Module, usize> = BTreeMap::new();
    let mut levels: Vec<Vec<S::Module>> = Vec::new();
    for &m in &post {
        let h = edges
            .get(&m)
            .into_iter()
            .flatten()
            .map(|c| level.get(c).map_or(0, |l| l + 1))
            .max()
            .unwrap_or(0);
        level.insert(m, h);
        if levels.len() <= h {
            levels.resize(h + 1, Vec::new());
        }
        levels[h].push(m);
    }
    for l in &mut levels {
        l.sort_unstable();
    }
    levels
}

/// The instance tree of a [`Design`]: the instances of each module, grouped once, so one call
/// of [`HierSource::instances`] costs the instances of that module. Built in one pass over the
/// instance table. Only the top the design names is a top; dead instances are not in the tree.
pub struct DesignHier<'a> {
    d: &'a Design,
    by_module: Vec<Vec<u32>>,
    /// The name inside its module of each instance that lies in a scope: the path of the scope
    /// and its local name.
    scoped: std::collections::BTreeMap<u32, String>,
}

impl<'a> DesignHier<'a> {
    /// Groups the live instances of `d` by module.
    #[must_use]
    pub fn new(d: &'a Design) -> Self {
        let mut by_module: Vec<Vec<u32>> = vec![Vec::new(); d.modules.len() as usize];
        for i in 0..d.insts.len() {
            if d.insts.is_alive(InstId::new(i)) {
                by_module[d.insts.parent.get(i).index()].push(i);
            }
        }
        let scoped = (0..d.insts.len())
            .filter(|&i| {
                d.insts.is_alive(InstId::new(i))
                    && !d.insts.scope.get(i).is_root()
                    && matches!(*d.insts.master.get(i), MasterRef::Module(_))
            })
            .map(|i| (i, d.inst_name(i).into_owned()))
            .collect();
        Self {
            d,
            by_module,
            scoped,
        }
    }
}

impl HierSource for DesignHier<'_> {
    type Module = ModuleId;

    fn tops(&self) -> Vec<ModuleId> {
        self.d.top.into_iter().collect()
    }

    fn instances(&self, m: ModuleId) -> Vec<(&str, Option<ModuleId>)> {
        self.by_module[m.index()]
            .iter()
            .map(|&i| {
                let name = self
                    .scoped
                    .get(&i)
                    .map_or_else(|| self.d.inst_local(i), String::as_str);
                let child = match *self.d.insts.master.get(i) {
                    MasterRef::Module(c) => Some(c),
                    MasterRef::LibCell(_) => None,
                };
                (name, child)
            })
            .collect()
    }
}

impl Design {
    /// The instance tree of this design as a [`HierSource`].
    #[must_use]
    pub fn hier(&self) -> DesignHier<'_> {
        DesignHier::new(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree by module number: the instances of each module.
    struct Tree(Vec<Vec<(&'static str, Option<u32>)>>);

    impl HierSource for Tree {
        type Module = u32;

        fn tops(&self) -> Vec<u32> {
            vec![0]
        }

        fn instances(&self, m: u32) -> Vec<(&str, Option<u32>)> {
            self.0[m as usize].clone()
        }
    }

    /// Module 0 holds 1 as `a` and 2 as `b`; 1 holds 2 as `c` (so 2 is held twice) and a cell;
    /// 2 holds 3 as `d`.
    fn tree() -> Tree {
        Tree(vec![
            vec![("a", Some(1)), ("b", Some(2))],
            vec![("c", Some(2)), ("cell", None)],
            vec![("d", Some(3))],
            vec![],
        ])
    }

    #[test]
    fn prefixes_are_the_names_from_the_top_each_followed_by_the_separator() {
        let occ = occurrences(&tree());
        assert_eq!(
            occ.prefixes(),
            ["", "a/", "a/c/", "a/c/d/", "b/", "b/d/"],
            "depth first, every occurrence"
        );
        let once = occurrences_once(&tree());
        assert_eq!(once.modules(), [0, 1, 2, 3]);
        assert_eq!(once.prefixes(), ["", "a/", "a/c/", "a/c/d/"]);
    }

    #[test]
    fn a_module_held_twice_is_met_first_inside_the_earlier_instance() {
        let once = occurrences_once(&tree());
        assert_eq!(once.parents(), [NO_PARENT, 0, 1, 2]);
        assert_eq!(once.cuts().len(), 1);
        assert!(once.cuts().iter().all(|c| c.kind == CutKind::Repeat));
    }
}
