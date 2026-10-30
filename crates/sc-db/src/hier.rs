//! Reading a uniquified hierarchy as one flat netlist.
//!
//! A design is uniquified when every module has at most one instance (see
//! [`uniquify`](crate::uniquify())). Then the path of a module from the top is unique, and a
//! flat name is that path joined with the name of the object. [`module_prefixes`] gives the path
//! of each module; [`join_nets`] joins the nets on the two sides of every module boundary.
//! Placement and timing both read a design this way.

use sc_core::id::{InstId, ModuleId, PinId, PortId};

use crate::design::Design;
use crate::tables::MasterRef;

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
/// Modules are visited in a depth-first walk with a stack; the instances of one module in ID
/// order. Without a top module no module is reached.
///
/// # Errors
/// [`SharedModule`] when a module is reached twice. It names the first instance in the walk that
/// reaches an already reached module, and counts all of them.
pub fn module_prefixes(d: &Design) -> Result<Vec<Option<String>>, SharedModule> {
    match module_prefixes_checked(d, || Ok::<(), std::convert::Infallible>(())) {
        Ok(prefix) => Ok(prefix),
        Err(PrefixError::Shared(shared)) => Err(shared),
        Err(PrefixError::Check(never)) => match never {},
    }
}

/// Reads module prefixes, checking before allocations and at each row and hierarchy edge.
/// String copies and allocation are checked at their boundaries.
///
/// # Errors
/// [`PrefixError::Shared`] for a shared module, or [`PrefixError::Check`] carrying the
/// caller's error unchanged.
pub fn module_prefixes_checked<E>(
    d: &Design,
    mut check: impl FnMut() -> Result<(), E>,
) -> Result<Vec<Option<String>>, PrefixError<E>> {
    let mut check = || check().map_err(PrefixError::Check);
    check()?;
    let mut prefix: Vec<Option<String>> = Vec::with_capacity(d.modules.len() as usize);
    for _ in 0..d.modules.len() {
        check()?;
        prefix.push(None);
    }
    let Some(top) = d.top else {
        return Ok(prefix);
    };
    check()?;
    let mut by_module: Vec<Vec<u32>> = Vec::with_capacity(d.modules.len() as usize);
    for _ in 0..d.modules.len() {
        check()?;
        by_module.push(Vec::new());
    }
    for i in 0..d.insts.len() {
        check()?;
        if d.insts.is_alive(InstId::new(i)) {
            by_module[d.insts.parent.get(i).index()].push(i);
        }
    }
    prefix[top.index()] = Some(String::new());
    let mut stack = vec![top];
    let mut shared: Option<SharedModule> = None;
    while let Some(m) = stack.pop() {
        check()?;
        let base = prefix[m.index()].clone().unwrap_or_default();
        for &i in &by_module[m.index()] {
            check()?;
            let MasterRef::Module(sub) = *d.insts.master.get(i) else {
                continue;
            };
            let name = d.names.get(d.insts.name.get(i).raw());
            if prefix[sub.index()].is_some() {
                match &mut shared {
                    None => {
                        shared = Some(SharedModule {
                            inst: format!("{base}{name}"),
                            module: d.names.get(d.modules.name.get(sub.raw()).raw()).to_string(),
                            count: 1,
                        });
                    }
                    Some(s) => s.count += 1,
                }
            } else {
                prefix[sub.index()] = Some(format!("{base}{name}/"));
                stack.push(sub);
            }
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
        check()?;
        let mut parent = Vec::with_capacity(n as usize);
        for row in 0..n {
            check()?;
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
    mut check: impl FnMut() -> Result<(), E>,
) -> Result<NetClasses, E> {
    check()?;
    let mut classes = NetClasses::new_checked(d.nets.len(), &mut check)?;
    let mut ports: std::collections::HashMap<(ModuleId, u32, i32), u32> =
        std::collections::HashMap::new();
    for p in 0..d.ports.len() {
        check()?;
        let id = PortId::new(p);
        let module = *d.ports.module.get(p);
        if d.ports.is_alive(id)
            && prefix[module.index()].is_some()
            && let Some(net) = d.ports.net_of(id)
        {
            let bit = d.ports.bit_of(id).unwrap_or(i32::MIN);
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
