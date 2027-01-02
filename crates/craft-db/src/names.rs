//! Names of new instances and nets: `g<k>` and the scalar `sc_hfn<k>`.
//!
//! The import of a mapped netlist reads a combinational cell named `g<k>` as logic and keeps
//! any other cell as a fixed one, so a new buffer or gate is a `g<k>`. A new net is a scalar
//! `sc_hfn<k>`, never derived from the name of a bus bit. In Verilog the instances, nets and
//! ports of a module share one namespace, so a name is free only when none of the three has it,
//! for both prefixes.
//!
//! The tables are flat (no index by module), so finding the next free index of the touched
//! modules reads the instance, net and port tables once. [`Names::scan`] does it in one piece;
//! a caller that runs in parallel scans row ranges with [`Names::scan_insts`],
//! [`Names::scan_nets`] and [`Names::scan_ports`] on a [`Names::new`] each and joins them with
//! [`Names::merge`] (a maximum per module, so the result does not depend on the split).

use std::fmt;
use std::ops::Range;

use craft_core::hier_name;
use craft_core::id::{ModuleId, NetId};
use craft_core::names::NameLookup;

use crate::Design;

/// The prefix of a new instance name.
const INST_PREFIX: &str = "g";
/// The prefix of a new net name.
const NET_PREFIX: &str = "sc_hfn";

/// A name was asked for a module that was not in the touched list of the scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotScanned(pub ModuleId);

impl fmt::Display for NotScanned {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "names were not scanned for module {}", self.0)
    }
}

impl std::error::Error for NotScanned {}

/// The next free index of each touched module.
#[derive(Clone, Debug)]
pub struct Names {
    /// The touched modules, ascending.
    modules: Vec<ModuleId>,
    /// Per touched module: the next free `g<k>` index.
    next_inst: Vec<u64>,
    /// Per touched module: the next free `sc_hfn<k>` index.
    next_net: Vec<u64>,
}

/// The index `k` of a name `<prefix><k>`, with `k` decimal digits only.
fn index_of(name: &str, prefix: &str) -> Option<u64> {
    let rest = name.strip_prefix(prefix)?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u64>().ok()
}

impl Names {
    /// Names for an edit that adds no instance and no net (a resize): nothing is scanned.
    #[must_use]
    pub fn none() -> Names {
        Names::new(&[])
    }

    /// Empty names for the modules in `touched` (any order, duplicates allowed), before any scan.
    #[must_use]
    pub fn new(touched: &[ModuleId]) -> Names {
        let mut modules = touched.to_vec();
        modules.sort_unstable();
        modules.dedup();
        Names {
            next_inst: vec![0; modules.len()],
            next_net: vec![0; modules.len()],
            modules,
        }
    }

    /// Scans `d` for the names of the modules in `touched`: one serial pass over the three tables.
    #[must_use]
    pub fn scan(d: &Design, touched: &[ModuleId]) -> Names {
        let mut n = Names::new(touched);
        n.scan_insts(d, 0..d.insts.len());
        n.scan_nets(d, 0..d.nets.len());
        n.scan_ports(d, 0..d.ports.len());
        n
    }

    fn see(&mut self, m: ModuleId, name: &str) {
        let Ok(i) = self.modules.binary_search(&m) else {
            return;
        };
        // A name inside a scope (`u1/g5`, the flat name of a cell of a scope) takes its index
        // from its local name, so a new name never repeats an index of any scope.
        let (_, name) = hier_name::split_leaf(name);
        // A name at the top of the range is ignored: the next index would wrap.
        if let Some(k) = index_of(name, INST_PREFIX).and_then(|k| k.checked_add(1)) {
            self.next_inst[i] = self.next_inst[i].max(k);
        }
        if let Some(k) = index_of(name, NET_PREFIX).and_then(|k| k.checked_add(1)) {
            self.next_net[i] = self.next_net[i].max(k);
        }
    }

    /// Reads the live instances in the rows `rows` (clipped to the table).
    pub fn scan_insts(&mut self, d: &Design, rows: Range<u32>) {
        for i in rows.start..rows.end.min(d.insts.len()) {
            if *d.insts.alive.get(i) {
                self.see(*d.insts.parent.get(i), d.name(*d.insts.name.get(i)));
            }
        }
    }

