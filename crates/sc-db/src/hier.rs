//! Reading a uniquified hierarchy as one flat netlist.
//!
//! A design is uniquified when every module has at most one instance (see
//! [`uniquify`](crate::uniquify())). Then the path of a module from the top is unique, and a
//! flat name is that path joined with the name of the object. [`module_prefixes`] gives the path
//! of each module; [`join_nets`] joins the nets on the two sides of every module boundary.
//! Placement and timing both read a design this way.

use sc_core::hier_name;
use sc_core::id::{InstId, ModuleId, PinId, PortId};

use crate::design::Design;
use crate::occurrence::{HierSource, NO_PARENT, Occurrences, occurrences_once};
use crate::tables::MasterRef;
use std::collections::BTreeSet;

/// Storage hooks for the existing hierarchy walk. A caller may pre-admit these
/// named requests without adding a budget dependency to the database.
pub trait HierarchyStorage<E> {
    /// Create a fresh vector with room for the complete named extent.
    ///
    /// # Errors
    /// The caller's allocation failure.
    fn vector<T>(&self, n: usize, site: &'static str) -> Result<Vec<T>, E>;
    /// Copy the concatenated parts into a fresh string.
    ///
    /// # Errors
    /// The caller's allocation or capacity failure.
    fn text(&self, parts: &[&str], site: &'static str) -> Result<String, E>;
    /// Reserve the fresh boundary-port map once, before inserting any key.
    ///
    /// # Errors
    /// The caller's allocation failure.
    fn boundary_map(
        &self,
        map: &mut std::collections::HashMap<(ModuleId, u32, i32), u32>,
        n: usize,
    ) -> Result<(), E>;
    /// Authorize a write before any collection could grow.
    ///
    /// # Errors
    /// The caller's capacity failure.
    fn room(
        &self,
        len: usize,
        additional: usize,
        limit: usize,
        site: &'static str,
    ) -> Result<(), E>;
}

/// Ordinary allocation for the legacy checked and unchecked entry points.
pub struct UnboundedStorage;
impl<E> HierarchyStorage<E> for UnboundedStorage {
    fn vector<T>(&self, n: usize, _: &'static str) -> Result<Vec<T>, E> {
        Ok(Vec::with_capacity(n))
    }
    fn text(&self, parts: &[&str], _: &'static str) -> Result<String, E> {
        Ok(parts.concat())
    }
    fn boundary_map(
        &self,
        _: &mut std::collections::HashMap<(ModuleId, u32, i32), u32>,
        _: usize,
    ) -> Result<(), E> {
        Ok(())
    }
    fn room(&self, _: usize, _: usize, _: usize, _: &'static str) -> Result<(), E> {
        Ok(())
    }
}

/// A module with a second instance, or an instance inside it, which makes the hierarchy not a
/// tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedModule {
    /// The flat name of the first instance that reaches a module for the second time.
    pub inst: String,
    /// The name of that module.
    pub module: String,
    /// The number of such instances in all.
    pub count: u32,
}

/// A shared module or a caller's interrupted hierarchy walk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrefixError<E> {
    /// The hierarchy is not a tree.
    Shared(SharedModule),
    /// The caller stopped the walk.
    Check(E),
}

