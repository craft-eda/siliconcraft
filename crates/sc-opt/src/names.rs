//! Names of new instances and nets: `g<k>` and the scalar `sc_hfn<k>`.
//!
//! The import of a mapped netlist reads a combinational cell named `g<k>` as logic and keeps
//! any other cell as a fixed one (`sc-synth`, `map/import.rs`), so a buffer is a `g<k>`. A new
//! net is a scalar `sc_hfn<k>`, never derived from the name of a bus bit. In Verilog the
//! instances, nets and ports of a module share one namespace, so a name is free only when none
//! of the three has it, for both prefixes.

use sc_api::diag::Diagnostic;
use sc_core::id::{ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::Design;

use crate::codes::NOT_SCANNED;

/// The prefix of a new instance name.
const INST_PREFIX: &str = "g";
/// The prefix of a new net name.
const NET_PREFIX: &str = "sc_hfn";

/// The next free index of each touched module. One pass over the instance, net and port tables
/// finds them; the cost is the design's tables once, not once per module.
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
        Names {
            modules: Vec::new(),
            next_inst: Vec::new(),
            next_net: Vec::new(),
        }
    }

    /// Scans `d` for the names of the modules in `touched` (any order, duplicates allowed).
    #[must_use]
    pub fn scan(d: &Design, touched: &[ModuleId]) -> Names {
        let mut modules = touched.to_vec();
        modules.sort_unstable();
        modules.dedup();
        let mut next_inst = vec![0u64; modules.len()];
        let mut next_net = vec![0u64; modules.len()];
        let mut see = |m: ModuleId, name: &str| {
            let Ok(i) = modules.binary_search(&m) else {
                return;
            };
            // A name at the top of the range is ignored: the next index would wrap.
            if let Some(k) = index_of(name, INST_PREFIX).and_then(|k| k.checked_add(1)) {
                next_inst[i] = next_inst[i].max(k);
            }
            if let Some(k) = index_of(name, NET_PREFIX).and_then(|k| k.checked_add(1)) {
                next_net[i] = next_net[i].max(k);
            }
        };
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i) {
                see(*d.insts.parent.get(i), d.name(*d.insts.name.get(i)));
            }
        }
        for n in 0..d.nets.len() {
            if d.nets.is_alive(NetId::new(n)) {
                see(*d.nets.parent.get(n), d.name(*d.nets.name.get(n)));
            }
        }
        for p in 0..d.ports.len() {
            if *d.ports.alive.get(p) {
                see(*d.ports.module.get(p), d.name(*d.ports.name.get(p)));
            }
        }
        Names {
            modules,
            next_inst,
            next_net,
        }
    }

    fn slot(&self, m: ModuleId) -> Result<usize, Diagnostic> {
        self.modules.binary_search(&m).map_err(|_| {
            Diagnostic::new(
                NOT_SCANNED,
                format!("names were not scanned for module {m}: an edit of a module that the plan did not announce"),
            )
        })
    }

    /// The next instance name `g<k>` of module `m`.
    ///
    /// # Errors
    /// `OPT0026` when `m` was not in the `touched` list of [`Names::scan`].
    pub fn inst(&mut self, m: ModuleId) -> Result<String, Diagnostic> {
        let i = self.slot(m)?;
        let k = self.next_inst[i];
        self.next_inst[i] += 1;
        Ok(format!("{INST_PREFIX}{k}"))
    }

    /// The next net name `sc_hfn<k>` of module `m`.
    ///
    /// # Errors
    /// `OPT0026` when `m` was not in the `touched` list of [`Names::scan`].
    pub fn net(&mut self, m: ModuleId) -> Result<String, Diagnostic> {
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
}
