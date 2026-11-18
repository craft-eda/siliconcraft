//! The ports of the top module, for the size of a collection.
//!
//! The reader keeps object queries unresolved. `sizeof_collection` needs a number while the
//! file is read, so the caller may give the port bits of the top module; only `get_ports`,
//! `all_inputs` and `all_outputs` are counted from them.

use crate::glob::Pattern;
use std::collections::BTreeSet;

/// One bit of a top module port, by the names a constraint file finds it by.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PortName {
    /// The name of the bit: `name` for a scalar port, `name[bit]` for a bit of a vector.
    pub bit: String,
    /// The name of the vector, for a bit of a vector port: a pattern that matches it names
    /// every bit.
    pub vector: Option<String>,
}

impl PortName {
    /// The names of a port bit: `bit` is `None` for a scalar port. The rule is
    /// `sc_db::port_bit_names`, the one the timer uses.
    #[must_use]
    pub fn new(name: &str, bit: Option<i32>) -> PortName {
        let (bit, vector) = sc_db::port_bit_names(name, bit);
        PortName { bit, vector }
    }
}

/// The port bits of the top module. An inout port is in both lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortNames {
    /// The bits of input and inout ports.
    pub inputs: Vec<PortName>,
    /// The bits of output and inout ports.
    pub outputs: Vec<PortName>,
}

/// The matching budget ran out.
#[derive(Debug, PartialEq, Eq)]
pub struct Budget;

impl PortNames {
    /// The ports of the netlist top module of `d`, or `None` when no top is set. The port
    /// rows and their names come from `Design::module_ports` and `Design::port_names`, which
    /// the timer's source uses too, so both see the same ports under the same names.
    #[must_use]
    pub fn from_netlist(d: &sc_db::Design) -> Option<PortNames> {
        let top = d.top?;
        let mut out = PortNames::default();
        for p in d.module_ports(top) {
            let (bit, vector) = d.port_names(p);
            let name = PortName { bit, vector };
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

    /// The distinct bits that one of the patterns matches by the name of the bit or by the
    /// name of its vector, as `get_ports` names them: the timer resolves a port query by the
    /// same names with the same matcher (`sc_text::glob`), so a count here is the number of
    /// ports the query gets there.
    ///
    /// # Errors
    /// [`Budget`] when the matching needs more than `steps` steps.
    pub fn select(&self, patterns: &[String], steps: &mut u64) -> Result<BTreeSet<String>, Budget> {
        let pats: Vec<Pattern> = patterns.iter().map(|p| Pattern::parse(p)).collect();
        let all: BTreeSet<&PortName> = self.inputs.iter().chain(&self.outputs).collect();
        let mut out = BTreeSet::new();
        for name in all {
            for p in &pats {
                let mut hit = p.matches(&name.bit, steps).ok_or(Budget)?;
                if let (false, Some(v)) = (hit, &name.vector) {
                    hit = p.matches(v, steps).ok_or(Budget)?;
                }
                if hit {
                    out.insert(name.bit.clone());
                    break;
                }
            }
        }
        Ok(out)
    }
}
