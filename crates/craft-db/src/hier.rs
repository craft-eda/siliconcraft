//! Reading a uniquified hierarchy as one flat netlist.
//!
//! A design is uniquified when every module has at most one instance (see
//! [`uniquify`](crate::uniquify())). Then the path of a module from the top is unique, and a
//! flat name is that path joined with the name of the object. [`module_prefixes`] gives the path
//! of each module; [`join_nets`] joins the nets on the two sides of every module boundary.
//! Placement and timing both read a design this way.

use craft_core::hier_name;
use craft_core::id::{InstId, ModuleId, NetId, PinId, PortId};

use craft_api::diag::Diagnostic;

use crate::design::Design;
use crate::error::DB0225;
use crate::join::{Classes, Joined, NO_NAME};
use crate::tables::MasterRef;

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
    /// Whether the joins may run on the pool of the caller. A storage that admits every
    /// allocation exactly says no: the pool allocates for itself.
    fn parallel(&self) -> bool {
        true
    }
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
    /// The flat name of an instance of `module` that is not its first: the first one the walk
    /// meets for the second time.
    pub inst: String,
    /// The name of that module.
    pub module: String,
    /// The number of instances of `module` beyond its first that the walk meets. Instances of
    /// other shared modules are not counted.
    pub count: u32,
}

impl SharedModule {
    /// The text of the diagnostic, [`DB0225`].
    #[must_use]
    pub fn text(&self) -> SharedText<'_> {
        SharedText {
            inst: &self.inst,
            module: &self.module,
            count: self.count,
        }
    }

    /// The one diagnostic of a module used twice: [`DB0225`] with the text of [`Self::text`].
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        Diagnostic::new(DB0225, self.text().to_string())
    }
}

/// The message of [`DB0225`], borrowed, so a caller that counts its allocations can measure
/// the text before it makes it. It is the one text for every step that needs a module used once.
#[derive(Clone, Copy, Debug)]
pub struct SharedText<'a> {
    /// An instance of the module that is not its first, by its flat name.
    pub inst: &'a str,
    /// The name of the module.
    pub module: &'a str,
    /// The number of instances of the module beyond its first.
    pub count: u32,
}

impl std::fmt::Display for SharedText<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "module `{}` is instantiated more than once ({} more, such as `{}`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first",
            self.module, self.count, self.inst
        )
    }
}

/// One flag per module of `d`: true for a module the design marks as a block (`design.block`).
/// `None` when no module is one. The `cut` argument of [`module_levels_with_storage`] and of a
/// reader that keeps each instance of a block as one cell.
#[must_use]
pub fn block_flags(d: &Design) -> Option<Vec<bool>> {
    let rec = d.ext::<crate::HierRecord>(&crate::HIER)?;
    let flags: Vec<bool> = (0..d.modules.len())
        .map(|m| *d.modules.alive.get(m) && rec.is_block(d.names.get(d.modules.name.get(m).raw())))
        .collect();
    flags.contains(&true).then_some(flags)
}

/// [`module_prefixes`] for a step that needs a tree: a module reached twice is [`DB0225`].
///
/// # Errors
/// [`DB0225`] with the module, the count and the first instance of the walk that reaches a
/// module for the second time.
pub fn module_prefixes_or_diagnostic(d: &Design) -> Result<Vec<Option<String>>, Diagnostic> {
    module_prefixes(d).map_err(|s| s.diagnostic())
}