/// The path prefix of each module reached from the top: `""` for the top module, `"u1/"` for the
/// module of instance `u1`, `None` for a module the top does not reach. The vector is indexed by
/// module.
///
/// Modules are visited in a depth-first walk (the one of [`crate::occurrence`]); the instances of
/// one module in ID order. Without a top module no module is reached.
///
/// # Errors
/// [`SharedModule`] when a module is reached twice. It names the first instance of the depth-first
/// walk that reaches an already reached module, and counts all of them. The checked variants
/// walk in the same order and name the same instance.
pub fn module_prefixes(d: &Design) -> Result<Vec<Option<String>>, SharedModule> {
    let mut prefix: Vec<Option<String>> = vec![None; d.modules.len() as usize];
    let tree = d.hier();
    // Each module once, so the table is as big as the definition graph: the first instance that
    // is left out is the first that reaches a module for the second time.
    let occ = occurrences_once(&tree);
    if let Some(c) = occ.cuts().first() {
        let leaf = occ.text_of(c.name);
        let module = Some(c.module);
        let base = if c.parent == NO_PARENT {
            String::new()
        } else {
            scope_text(&occ, c.parent)
        };
        // Every instance that reaches a module that the walk had reached: all instances of the
        // modules that the tops reach, less one for each module reached the first time.
        let reached: BTreeSet<ModuleId> = occ.modules().iter().copied().collect();
        let edges: usize = reached
            .iter()
            .map(|&m| {
                tree.instances(m)
                    .iter()
                    .filter(|(_, c)| c.is_some())
                    .count()
            })
            .sum();
        let count = edges + 1 - reached.len();
        return Err(SharedModule {
            inst: format!("{base}{leaf}"),
            module: module.map_or_else(String::new, |m| {
                d.names.get(d.modules.name.get(m.raw()).raw()).to_string()
            }),
            count: u32::try_from(count).unwrap_or(u32::MAX),
        });
    }
    for (o, m) in (0u32..).zip(occ.modules()) {
        prefix[m.index()] = Some(scope_text(&occ, o));
    }
    Ok(prefix)
}

/// The prefix text of occurrence `o`: `""` for a top, `u1/` for the instance `u1` of a top. A
/// name with a `/` is not checked here (see [`module_prefixes_with_storage`]).
fn scope_text(occ: &Occurrences<ModuleId>, o: u32) -> String {
    let mut names = Vec::new();
    let mut at = o;
    while occ.parents()[at as usize] != NO_PARENT {
        names.push(occ.name(at));
        at = occ.parents()[at as usize];
    }
    let mut out = String::new();
    for n in names.into_iter().rev() {
        out.extend(hier_name::scope_prefix_parts("", n)[1..].iter().copied());
    }
    out
}

/// Reads module prefixes, checking before allocations and at each row and hierarchy edge.
/// String copies and allocation are checked at their boundaries. The walk is depth first, as in
/// [`module_prefixes`], so a shared module is reported the same way.
///
/// # Errors
/// [`PrefixError::Shared`] for a shared module, or [`PrefixError::Check`] carrying the
/// caller's error unchanged.
#[doc(hidden)]
pub fn module_prefixes_checked<E>(
    d: &Design,
    check: impl FnMut() -> Result<(), E>,
) -> Result<Vec<Option<String>>, PrefixError<E>> {
    module_prefixes_with_storage(d, check, &UnboundedStorage)
}

