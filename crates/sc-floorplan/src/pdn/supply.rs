//! `supply_nets`: declares the supply nets and connects the PG pins of the cells to them by
//! pin name pattern.
//!
//! The connection is a rule stored in the `pdn` extension, not a row of the pin table: a PG pin
//! of a master (a pin of use power or ground in the library) belongs to the first supply net
//! whose patterns match its name. The netlist keeps its signal nets only, so placement, timing
//! and the netlist writers do not see the supply nets as signal nets with every cell on them.
//! The nets themselves are nets of the top module, so special wiring can name them.

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, NetId};
use sc_core::names::NameLookup;
use sc_db::library::PinUse;
use sc_db::{Design, LibSet, MasterRef, Snapshot};

use super::data::{PdnData, Supply, SupplyUse};
use crate::codes;

/// How many `instance/pin` names a message lists.
pub const LISTED: usize = 10;

/// What [`supply_nets`] found.
#[derive(Debug)]
pub struct SupplyPlan {
    /// The new value of the `pdn` extension.
    pub data: PdnData,
    /// The supply nets that the top module does not have yet, in declaration order.
    pub add_nets: Vec<String>,
    /// The PG pins of instances that a supply net connects.
    pub connected: u64,
    /// The PG pins of instances that no supply net connects.
    pub unconnected: u64,
    /// The warning `FLP0020` when some PG pin is unconnected.
    pub warning: Option<Diagnostic>,
}

/// The live scalar net of the top module named `name`.
pub(crate) fn top_net(d: &Design, top: sc_core::id::ModuleId, name: &str) -> Option<NetId> {
    let n = &d.nets;
    (0..n.len())
        .find(|&i| {
            *n.alive.get(i)
                && *n.parent.get(i) == top
                && *n.bit.get(i) == i32::MIN
                && d.name(*n.name.get(i)) == name
        })
        .map(NetId::new)
}

/// The live library-cell instances of the top module, in ID order.
pub(crate) fn top_cells(
    d: &Design,
    top: sc_core::id::ModuleId,
) -> Vec<(InstId, sc_core::id::LibCellId)> {
    let t = &d.insts;
    (0..t.len())
        .filter(|&i| *t.alive.get(i) && *t.parent.get(i) == top)
        .filter_map(|i| match *t.master.get(i) {
            MasterRef::LibCell(c) => Some((InstId::new(i), c)),
            MasterRef::Module(_) => None,
        })
        .collect()
}

/// The PG pins of the instances: `(instance, pin name, use)`, in instance and pin order.
pub(crate) fn pg_pins<'a>(
    d: &'a Design,
    libs: &'a LibSet,
    top: sc_core::id::ModuleId,
) -> impl Iterator<Item = (InstId, &'a str, PinUse)> + 'a {
    top_cells(d, top).into_iter().flat_map(move |(inst, c)| {
        libs.master(c)
            .pins
            .iter()
            .filter(|p| matches!(p.use_, PinUse::Power | PinUse::Ground))
            .map(move |p| (inst, p.name.as_str(), p.use_))
    })
}

fn decl_error(msg: String) -> Diagnostic {
    Diagnostic::new(codes::SUPPLY_DECL, msg)
}

/// Plans the supply nets. Nothing changes the design.
///
/// # Errors
/// `FLP0009`, `FLP0010` without a library or top module, `FLP0019` for a bad declaration,
/// `FLP0024` when strategies are built, `FLP0021` when a net's pattern matches a pin of the
/// other use.
pub fn supply_nets(snap: &Snapshot, nets: &[Supply]) -> Result<SupplyPlan, Diagnostic> {
    let (d, libs, top) = super::context(snap)?;
    if nets.is_empty() {
        return Err(decl_error("the list of supply nets is empty".into()));
    }
    for (i, s) in nets.iter().enumerate() {
        if s.net.is_empty() {
            return Err(decl_error(format!("supply net {i} has an empty name")));
        }
        if nets[..i].iter().any(|o| o.net == s.net) {
            return Err(decl_error(format!(
                "supply net `{}` is declared twice",
                s.net
            )));
        }
        if s.pins.is_empty() {
            return Err(decl_error(format!(
                "supply net `{}` has no pin pattern",
                s.net
            )));
        }
        if s.pins.iter().any(String::is_empty) {
            return Err(decl_error(format!(
                "supply net `{}` has an empty pin pattern",
                s.net
            )));
        }
    }
    let old = super::data_of(d).cloned().unwrap_or_default();
    if old.any_built() {
        return Err(Diagnostic::new(
            codes::BUILT,
            "the power grid has built strategies; remove them with `floorplan.pdn_remove` before declaring the supply nets again",
        ));
    }
    let mut data = PdnData {
        supplies: nets.to_vec(),
        ..old
    };
    // A strategy that names a net that is no longer declared is dropped with its pattern
    // kept: the plan is declared again by `pdn_plan`.
    data.strategies
        .retain(|s| s.nets.iter().all(|n| nets.iter().any(|x| &x.net == n)));
    data.built = vec![None; data.strategies.len()];

    let mut connected = 0u64;
    let mut unconnected = 0u64;
    let mut listed: Vec<String> = Vec::new();
    for (inst, pin, use_) in pg_pins(d, libs, top) {
        let Some(s) = data.supply_of_pin(pin) else {
            unconnected += 1;
            if listed.len() < LISTED {
                listed.push(format!("{}/{pin}", d.name(*d.insts.name.get(inst.raw()))));
            }
            continue;
        };
        let want = match use_ {
            PinUse::Power => SupplyUse::Power,
            _ => SupplyUse::Ground,
        };
        if s.use_ != want {
            let master = match *d.insts.master.get(inst.raw()) {
                MasterRef::LibCell(c) => libs.master(c).name.clone(),
                MasterRef::Module(_) => String::new(),
            };
            return Err(Diagnostic::new(
                codes::PG_USE,
                format!(
                    "supply net `{}` ({}) matches pin `{pin}` of master `{master}`, which is a {} pin",
                    s.net,
                    use_name(s.use_),
                    use_name(want)
                ),
            ));
        }
        connected += 1;
    }
    let warning = (unconnected > 0).then(|| {
        Diagnostic::new(
            codes::UNCONNECTED_PG,
            format!(
                "{unconnected} PG pins of instances match no supply net, for example {}",
                listed.join(", ")
            ),
        )
    });
    let add_nets = nets
        .iter()
        .filter(|s| top_net(d, top, &s.net).is_none())
        .map(|s| s.net.clone())
        .collect();
    Ok(SupplyPlan {
        data,
        add_nets,
        connected,
        unconnected,
        warning,
    })
}

/// `power` or `ground`.
#[must_use]
pub fn use_name(u: SupplyUse) -> &'static str {
    match u {
        SupplyUse::Power => "power",
        SupplyUse::Ground => "ground",
    }
}