/// [`module_prefixes_or_diagnostic`] with the modules `cut` names (see [`block_flags`]) not
/// entered: such a module has no prefix, its contents are not walked and its instances are not
/// shared. A trial placement of a top whose blocks stay one object each reads the hierarchy so.
///
/// # Errors
/// [`DB0225`] for a module outside the cut ones that is reached twice.
pub fn module_prefixes_cut_or_diagnostic(
    d: &Design,
    cut: Option<&[bool]>,
) -> Result<Vec<Option<String>>, Diagnostic> {
    match module_levels_with_storage(
        d,
        || Ok::<(), std::convert::Infallible>(()),
        &UnboundedStorage,
        cut,
    ) {
        Ok(l) => Ok(l.prefix),
        Err(PrefixError::Shared(s)) => Err(s.diagnostic()),
        Err(PrefixError::Check(never)) => match never {},
    }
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
/// Modules are visited in a depth-first walk; the instances of one module in ID order. Without
/// a top module no module is reached. This is [`module_prefixes_with_storage`] with ordinary
/// allocation and no check: one walk for every caller.
///
/// # Errors
/// [`SharedModule`] when a module is reached twice. It names the first instance of the depth-first
/// walk that reaches an already reached module, and counts all of them.
pub fn module_prefixes(d: &Design) -> Result<Vec<Option<String>>, SharedModule> {
    match module_prefixes_with_storage(
        d,
        || Ok::<(), std::convert::Infallible>(()),
        &UnboundedStorage,
    ) {
        Ok(prefix) => Ok(prefix),
        Err(PrefixError::Shared(s)) => Err(s),
        Err(PrefixError::Check(never)) => match never {},
    }
}

/// Reads module prefixes, checking before allocations and at each row and hierarchy edge.
/// String copies and allocation are checked at their boundaries. The walk is the one of
/// [`module_prefixes`].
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
pub fn module_prefixes_with_storage<E>(
    d: &Design,
    check: impl FnMut() -> Result<(), E>,
    storage: &impl HierarchyStorage<E>,
) -> Result<Vec<Option<String>>, PrefixError<E>> {
    module_levels_with_storage(d, check, storage, None).map(|l| l.prefix)
}

/// The path prefix and the level of each module of a uniquified design. A level is the number
/// of instances between the module and the top: 0 for the top, 1 for the module of an instance
/// of the top. `depth` is indexed by module; a module the top does not reach has level 0 and
/// no prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Levels {
    /// The path prefix of each module reached from the top, see [`module_prefixes`].
    pub prefix: Vec<Option<String>>,
    /// The level of each module.
    pub depth: Vec<u32>,
}