/// The same prefix walk with explicit named storage requests.
///
/// # Errors
/// A shared module, or the caller's check or storage error unchanged.
#[allow(
    clippy::too_many_lines,
    reason = "one ordered hierarchy walk with explicit storage and write checks"
)]
pub fn module_prefixes_with_storage<E>(
    d: &Design,
    mut check: impl FnMut() -> Result<(), E>,
    storage: &impl HierarchyStorage<E>,
) -> Result<Vec<Option<String>>, PrefixError<E>> {
    let mut check = || check().map_err(PrefixError::Check);
    check()?;
    let modules = d.modules.len() as usize;
    let mut prefix: Vec<Option<String>> = storage
        .vector(modules, "hierarchy.prefix")
        .map_err(PrefixError::Check)?;
    for _ in 0..d.modules.len() {
        check()?;
        storage
            .room(
                prefix.len(),
                1,
                modules.min(prefix.capacity()),
                "hierarchy.prefix",
            )
            .map_err(PrefixError::Check)?;
        prefix.push(None);
    }
    let Some(top) = d.top else {
        return Ok(prefix);
    };
    check()?;
    let mut by_module: Vec<Vec<u32>> = storage
        .vector(modules, "hierarchy.adjacency")
        .map_err(PrefixError::Check)?;
    let mut children = storage
        .vector(modules, "hierarchy.child_counts")
        .map_err(PrefixError::Check)?;
    for _ in 0..d.modules.len() {
        check()?;
        storage
            .room(
                by_module.len(),
                1,
                modules.min(by_module.capacity()),
                "hierarchy.adjacency",
            )
            .map_err(PrefixError::Check)?;
        storage
            .room(
                children.len(),
                1,
                modules.min(children.capacity()),
                "hierarchy.child_counts",
            )
            .map_err(PrefixError::Check)?;
        by_module.push(Vec::new());
        children.push(0usize);
    }
    for i in 0..d.insts.len() {
        check()?;
        if d.insts.is_alive(InstId::new(i)) {
            storage
                .room(
                    children[d.insts.parent.get(i).index()],
                    1,
                    d.insts.len() as usize,
                    "hierarchy.child_counts",
                )
                .map_err(PrefixError::Check)?;
            children[d.insts.parent.get(i).index()] += 1;
        }
    }
    for (row, &n) in by_module.iter_mut().zip(&children) {
        check()?;
        *row = storage
            .vector(n, "hierarchy.children")
            .map_err(PrefixError::Check)?;
    }
    for i in 0..d.insts.len() {
        check()?;
        if d.insts.is_alive(InstId::new(i)) {
            let parent = d.insts.parent.get(i).index();
            storage
                .room(
                    by_module[parent].len(),
                    1,
                    children[parent].min(by_module[parent].capacity()),
                    "hierarchy.children",
                )
                .map_err(PrefixError::Check)?;
            by_module[parent].push(i);
        }
    }
    prefix[top.index()] = Some(String::new());
    // A depth-first walk: a module is entered when its first instance is met, and its own
    // instances come before the next instance of its parent. A frame is the module, the next
    // instance to read and the prefix text of the module.
    let mut stack: Vec<(ModuleId, usize, String)> = storage
        .vector(modules, "hierarchy.stack")
        .map_err(PrefixError::Check)?;
    let base = storage
        .text(&[""], "hierarchy.base")
        .map_err(PrefixError::Check)?;
    storage
        .room(
            stack.len(),
            1,
            modules.min(stack.capacity()),
            "hierarchy.stack",
        )
        .map_err(PrefixError::Check)?;
    stack.push((top, 0, base));
    let mut shared: Option<SharedModule> = None;
    while let Some((m, next, base)) = stack.last_mut() {
        check()?;
        let Some(&i) = by_module[m.index()].get(*next) else {
            stack.pop();
            continue;
        };
        *next += 1;
        let MasterRef::Module(sub) = *d.insts.master.get(i) else {
            continue;
        };
        let name = d.names.get(d.insts.name.get(i).raw());
        if prefix[sub.index()].is_some() {
            match &mut shared {
                None => {
                    shared = Some(SharedModule {
                        inst: storage
                            .text(&[base, name], "hierarchy.shared_instance")
                            .map_err(PrefixError::Check)?,
                        module: storage
                            .text(
                                &[d.names.get(d.modules.name.get(sub.raw()).raw())],
                                "hierarchy.shared_module",
                            )
                            .map_err(PrefixError::Check)?,
                        count: 1,
                    });
                }
                Some(s) => s.count += 1,
            }
        } else {
            // The text is the flat name of the scope, for readers of a design that may not be
            // flattened yet. A name with a `/` is not checked here: it reads as a deeper
            // prefix, which is the flat name the objects of the scope would have, and
            // `flatten` refuses such a name (`DB0024`) before it records a hierarchy.
            let text = storage
                .text(
                    &hier_name::scope_prefix_parts(base, name),
                    "hierarchy.prefix_text",
                )
                .map_err(PrefixError::Check)?;
            let frame_text = storage
                .text(&[&text], "hierarchy.base")
                .map_err(PrefixError::Check)?;
            prefix[sub.index()] = Some(text);
            storage
                .room(
                    stack.len(),
                    1,
                    modules.min(stack.capacity()),
                    "hierarchy.stack",
                )
                .map_err(PrefixError::Check)?;
            stack.push((sub, 0, frame_text));
        }
    }
    check()?;
    shared.map_or(Ok(prefix), |s| Err(PrefixError::Shared(s)))
}

