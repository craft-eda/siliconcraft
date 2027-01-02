//! Checks of the supply nets of the power grid and the pad ring against the power intent.
//!
//! The data is plain: [`SupplyIntent`] holds the names that the power intent declares, so this
//! crate has no dependency on the power intent crates. Net names are compared as written
//! (exact, case-sensitive) and are the names of nets of the top scope, as the grid names them;
//! a net of a lower scope has to be left out or given as its full path by the caller. The
//! diagnostics come in a total order: by net name (the port name for a port with no net), then
//! by rule order (the port order for ports), then by kind (undeclared net, one rule for all
//! domains, port without net).
//!
//! The power intent record fills [`SupplyIntent`]. The strategies of the grid name only
//! supplies of the record (the reader checks it), so the supply rules are the whole grid. A rule
//! of one net is an error when the domains that give power (or ground) nets differ in them; a
//! domain that gives none for the use is not compared.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use sc_pins::IoRules;

use crate::codes;
use crate::pdn::data::{PdnData, SupplyUse};

/// What the power intent declares about supplies. The power intent record fills it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SupplyIntent {
    /// The names of the supply nets the intent declares.
    pub nets: BTreeSet<String>,
    /// Each supply port of the intent and the net it connects to, if any.
    pub ports: Vec<(String, Option<String>)>,
    /// The power domains with the supply nets of their primary supply.
    pub domains: Vec<DomainSupplies>,
}

/// The supply nets one power domain gets its power and its ground from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomainSupplies {
    /// The name of the domain.
    pub name: String,
    /// The nets of its power function.
    pub power: BTreeSet<String>,
    /// The nets of its ground function.
    pub ground: BTreeSet<String>,
}

impl SupplyIntent {
    /// The nets that the domains have for `use_`, as `(domain, nets)`, for the domains that
    /// give any.
    fn domain_nets(&self, use_: SupplyUse) -> Vec<(&str, &BTreeSet<String>)> {
        self.domains
            .iter()
            .map(|d| {
                let nets = match use_ {
                    SupplyUse::Power => &d.power,
                    SupplyUse::Ground => &d.ground,
                };
                (d.name.as_str(), nets)
            })
            .filter(|(_, n)| !n.is_empty())
            .collect()
    }
}

/// A diagnostic with its sort key: net (or port) name, rule order, kind (0 net, 1 rule, 2 port).
type Keyed = ((String, usize, u8), Diagnostic);

fn sorted(mut v: Vec<Keyed>) -> Vec<Diagnostic> {
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v.into_iter().map(|(_, d)| d).collect()
}

/// Checks the supply rules of the power grid against the intent.
///
/// `FLP0155` for a net of a rule that the intent does not declare, `FLP0156` for a supply port
/// that no net of the rules carries (or that connects to no net), `FLP0157` for each rule whose
/// pins take one net in every domain when the domains differ in the nets of that use (a net that
/// all domains share, a common ground say, passes).
#[must_use]
pub fn check_grid(record: &PdnData, intent: &SupplyIntent) -> Vec<Diagnostic> {
    let mut out: Vec<Keyed> = Vec::new();
    for (i, s) in record.supplies.iter().enumerate() {
        if !intent.nets.contains(&s.net) {
            out.push((
                (s.net.clone(), i, 0),
                Diagnostic::new(
                    codes::SUPPLY_NET_UNDECLARED,
                    format!(
                        "supply net `{}` of supply rule {} (pins {}) is not declared by the power intent",
                        s.net,
                        i + 1,
                        s.pins.join(", ")
                    ),
                ),
            ));
        }
        let per_domain = intent.domain_nets(s.use_);
        if per_domain.windows(2).any(|w| w[0].1 != w[1].1) {
            let shown: Vec<String> = per_domain
                .iter()
                .map(|(d, n)| format!("{d}: {}", n.iter().cloned().collect::<Vec<_>>().join(", ")))
                .collect();
            out.push((
                (s.net.clone(), i, 1),
                Diagnostic::new(
                    codes::SUPPLY_RULE_ONE_FOR_ALL,
                    format!(
                        "supply rule {} connects the pins {} to net `{}` in every domain, but the domains of the power intent have different {} nets ({}); the grid has no per-domain rule",
                        i + 1,
                        s.pins.join(", "),
                        s.net,
                        match s.use_ {
                            SupplyUse::Power => "power",
                            SupplyUse::Ground => "ground",
                        },
                        shown.join("; ")
                    ),
                ),
            ));
        }
    }
    let grid: BTreeSet<&str> = record.supplies.iter().map(|s| s.net.as_str()).collect();
    for (k, (port, net)) in intent.ports.iter().enumerate() {
        let (key, msg) = match net {
            Some(n) if grid.contains(n.as_str()) => continue,
            Some(n) => (
                n.clone(),
                format!(
                    "supply port `{port}` connects to net `{n}`, which the power grid does not have"
                ),
            ),
            None => (
                port.clone(),
                format!(
                    "supply port `{port}` connects to no net, so the power grid has none for it"
                ),
            ),
        };
        out.push(((key, k, 2), Diagnostic::new(codes::SUPPLY_PORT_NO_NET, msg)));
    }
    sorted(out)
}

/// Checks the supply nets of the pad rules against the intent: the net of each supply role and
/// each chip net of `io_ring_nets`. `FLP0155` for a net the intent does not declare.
#[must_use]
pub fn check_pads(io: &IoRules, intent: &SupplyIntent) -> Vec<Diagnostic> {
    let mut out: Vec<Keyed> = Vec::new();
    let mut undeclared = |net: &str, order: usize, place: String| {
        if !intent.nets.contains(net) {
            out.push((
                (net.to_string(), order, 0),
                Diagnostic::new(
                    codes::SUPPLY_NET_UNDECLARED,
                    format!("supply net `{net}` of {place} is not declared by the power intent"),
                ),
            ));
        }
    };
    for (i, role) in sc_pins::SupplyRole::ALL.iter().enumerate() {
        if let Some(n) = &io.supply_nets[i] {
            undeclared(n, i, format!("the supply role {}", role.key()));
        }
    }
    for (j, r) in io.ring_nets.iter().enumerate() {
        undeclared(
            &r.net,
            sc_pins::SupplyRole::ALL.len() + j,
            format!("the ring rail pin `{}`", r.pin),
        );
    }
    sorted(out)
}