/// The one walk of the hierarchy: [`module_prefixes_with_storage`] and the levels with it.
///
/// `cut` (one flag per module) names modules whose instances are not entered: such a module gets
/// no prefix, its contents are not walked and its instances do not count as shared. A reader
/// that keeps the instance as one cell (a block cut out of a timer) uses it.
///
/// # Errors
/// A shared module, or the caller's check or storage error unchanged.
#[allow(
    clippy::too_many_lines,
    reason = "one ordered hierarchy walk with explicit storage and write checks"
)]
pub fn module_levels_with_storage<E>(
    d: &Design,
    mut check: impl FnMut() -> Result<(), E>,
    storage: &impl HierarchyStorage<E>,
    cut: Option<&[bool]>,
) -> Result<Levels, PrefixError<E>> {
    let mut check = || check().map_err(PrefixError::Check);
    check()?;
    let modules = d.modules.len() as usize;
    let mut prefix: Vec<Option<String>> = storage
        .vector(modules, "hierarchy.prefix")
        .map_err(PrefixError::Check)?;
    let mut depth: Vec<u32> = storage
        .vector(modules, "hierarchy.depth")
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
        storage
            .room(
                depth.len(),
                1,
                modules.min(depth.capacity()),
                "hierarchy.depth",
            )
            .map_err(PrefixError::Check)?;
        depth.push(0);
    }
    let Some(top) = d.top else {
        return Ok(Levels { prefix, depth });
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
    // The module that `shared` names: only its extra instances are counted.
    let mut shared_sub: Option<ModuleId> = None;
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
        if cut.is_some_and(|c| c.get(sub.index()).copied().unwrap_or(false)) {
            continue;
        }
        let name_text = d.inst_name(i);
        let name: &str = &name_text;
        if prefix[sub.index()].is_some() {
            match &mut shared {
                None => {
                    shared_sub = Some(sub);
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
                Some(s) => {
                    if shared_sub == Some(sub) {
                        s.count += 1;
                    }
                }
            }
        } else {
            // The text is the flat name of the scope, for readers of a design that may not be
            // flattened yet. A name with a `/` reads as a deeper prefix, which is the flat name
            // the objects of the scope would have; `flatten` refuses such a name only when it
            // meets another object (`DB0047`).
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
            depth[sub.index()] = u32::try_from(stack.len()).unwrap_or(u32::MAX);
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
    shared.map_or(Ok(Levels { prefix, depth }), |s| {
        Err(PrefixError::Shared(s))
    })
}

/// Net classes: nets that a module boundary joins, from [`join_nets`]. The class of a net is
/// its lowest net ID (the identity and the order of the joined nets).
#[derive(Clone, Debug)]
pub struct NetClasses {
    joined: Joined,
}

impl NetClasses {
    /// The class of net `a`: the lowest net ID of the nets joined with it.
    ///
    /// # Panics
    /// Panics when `a` is not a net of the design.
    #[must_use]
    pub fn find(&self, a: u32) -> u32 {
        self.joined.root[a as usize]
    }

    /// The net whose name the joined net takes: of the nets of its class, the one in the
    /// shallowest module, then the lowest net ID, so the name the user wrote at the top wins.
    /// `None` when the classes were made without levels, or no net of the class is in a module
    /// the top reaches.
    ///
    /// # Panics
    /// Panics when `a` is not a net of the design.
    #[must_use]
    pub fn name_net(&self, a: u32) -> Option<u32> {
        self.joined
            .name
            .get(a as usize)
            .copied()
            .filter(|&n| n != NO_NAME)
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

/// [`join_nets`] with a caller check before each step and each port row.
///
/// # Errors
/// The caller's check error unchanged.
pub fn join_nets_checked<E>(
    d: &Design,
    prefix: &[Option<String>],
    check: impl FnMut() -> Result<(), E>,
) -> Result<NetClasses, E> {
    join_nets_with_storage(d, prefix, None, check, &UnboundedStorage)
}

/// The one join of the nets across the borders of a uniquified design, with named storage
/// requests. With `depths` (the level of each module, [`Levels::depth`]) the classes also have
/// the net that names them ([`NetClasses::name_net`]). The ports are read in one serial pass (the first port of a name and bit stands for
/// it), the boundary pins are joined in parallel (`join::Classes`), so the classes do not depend
/// on the thread count. The check runs before each step and at each port row, and at each pin row
/// when the storage is admitted exactly (`parallel() == false`); the parallel pass over the pins
/// has none inside, it ends within one pass over the pin table.
///
/// # Errors
/// The caller's check or storage error unchanged.
pub fn join_nets_with_storage<E>(
    d: &Design,
    prefix: &[Option<String>],
    depths: Option<&[u32]>,
    mut check: impl FnMut() -> Result<(), E>,
    storage: &impl HierarchyStorage<E>,
) -> Result<NetClasses, E> {
    let classes = Classes::new(d.nets.len() as usize, &mut check, storage)?;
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
    if !ports.is_empty() {
        check()?;
        let join_pin = |p: u32| {
            let inst = *d.pins.inst.get(p);
            let MasterRef::Module(sub) = *d.insts.master.get(inst.raw()) else {
                return;
            };
            // An instance of a module the top does not reach joins nothing: with a block copy
            // (`BlockCopy`) the old top stays in the design, and its instances of the block
            // would join the ports of the block with each other.
            if !*d.pins.alive.get(p)
                || !d.insts.is_alive(inst)
                || prefix[sub.index()].is_none()
                || prefix[d.insts.parent.get(inst.raw()).index()].is_none()
            {
                return;
            }
            let Some(outer) = *d.pins.net.get(p) else {
                return;
            };
            let bit = d.pins.bit_of(PinId::new(p)).unwrap_or(i32::MIN);
            if let Some(&inner) = ports.get(&(sub, d.pins.port.get(p).raw(), bit)) {
                classes.union(outer.raw(), inner);
            }
        };
        if storage.parallel() {
            crate::join::each(d.pins.len() as usize, true, |p| {
                join_pin(u32::try_from(p).unwrap_or(u32::MAX));
            });
        } else {
            // An admitted caller keeps its own thread and its check at each pin row.
            for p in 0..d.pins.len() {
                check()?;
                join_pin(p);
            }
        }
    }
    let depth_of = |n: u32| {
        let m = d.nets.parent.get(n).index();
        let live = d.nets.is_alive(NetId::new(n));
        (live && prefix[m].is_some()).then(|| depths.map_or(0, |dp| dp[m]))
    };
    let joined = classes.finish(depths.map(|_| &depth_of as _), &mut check, storage)?;
    check()?;
    Ok(NetClasses { joined })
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
        let a = t.add_net(crate::ROOT_SCOPE, "a", top).unwrap();
        let n = t.add_net(crate::ROOT_SCOPE, "n", sub).unwrap();
        let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        for name in instances {
            let u = t
                .add_inst(crate::ROOT_SCOPE, name, top, MasterRef::Module(sub))
                .unwrap();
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
            let i = t
                .add_inst(crate::ROOT_SCOPE, name, parent, MasterRef::Module(master))
                .unwrap();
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
            count: 1,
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
        let classes = join_nets(&d, &prefix);
        // Net 0 is `a` in top, net 1 is `n` in sub.
        assert_eq!((classes.find(0), classes.find(1)), (0, 0));
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "short names in a test design"
    )]
    fn a_joined_net_is_named_by_the_shallowest_level_and_found_by_every_member() {
        // Net 0 is `n` in `sub` (the lowest ID), net 1 is `a` in `top`: the root of the class is
        // net 0 and its name is net 1, the one the top module gives.
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let sub = t.add_module("sub");
        t.set_top(Some(top)).unwrap();
        let n = t.add_net(crate::ROOT_SCOPE, "n", sub).unwrap();
        let a = t.add_net(crate::ROOT_SCOPE, "a", top).unwrap();
        let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let u = t
            .add_inst(crate::ROOT_SCOPE, "u1", top, MasterRef::Module(sub))
            .unwrap();
        let pin = t.add_pin(u, "p").unwrap();
        t.connect(pin, Some(a)).unwrap();
        let _ = t.commit("t");
        let d = db.snapshot().design;
        let levels = module_levels_with_storage(
            &d,
            || Ok::<(), std::convert::Infallible>(()),
            &UnboundedStorage,
            None,
        )
        .unwrap();
        assert_eq!(levels.depth, [0, 1]);
        let classes = join_nets_with_storage(
            &d,
            &levels.prefix,
            Some(&levels.depth),
            || Ok::<(), std::convert::Infallible>(()),
            &UnboundedStorage,
        )
        .unwrap();
        assert_eq!((classes.find(0), classes.find(1)), (0, 0));
        assert_eq!(
            (classes.name_net(0), classes.name_net(1)),
            (Some(1), Some(1))
        );
        // Without levels no net names a class.
        assert_eq!(join_nets(&d, &levels.prefix).name_net(0), None);
    }

    #[test]
    fn a_cut_module_is_not_entered_and_not_shared() {
        let d = two_levels(&["u1", "u2"]).snapshot().design;
        let walk = |cut: Option<&[bool]>| {
            module_levels_with_storage(
                &d,
                || Ok::<(), std::convert::Infallible>(()),
                &UnboundedStorage,
                cut,
            )
        };
        // Module 0 is `top`, module 1 is `sub`.
        assert!(matches!(walk(None), Err(PrefixError::Shared(s)) if s.module == "sub"));
        assert!(matches!(
            walk(Some(&[false, false])),
            Err(PrefixError::Shared(_))
        ));
        let levels = walk(Some(&[false, true])).unwrap();
        assert_eq!(levels.prefix, [Some(String::new()), None]);
        assert_eq!(levels.depth[0], 0);
    }

    /// The old top stays in the design when a block becomes the top (a block copy): its
    /// instances of the block, with the inputs crossed, join no nets of the block.
    #[test]
    fn instances_in_a_module_the_top_does_not_reach_join_nothing() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let sub = t.add_module("sub");
        t.set_top(Some(top)).unwrap();
        let (a, b) = (
            t.add_net(crate::ROOT_SCOPE, "a", top).unwrap(),
            t.add_net(crate::ROOT_SCOPE, "b", top).unwrap(),
        );
        let (pa, pb) = (
            t.add_net(crate::ROOT_SCOPE, "pa", sub).unwrap(),
            t.add_net(crate::ROOT_SCOPE, "pb", sub).unwrap(),
        );
        for (name, net) in [("p", pa), ("q", pb)] {
            let port = t.add_port(sub, name, None, PortDir::Input).unwrap();
            t.connect_port(port, Some(net)).unwrap();
        }
        for (name, (x, y)) in [("u1", (a, b)), ("u2", (b, a))] {
            let u = t
                .add_inst(crate::ROOT_SCOPE, name, top, MasterRef::Module(sub))
                .unwrap();
            for (port, net) in [("p", x), ("q", y)] {
                let pin = t.add_pin(u, port).unwrap();
                t.connect(pin, Some(net)).unwrap();
            }
        }
        t.set_top(Some(sub)).unwrap();
        let _ = t.commit("t");
        let d = db.snapshot().design;
        let levels = module_levels_with_storage(
            &d,
            || Ok::<(), std::convert::Infallible>(()),
            &UnboundedStorage,
            None,
        )
        .unwrap();
        assert_eq!(levels.prefix, [None, Some(String::new())]);
        let classes = join_nets(&d, &levels.prefix);
        // Nets 2 and 3 are `pa` and `pb` of the block: they stay two nets.
        assert_ne!(classes.find(2), classes.find(3));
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
    fn the_checked_forms_stop_on_the_chosen_row_and_name_the_shared_module() {
        let d = two_levels(&["u1"]).snapshot().design;
        let prefix = module_prefixes(&d).unwrap();
        // One walk and one join serve every entry point, so the checked forms give the answer
        // of the plain ones (the hand values are in the tests above); what they add is the
        // stop at a chosen step.
        let checked = join_nets_checked(&d, &prefix, || Ok::<(), u32>(())).unwrap();
        assert_eq!((checked.find(0), checked.find(1)), (0, 0));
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
}
