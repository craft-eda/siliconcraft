//! Power domains, composite domains and logic ports and nets (6.13, 6.16, 6.18, 6.19, 6.20).
//!
//! The model keeps what each command wrote. An element list is kept as the roots the file
//! named, never expanded to the leaves below them (5.9.3), and `None` is a list that no command
//! gave while `Some` of an empty list is `{}` written on purpose (5.9.1 i, m): the two mean
//! different things. [`domains`] collapses a domain and its `-update` commands (8.3.2 b).

use craft_core::hier_name::HierPath;

use super::supply::{Direction, Function, Ref};
use super::{CommandKind, Model};

/// A supply set handle of a domain made with `-supply {handle [ref]}`: with a `ref`, the
/// association `associate_supply_set ref -handle domain.handle` is implied (6.20).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DomainSupply {
    /// The handle, a simple name; `primary` is the predefined one.
    pub handle: String,
    /// The supply set associated with it, if the command gave one.
    pub set: Option<Ref>,
}

/// `-define_func_type {function pg_type_list}` (6.20): the `pg_types` a function of the primary
/// supply set connects to.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FuncType {
    /// The supply function.
    pub function: Function,
    /// The `pg_type` values, as written.
    pub pg_types: Vec<String>,
}

/// One `create_power_domain` or `create_composite_domain` command.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DomainCmd {
    /// The path of the domain from the top of the design: the scope the command ran in and the
    /// name. A composite domain is made in the current scope too.
    pub name: HierPath,
    /// The command was `create_composite_domain`.
    pub composite: bool,
    /// `-update` was given.
    pub update: bool,
    /// `-atomic` was given.
    pub atomic: bool,
    /// `-elements`: the rooted instances, `.` as the path of the scope. `None` if not given.
    pub elements: Option<Vec<HierPath>>,
    /// `-exclude_elements`. `None` if not given.
    pub exclude: Option<Vec<HierPath>>,
    /// `-subdomains`: the rooted domains. `None` if not given.
    pub subdomains: Option<Vec<HierPath>>,
    /// `-supply`, in order.
    pub supplies: Vec<DomainSupply>,
    /// `-available_supplies`. `None` if not given, `Some` of nothing for `{}`.
    pub available: Option<Vec<Ref>>,
    /// `-boundary_supplies`. `None` if not given, `Some` of nothing for `{}`.
    pub boundary: Option<Vec<Ref>>,
    /// `-define_func_type`, in order.
    pub func_types: Vec<FuncType>,
}

/// `create_logic_port` (6.19).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LogicPort {
    /// The name in the current scope.
    pub name: String,
    /// `-direction`; the default is [`Direction::DEFAULT`].
    pub direction: Option<Direction>,
}

/// A port named by `connect_logic_net`: the pin `pin` of the instance `instance`, or the port
/// `pin` of the scope `instance` itself for a name without a `/`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PortRef {
    /// The instance, or the current scope, from the top of the design.
    pub instance: HierPath,
    /// The port or pin name.
    pub pin: String,
    /// The name was `pin` alone: a port on the interface of the current scope.
    pub of_scope: bool,
}

/// `connect_logic_net` (6.13).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LogicConnection {
    /// The path of the logic net.
    pub net: HierPath,
    /// The ports, in the order written.
    pub ports: Vec<PortRef>,
    /// `-reconnect` was given.
    pub reconnect: bool,
}

/// A domain with its commands collapsed (8.3.2 b): lists are additive, the first command
/// gives the place.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Domain {
    /// The path of the domain.
    pub name: HierPath,
    /// A composite domain: made by `create_composite_domain` or with `-subdomains`.
    pub composite: bool,
    /// Some command gave `-atomic`.
    pub atomic: bool,
    /// The element roots of all commands, in order, without repeats; `None` if no command
    /// gave `-elements`.
    pub elements: Option<Vec<HierPath>>,
    /// The excluded roots; `None` if no command gave `-exclude_elements`.
    pub exclude: Option<Vec<HierPath>>,
    /// The subdomains; `None` if no command gave `-subdomains`.
    pub subdomains: Option<Vec<HierPath>>,
    /// The supply handles, in order.
    pub supplies: Vec<DomainSupply>,
    /// The union of the `-available_supplies` of all commands; `None` if none gave it.
    pub available: Option<Vec<Ref>>,
    /// The union of the `-boundary_supplies`; `None` if none gave it.
    pub boundary: Option<Vec<Ref>>,
    /// The `-define_func_type` entries of all commands.
    pub func_types: Vec<FuncType>,
    /// The index into [`Model::files`] and the line of the first command.
    pub at: (u32, u32),
}

/// The members of one list, for the test of a repeat.
struct Seen<T> {
    seen: std::collections::HashSet<T>,
}

impl<T> Default for Seen<T> {
    fn default() -> Self {
        Seen {
            seen: std::collections::HashSet::new(),
        }
    }
}

/// Adds the items of `from` that `into` has not, in order. A set of the members makes each
/// item cost one lookup, so a list of n items costs n, not n squared.
fn extend<T: Clone + Eq + std::hash::Hash>(
    into: &mut Option<Vec<T>>,
    seen: &mut Seen<T>,
    from: Option<&Vec<T>>,
) {
    let Some(from) = from else { return };
    let list = into.get_or_insert_with(Vec::new);
    for x in from {
        if seen.seen.insert(x.clone()) {
            list.push(x.clone());
        }
    }
}

/// The sets of members of the lists of one domain.
#[derive(Default)]
struct Sets {
    elements: Seen<HierPath>,
    exclude: Seen<HierPath>,
    subdomains: Seen<HierPath>,
    available: Seen<Ref>,
    boundary: Seen<Ref>,
}

/// The domains of the model, one per name, in the order of their paths, with each domain and
/// its `-update` commands collapsed.
#[must_use]
pub fn domains(model: &Model) -> Vec<Domain> {
    let mut out: std::collections::BTreeMap<HierPath, Domain> = std::collections::BTreeMap::new();
    let mut sets: std::collections::HashMap<HierPath, Sets> = std::collections::HashMap::new();
    for rec in &model.commands {
        let CommandKind::CreateDomain(c) = &rec.kind else {
            continue;
        };
        let d = out.entry(c.name.clone()).or_insert_with(|| Domain {
            name: c.name.clone(),
            composite: c.composite || c.subdomains.is_some(),
            atomic: false,
            elements: None,
            exclude: None,
            subdomains: None,
            supplies: Vec::new(),
            available: None,
            boundary: None,
            func_types: Vec::new(),
            at: (rec.file, rec.line),
        });
        d.atomic |= c.atomic;
        let m = sets.entry(c.name.clone()).or_default();
        extend(&mut d.elements, &mut m.elements, c.elements.as_ref());
        extend(&mut d.exclude, &mut m.exclude, c.exclude.as_ref());
        extend(&mut d.subdomains, &mut m.subdomains, c.subdomains.as_ref());
        extend(&mut d.available, &mut m.available, c.available.as_ref());
        extend(&mut d.boundary, &mut m.boundary, c.boundary.as_ref());
        for s in &c.supplies {
            if !d.supplies.contains(s) {
                d.supplies.push(s.clone());
            }
        }
        d.func_types.extend(c.func_types.iter().cloned());
    }
    out.into_values().collect()
}
