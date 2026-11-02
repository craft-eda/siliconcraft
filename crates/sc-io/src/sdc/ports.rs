//! The ports of the top module, for the size of a collection.
//!
//! The reader keeps object queries unresolved. `sizeof_collection` needs a number while the
//! file is read, so the caller may give the port bits of the top module; only `get_ports`,
//! `all_inputs` and `all_outputs` are counted from them.

use crate::glob::Pattern;
use std::collections::BTreeSet;

/// The port bits of the top module, each by the name a constraint file gives it: `name` for a
/// scalar port and `name[bit]` for a bit of a vector port. An inout port is in both lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortNames {
    /// The bits of input and inout ports.
    pub inputs: Vec<String>,
    /// The bits of output and inout ports.
    pub outputs: Vec<String>,
}

/// The matching budget ran out.
#[derive(Debug, PartialEq, Eq)]
pub struct Budget;

impl PortNames {
    /// The ports of the netlist top module of `d`, or `None` when no top is set. The port
    /// rows and their names come from `Design::module_ports` and `Design::port_bit_name`,
    /// which the timer's source uses too, so both see the same ports under the same names.
    #[must_use]
    pub fn from_netlist(d: &sc_db::Design) -> Option<PortNames> {
        let top = d.top?;
        let mut out = PortNames::default();
        for p in d.module_ports(top) {
            let name = d.port_bit_name(p);
            let dir = *d.ports.dir.get(p);
            if dir != sc_db::PortDir::Output {
                out.inputs.push(name.clone());
            }
            if dir != sc_db::PortDir::Input {
                out.outputs.push(name);
            }
        }
        Some(out)
    }

    /// The distinct bits whose name matches one of the patterns, as `get_ports` names them:
    /// the timer resolves a port query with the same names and the same matcher
    /// (`sc_io::glob`), so a count here is the number of ports the query gets there.
    ///
    /// # Errors
    /// [`Budget`] when the matching needs more than `steps` steps.
    pub fn select(&self, patterns: &[String], steps: &mut u64) -> Result<BTreeSet<String>, Budget> {
        let pats: Vec<Pattern> = patterns.iter().map(|p| Pattern::parse(p)).collect();
        let all: BTreeSet<&String> = self.inputs.iter().chain(&self.outputs).collect();
        let mut out = BTreeSet::new();
        for name in all {
            for p in &pats {
                if p.matches(name, steps).ok_or(Budget)? {
                    out.insert(name.clone());
                    break;
                }
            }
        }
        Ok(out)
    }
}
