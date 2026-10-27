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
    let mut prefix: Vec<Option<String>> = vec![None; d.modules.len() as usize];
    let Some(top) = d.top else {
        return Ok(prefix);
    };
    let mut by_module: Vec<Vec<u32>> = vec![Vec::new(); d.modules.len() as usize];
    for i in 0..d.insts.len() {
        if d.insts.is_alive(InstId::new(i)) {
            by_module[d.insts.parent.get(i).index()].push(i);
        }
    }
    prefix[top.index()] = Some(String::new());
    let mut stack = vec![top];
    let mut shared: Option<SharedModule> = None;
    while let Some(m) = stack.pop() {
        let base = prefix[m.index()].clone().unwrap_or_default();
        for &i in &by_module[m.index()] {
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
    shared.map_or(Ok(prefix), Err)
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
        NetClasses {
            parent: (0..n).collect(),
        }
    }

    /// The class of net `a`: the lowest net ID of the nets joined with it.
    ///
    /// # Panics
    /// Panics when `a` is not a net of the design.
    pub fn find(&mut self, mut a: u32) -> u32 {
        while self.parent[a as usize] != a {
            let up = self.parent[a as usize];
            self.parent[a as usize] = self.parent[up as usize];
            a = self.parent[a as usize];
        }
        a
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
    let mut classes = NetClasses::new(d.nets.len());
    let mut ports: std::collections::HashMap<(ModuleId, u32, i32), u32> =
        std::collections::HashMap::new();
    for p in 0..d.ports.len() {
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
        return classes;
    }
    for p in 0..d.pins.len() {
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
            classes.join(outer.raw(), inner);
        }
    }
    classes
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
}