/// Net classes: nets that a module boundary joins. The class of a set of nets is its lowest net
/// ID, so the name of the joined net is the name of its lowest-numbered member.
#[derive(Clone, Debug)]
pub struct NetClasses {
    parent: Vec<u32>,
}

impl NetClasses {
    /// `n` nets, each in a class of its own.
    #[must_use]
    pub fn new(n: u32) -> Self {
        match Self::new_checked(n, &mut || Ok::<(), std::convert::Infallible>(())) {
            Ok(classes) => classes,
            Err(never) => match never {},
        }
    }

    fn new_checked<E>(n: u32, check: &mut impl FnMut() -> Result<(), E>) -> Result<Self, E> {
        Self::new_with_storage(n, check, &UnboundedStorage)
    }

    fn new_with_storage<E>(
        n: u32,
        check: &mut impl FnMut() -> Result<(), E>,
        storage: &impl HierarchyStorage<E>,
    ) -> Result<Self, E> {
        check()?;
        let mut parent = storage.vector(n as usize, "hierarchy.parents")?;
        for row in 0..n {
            check()?;
            storage.room(
                parent.len(),
                1,
                (n as usize).min(parent.capacity()),
                "hierarchy.parents",
            )?;
            parent.push(row);
        }
        Ok(Self { parent })
    }

    /// The class of net `a`: the lowest net ID of the nets joined with it.
    ///
    /// # Panics
    /// Panics when `a` is not a net of the design.
    pub fn find(&mut self, a: u32) -> u32 {
        match self.find_checked(a, &mut || Ok::<(), std::convert::Infallible>(())) {
            Ok(root) => root,
            Err(never) => match never {},
        }
    }

    /// Finds a class with a caller check at each parent traversal step.
    ///
    /// # Errors
    /// The caller's check error unchanged.
    ///
    /// # Panics
    /// Panics when `a` is not a net of the design.
    pub fn find_checked<E>(
        &mut self,
        mut a: u32,
        check: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<u32, E> {
        check()?;
        while self.parent[a as usize] != a {
            check()?;
            let up = self.parent[a as usize];
            self.parent[a as usize] = self.parent[up as usize];
            a = self.parent[a as usize];
        }
        Ok(a)
    }

    /// Joins the classes of nets `a` and `b`.
    ///
    /// # Panics
    /// Panics when `a` or `b` is not a net of the design.
    pub fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        self.parent[a.max(b) as usize] = a.min(b);
    }
}

/// Joins the nets on the two sides of every module instance of the modules `prefix` reaches: a
/// pin of the instance and the port of its module with the same name and bit.
#[must_use]
pub fn join_nets(d: &Design, prefix: &[Option<String>]) -> NetClasses {
    match join_nets_checked(d, prefix, || Ok::<(), std::convert::Infallible>(())) {
        Ok(classes) => classes,
        Err(never) => match never {},
    }
}

/// Joins hierarchy nets with caller checks before allocation, at each row and during
/// union-find parent traversal. Copies and map growth are checked at their boundaries.
///
/// # Errors
/// The caller's check error unchanged.
pub fn join_nets_checked<E>(
    d: &Design,
    prefix: &[Option<String>],
    check: impl FnMut() -> Result<(), E>,
) -> Result<NetClasses, E> {
    join_nets_with_storage(d, prefix, check, &UnboundedStorage)
}

