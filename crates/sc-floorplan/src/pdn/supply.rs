//! `supply_nets`: declares the supply nets and connects the PG pins of the cells to them by
//! pin name pattern.
//!
//! The connection is a rule stored in the `pdn` extension, not a row of the pin table: a PG pin
//! of a master (a pin of use power or ground in the library) belongs to the first supply net
//! whose patterns match its name. The netlist keeps its signal nets only, so placement, timing
//! and the netlist writers do not see the supply nets as signal nets with every cell on them.
//! The nets themselves are nets of the top module, so special wiring can name them.

use sc_api::diag::Diagnostic;
use std::collections::BTreeMap;

use sc_core::id::{InstId, LibCellId, NetId};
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
    /// The names of the unconnected PG pins, sorted, each once.
    pub unconnected_names: Vec<String>,
    /// The warning `FLP0020` when some PG pin is unconnected.
    pub warning: Option<Diagnostic>,
    /// The warning `FLP0043` when strategies of the plan name nets no longer declared.
    pub dropped: Option<Diagnostic>,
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

/// The supply of each pin of a master, by pin index: the index in `data.supplies` of the
/// first supply whose patterns match a PG pin, `None` for a signal pin or a PG pin no pattern
/// matches. Each master is matched once, so the cost follows the masters, not the instances.
pub(crate) struct PinSupplies<'a> {
    data: &'a PdnData,
    memo: BTreeMap<LibCellId, Vec<Option<usize>>>,
}

impl<'a> PinSupplies<'a> {
    pub(crate) fn new(data: &'a PdnData) -> Self {
        Self {
            data,
            memo: BTreeMap::new(),
        }
    }

    /// The supplies of the pins of master `c`, by pin index.
    pub(crate) fn of(&mut self, libs: &LibSet, c: LibCellId) -> &[Option<usize>] {
        let data = self.data;
        self.memo.entry(c).or_insert_with(|| {
            libs.master(c)
                .pins
                .iter()
                .map(|p| {
                    if !matches!(p.use_, PinUse::Power | PinUse::Ground) {
                        return None;
                    }
                    data.supplies
                        .iter()
                        .position(|s| s.pins.iter().any(|pat| super::glob(pat, &p.name)))
                })
                .collect()
        })
    }
}

/// A supply net of the design with the PG pin names it connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SupplyPins {
    /// The net of the top module.
    pub net: NetId,
    /// Power or ground.
    pub use_: SupplyUse,
    /// The names of the PG pins of the masters of the top module's instances that belong to
    /// the net, sorted and each once.
    pub pins: Vec<String>,
}

/// The supply nets of the `pdn` extension, in declaration order, with the PG pin names that
/// connect to each. Empty when the design has no supply nets. Each master is matched once.
///
/// For DEF `SPECIALNETS` `( * pin )` connections, use [`def_supply_pins`], which leaves out any
/// name that is also a non-PG pin on an instantiated master of the top module.
///
/// # Errors
/// `FLP0010` without a top module, `FLP0040` for a supply net that is not a net of the top
/// module.
pub fn supply_pins(d: &Design) -> Result<Vec<SupplyPins>, Diagnostic> {
    let Some(data) = super::data_of(d).filter(|x| !x.supplies.is_empty()) else {
        return Ok(Vec::new());
    };
    let top = d
        .top
        .ok_or_else(|| Diagnostic::new(codes::NO_TOP, "the design has no top module"))?;
    let mut out = Vec::with_capacity(data.supplies.len());
    for s in &data.supplies {
        let net = top_net(d, top, &s.net).ok_or_else(|| {
            Diagnostic::new(
                codes::SUPPLY_NET_MISSING,
                format!(
                    "supply net `{}` is not a net of the top module; run `floorplan.supply_nets`",
                    s.net
                ),
            )
        })?;
        out.push((net, s.use_, std::collections::BTreeSet::new()));
    }
    if let Some(libs) = d.libs.as_deref() {
        let masters: std::collections::BTreeSet<LibCellId> =
            top_cells(d, top).into_iter().map(|(_, c)| c).collect();
        let mut rule = PinSupplies::new(data);
        for c in masters {
            for (p, sup) in libs.master(c).pins.iter().zip(rule.of(libs, c)) {
                if let Some(k) = *sup {
                    out[k].2.insert(p.name.clone());
                }
            }
        }
    }
    Ok(out
        .into_iter()
        .map(|(net, use_, pins)| SupplyPins {
            net,
            use_,
            pins: pins.into_iter().collect(),
        })
        .collect())
}