    /// Reads the live nets in the rows `rows` (clipped to the table).
    pub fn scan_nets(&mut self, d: &Design, rows: Range<u32>) {
        for n in rows.start..rows.end.min(d.nets.len()) {
            if d.nets.is_alive(NetId::new(n)) {
                self.see(*d.nets.parent.get(n), d.name(*d.nets.name.get(n)));
            }
        }
    }

    /// Reads the live ports in the rows `rows` (clipped to the table).
    pub fn scan_ports(&mut self, d: &Design, rows: Range<u32>) {
        for p in rows.start..rows.end.min(d.ports.len()) {
            if *d.ports.alive.get(p) {
                self.see(*d.ports.module.get(p), d.name(*d.ports.name.get(p)));
            }
        }
    }

    /// Joins the scan of `other` (made on the same touched modules) into this one.
    pub fn merge(&mut self, other: &Names) {
        debug_assert_eq!(self.modules, other.modules);
        for (a, b) in self.next_inst.iter_mut().zip(&other.next_inst) {
            *a = (*a).max(*b);
        }
        for (a, b) in self.next_net.iter_mut().zip(&other.next_net) {
            *a = (*a).max(*b);
        }
    }

    fn slot(&self, m: ModuleId) -> Result<usize, NotScanned> {
        self.modules.binary_search(&m).map_err(|_| NotScanned(m))
    }

    /// The next instance name `g<k>` of module `m`.
    ///
    /// # Errors
    /// [`NotScanned`] when `m` was not in the touched list.
    pub fn inst(&mut self, m: ModuleId) -> Result<String, NotScanned> {
        let i = self.slot(m)?;
        let k = self.next_inst[i];
        self.next_inst[i] += 1;
        Ok(format!("{INST_PREFIX}{k}"))
    }

    /// The next net name `sc_hfn<k>` of module `m`.
    ///
    /// # Errors
    /// [`NotScanned`] when `m` was not in the touched list.
    pub fn net(&mut self, m: ModuleId) -> Result<String, NotScanned> {
        let i = self.slot(m)?;
        let k = self.next_net[i];
        self.next_net[i] += 1;
        Ok(format!("{NET_PREFIX}{k}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_needs_digits_only() {
        assert_eq!(index_of("g12", "g"), Some(12));
        assert_eq!(index_of("g", "g"), None);
        assert_eq!(index_of("g1a", "g"), None);
        assert_eq!(index_of("g_1", "g"), None);
        assert_eq!(index_of("sc_hfn0", "sc_hfn"), Some(0));
        assert_eq!(index_of("xg1", "g"), None);
    }

    #[test]
    fn a_name_in_a_scope_counts_by_its_local_name() {
        let m = ModuleId::new(0);
        let mut a = Names::new(&[m]);
        a.see(m, "u_core/g9");
        a.see(m, "u_core/v/sc_hfn4");
        assert_eq!(a.inst(m).unwrap(), "g10");
        assert_eq!(a.net(m).unwrap(), "sc_hfn5");
    }

    /// A cell or net in a scope counts by its local name: the next name is free in the module,
    /// whatever scope the number is in.
    #[test]
    fn a_local_name_in_a_scope_counts_in_the_module() {
        use crate::{Db, MasterRef, ScopeInfo};
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let x = t.add_module("x");
        let s = t
            .add_scope(craft_core::id::ScopeId::ROOT, m, "u", &ScopeInfo::default())
            .unwrap();
        t.add_inst(s, "g5", m, MasterRef::Module(x)).unwrap();
        t.add_net(s, "sc_hfn7", m).unwrap();
        let mut names = Names::scan(t.design(), &[m]);
        assert_eq!(names.inst(m).unwrap(), "g6");
        assert_eq!(names.net(m).unwrap(), "sc_hfn8");
    }

    #[test]
    fn merge_takes_the_maximum() {
        let m = ModuleId::new(0);
        let mut a = Names::new(&[m]);
        let mut b = Names::new(&[m]);
        a.see(m, "g3");
        b.see(m, "g7");
        b.see(m, "sc_hfn2");
        a.merge(&b);
        assert_eq!(a.inst(m).unwrap(), "g8");
        assert_eq!(a.net(m).unwrap(), "sc_hfn3");
        assert_eq!(a.inst(ModuleId::new(5)), Err(NotScanned(ModuleId::new(5))));
    }
}