/// The same boundary joining and minimum-root union with named storage requests.
///
/// # Errors
/// The caller's check or storage error unchanged.
pub fn join_nets_with_storage<E>(
    d: &Design,
    prefix: &[Option<String>],
    mut check: impl FnMut() -> Result<(), E>,
    storage: &impl HierarchyStorage<E>,
) -> Result<NetClasses, E> {
    check()?;
    let mut classes = NetClasses::new_with_storage(d.nets.len(), &mut check, storage)?;
    let mut ports: std::collections::HashMap<(ModuleId, u32, i32), u32> =
        std::collections::HashMap::new();
    storage.boundary_map(&mut ports, d.ports.len() as usize)?;
    for p in 0..d.ports.len() {
        check()?;
        let id = PortId::new(p);
        let module = *d.ports.module.get(p);
        if d.ports.is_alive(id)
            && prefix[module.index()].is_some()
            && let Some(net) = d.ports.net_of(id)
        {
            let bit = d.ports.bit_of(id).unwrap_or(i32::MIN);
            if !ports.contains_key(&(module, d.ports.name.get(p).raw(), bit)) {
                storage.room(
                    ports.len(),
                    1,
                    d.ports.len() as usize,
                    "hierarchy.boundary_map",
                )?;
            }
            ports
                .entry((module, d.ports.name.get(p).raw(), bit))
                .or_insert(net.raw());
        }
    }
    if ports.is_empty() {
        check()?;
        return Ok(classes);
    }
    for p in 0..d.pins.len() {
        check()?;
        let inst = *d.pins.inst.get(p);
        let MasterRef::Module(sub) = *d.insts.master.get(inst.raw()) else {
            continue;
        };
        if !*d.pins.alive.get(p) || !d.insts.is_alive(inst) || prefix[sub.index()].is_none() {
            continue;
        }
        let Some(outer) = *d.pins.net.get(p) else {
            continue;
        };
        let bit = d.pins.bit_of(PinId::new(p)).unwrap_or(i32::MIN);
        if let Some(&inner) = ports.get(&(sub, d.pins.port.get(p).raw(), bit)) {
            let a = classes.find_checked(outer.raw(), &mut check)?;
            let b = classes.find_checked(inner, &mut check)?;
            classes.parent[a.max(b) as usize] = a.min(b);
        }
    }
    check()?;
    Ok(classes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Db, PortDir};

    /// `top` with net `a`, an instance of `sub` for each name, with its port `p` on net `a`, and
    /// inside `sub` the net `n` on port `p`. Net `n` is created after `a`.
    #[allow(
        clippy::many_single_char_names,
        reason = "short names in a test design"
    )]
    fn two_levels(instances: &[&str]) -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let sub = t.add_module("sub");
        t.set_top(Some(top)).unwrap();
        let a = t.add_net("a", top).unwrap();
        let n = t.add_net("n", sub).unwrap();
        let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        for name in instances {
            let u = t.add_inst(name, top, MasterRef::Module(sub)).unwrap();
            let pin = t.add_pin(u, "p").unwrap();
            t.connect(pin, Some(a)).unwrap();
        }
        let _ = t.commit("t");
        db
    }

    /// `top` has `u1` of `b` and `u2` of `a` and a deleted instance of `c`; `b` has `x` of `a` and
    /// `y` of `c`; `a` has `z` of `c`. The depth-first walk meets `c` a second time at `u1/y`.
    fn deep_shared() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        let [top, mb, ma, mc] = ["top", "b", "a", "c"].map(|n| t.add_module(n));
        t.set_top(Some(top)).unwrap();
        for (name, parent, master) in [
            ("u1", top, mb),
            ("u2", top, ma),
            ("gone", top, mc),
            ("x", mb, ma),
            ("y", mb, mc),
            ("z", ma, mc),
        ] {
            let i = t.add_inst(name, parent, MasterRef::Module(master)).unwrap();
            if name == "gone" {
                t.delete_inst(i).unwrap();
            }
        }
        let _ = t.commit("t");
        db
    }

    #[test]
    fn nested_sharing_names_the_same_instance_in_every_variant() {
        let d = deep_shared().snapshot().design;
        let want = SharedModule {
            inst: "u1/y".to_owned(),
            module: "c".to_owned(),
            count: 2,
        };
        assert_eq!(module_prefixes(&d), Err(want.clone()));
        assert_eq!(
            module_prefixes_checked(&d, || Ok::<(), u32>(())),
            Err(PrefixError::Shared(want))
        );
    }

    #[test]
    fn prefixes_follow_the_instance_path_and_nets_join_to_the_lowest_id() {
        let db = two_levels(&["u1"]);
        let d = db.snapshot().design;
        let prefix = module_prefixes(&d).unwrap();
        assert_eq!(prefix, [Some(String::new()), Some("u1/".to_owned())]);
        let mut classes = join_nets(&d, &prefix);
        // Net 0 is `a` in top, net 1 is `n` in sub.
        assert_eq!((classes.find(0), classes.find(1)), (0, 0));
    }

    #[test]
    fn second_instance_of_a_module_is_shared() {
        let db = two_levels(&["u1", "u2"]);
        let e = module_prefixes(&db.snapshot().design).unwrap_err();
        assert_eq!(
            e,
            SharedModule {
                inst: "u2".to_owned(),
                module: "sub".to_owned(),
                count: 1
            }
        );
    }

    #[test]
    fn no_top_reaches_nothing() {
        let d = Db::new().snapshot().design;
        assert_eq!(module_prefixes(&d).unwrap(), Vec::<Option<String>>::new());
    }

    #[test]
    fn checked_hierarchy_preserves_outputs_and_errors_and_stops_on_the_chosen_row() {
        let d = two_levels(&["u1"]).snapshot().design;
        let prefix = module_prefixes(&d).unwrap();
        assert_eq!(
            module_prefixes_checked(&d, || Ok::<(), u32>(())).unwrap(),
            prefix
        );
        let mut old = join_nets(&d, &prefix);
        let mut checked = join_nets_checked(&d, &prefix, || Ok::<(), u32>(())).unwrap();
        for n in 0..d.nets.len() {
            assert_eq!(old.find(n), checked.find(n));
        }
        let shared = two_levels(&["u1", "u2"]).snapshot().design;
        assert_eq!(
            module_prefixes_checked(&shared, || Ok::<(), u32>(())),
            Err(PrefixError::Shared(module_prefixes(&shared).unwrap_err()))
        );
        let mut visits = 0;
        let e = module_prefixes_checked(&d, || {
            visits += 1;
            if visits == 4 { Err(73) } else { Ok(()) }
        })
        .unwrap_err();
        assert_eq!(e, PrefixError::Check(73));
        assert_eq!(visits, 4);
        visits = 0;
        let e = join_nets_checked(&d, &prefix, || {
            visits += 1;
            if visits == 3 { Err(91) } else { Ok(()) }
        })
        .unwrap_err();
        assert_eq!(e, 91);
        assert_eq!(visits, 3);
    }

    #[test]
    fn checked_find_stops_inside_a_deep_parent_chain() {
        let mut classes = NetClasses::new(32);
        for n in (1..32).rev() {
            classes.join(n, n - 1);
        }
        assert_eq!(classes.parent[31], 30);
        let mut visits = 0;
        let e = classes
            .find_checked(31, &mut || {
                visits += 1;
                if visits == 5 {
                    Err("stop at parent")
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
        assert_eq!(e, "stop at parent");
        assert_eq!(visits, 5);
        // Three path-halving steps completed before the fifth check stopped the fourth.
        assert_eq!(classes.parent[25], 24);
        assert_eq!(classes.find(31), 0);
    }
}