/// The supply nets of [`supply_pins`], with any pin name that is a non-PG pin (signal, clock or
/// analog) on any instantiated master of the top module left out. DEF `( * pin )` names a pin
/// on every component, so skipping colliding names keeps a signal pin from appearing connected
/// to a supply net.
///
/// # Errors
/// The errors of [`supply_pins`].
pub fn def_supply_pins(d: &Design) -> Result<Vec<SupplyPins>, Diagnostic> {
    let mut out = supply_pins(d)?;
    if out.is_empty() {
        return Ok(out);
    }
    let Some(top) = d.top else {
        return Ok(out);
    };
    let Some(libs) = d.libs.as_deref() else {
        return Ok(out);
    };
    let masters: std::collections::BTreeSet<LibCellId> =
        top_cells(d, top).into_iter().map(|(_, c)| c).collect();
    let mut non_pg: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for c in masters {
        for p in &libs.master(c).pins {
            if !matches!(p.use_, PinUse::Power | PinUse::Ground) {
                non_pg.insert(&p.name);
            }
        }
    }
    if !non_pg.is_empty() {
        for s in &mut out {
            s.pins.retain(|name| !non_pg.contains(name.as_str()));
        }
    }
    Ok(out)
}

/// Drops the strategies that name a net `nets` does not declare; their patterns stay, and the
/// plan is declared again by `pdn_plan`. Returns the warning `FLP0043` naming them, if any.
fn drop_gone(data: &mut PdnData, nets: &[Supply]) -> Option<Diagnostic> {
    let mut gone: Vec<String> = Vec::new();
    data.strategies.retain(|s| {
        let missing: Vec<&str> = s
            .nets
            .iter()
            .filter(|n| !nets.iter().any(|x| &x.net == *n))
            .map(String::as_str)
            .collect();
        if missing.is_empty() {
            return true;
        }
        gone.push(format!("`{}` (`{}`)", s.name, missing.join("`, `")));
        false
    });
    (!gone.is_empty()).then(|| {
        Diagnostic::new(
            codes::STRATEGY_DROPPED,
            format!(
                "{} strategies name supply nets that are no longer declared and are dropped: {}; declare them again with `floorplan.pdn_plan`",
                gone.len(),
                gone.join(", ")
            ),
        )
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
#[allow(
    clippy::too_many_lines,
    reason = "checks, one pass over the cells and the plan"
)]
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
    let dropped = drop_gone(&mut data, nets);
    data.built = vec![None; data.strategies.len()];

    let mut connected = 0u64;
    let mut unconnected = 0u64;
    let mut listed: Vec<String> = Vec::new();
    let mut unconnected_names: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut rule = PinSupplies::new(&data);
    for (inst, c) in top_cells(d, top) {
        let m = libs.master(c);
        for (p, sup) in m.pins.iter().zip(rule.of(libs, c)) {
            if !matches!(p.use_, PinUse::Power | PinUse::Ground) {
                continue;
            }
            let pin = &p.name;
            let Some(s) = sup.map(|k| &data.supplies[k]) else {
                unconnected += 1;
                unconnected_names.insert(pin.clone());
                if listed.len() < LISTED {
                    listed.push(
                        sc_core::hier_name::object_parts(
                            d.name(*d.insts.name.get(inst.raw())),
                            pin,
                        )
                        .concat(),
                    );
                }
                continue;
            };
            let want = match p.use_ {
                PinUse::Power => SupplyUse::Power,
                _ => SupplyUse::Ground,
            };
            if s.use_ != want {
                return Err(Diagnostic::new(
                    codes::PG_USE,
                    format!(
                        "supply net `{}` ({}) matches pin `{pin}` of master `{}`, which is a {} pin",
                        s.net,
                        use_name(s.use_),
                        m.name,
                        use_name(want)
                    ),
                ));
            }
            connected += 1;
        }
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
        unconnected_names: unconnected_names.into_iter().collect(),
        warning,
        dropped,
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
