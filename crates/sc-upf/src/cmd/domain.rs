//! The domain commands `create_power_domain` (6.20) and `create_composite_domain` (6.16), and
//! the logic commands `create_logic_port` (6.19), `create_logic_net` (6.18) and
//! `connect_logic_net` (6.13).
//!
//! An element list is checked name by name against the design and kept as the roots the file
//! named. Two checks need all the commands (an `-update` can exclude a root later), so they run
//! when the files have ended ([`check_domains`]): 5.7.2 and 5.7.9 for the domains an instance is
//! named by, and the atomic domains of 6.20. They work on the roots and not on the leaves below
//! them, so their cost follows the size of the intent.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use craft_api::diag::Code;
use craft_core::hier_name::{HierPath, seg};
use craft_tclcore::{Exception, MoltResult, Value};

use crate::cmd::supply::{
    bad_value, has_power_or_ground, parse_ref, refs, require_set, simple_name, words,
};
use crate::cmd::{Opt, Spec, parse};
use crate::codes::{
    UPF0029, UPF0030, UPF0032, UPF0034, UPF0035, UPF0041, UPF0044, UPF0046, UPF0047, UPF0049,
    UPF0054, UPF0055, UPF0074,
};
use crate::interp::{Host, I, Where, host};
use crate::load::name_error;
use crate::model::{
    CommandKind, Direction, Domain, DomainCmd, DomainSupply, FuncType, Function, LogicConnection,
    LogicPort, PortRef, Ref, domains,
};
use crate::view::DesignView;

/// What the domain commands made.
#[derive(Default)]
pub(crate) struct DomainIndex {
    map: BTreeMap<HierPath, Info>,
    /// The logic net each port was connected to (6.13 e).
    connected: BTreeMap<PortRef, String>,
}

struct Info {
    composite: bool,
    /// The base command gave `-available_supplies`.
    available: bool,
    /// The base command gave `-boundary_supplies`.
    boundary: bool,
    handles: BTreeSet<String>,
    /// The subdomains of all commands.
    subdomains: BTreeSet<HierPath>,
}

/// The domain `path` is made by an earlier command, or [`UPF0044`].
pub(super) fn require_domain(h: &mut Host, cmd: &str, path: &HierPath) -> Result<(), Exception> {
    if h.domains.map.contains_key(path) {
        return Ok(());
    }
    let msg = format!(
        "`{cmd}`: `/{}` is not a power domain that an earlier command made",
        path.as_flat()
    );
    Err(h.raise(UPF0044, &msg))
}

/// The subdomains named so far for the composite domain `path`; `None` if `path` is no
/// composite domain the file made.
pub(super) fn subdomains_of<'a>(h: &'a Host, path: &HierPath) -> Option<&'a BTreeSet<HierPath>> {
    h.domains
        .map
        .get(path)
        .filter(|i| i.composite)
        .map(|i| &i.subdomains)
}

// Task 6a
/// Whether the domain `path` has the supply set handle `name` from `-supply`.
pub(super) fn domain_has_handle(h: &Host, path: &HierPath, name: &str) -> bool {
    h.domains
        .map
        .get(path)
        .is_some_and(|i| i.handles.contains(name))
}

/// The handle `hd` of a domain: for a domain the file made, the first part is `primary` or a
/// handle of `-supply`, or the name of a strategy (checked when strategies are read). A handle
/// of a name that is no domain is checked by its own command.
pub(super) fn check_handle(h: &mut Host, cmd: &str, hd: &Ref) -> Result<(), Exception> {
    let Some(info) = h.domains.map.get(&hd.path) else {
        return Ok(());
    };
    if hd.handle.len() == 1 && hd.handle[0] != "primary" && !info.handles.contains(&hd.handle[0]) {
        let msg = format!(
            "`{cmd}`: `{}` is no supply set handle of the domain: `-supply` did not define `{}`",
            hd.display(),
            hd.handle[0]
        );
        return Err(h.raise(UPF0032, &msg));
    }
    Ok(())
}

/// An association of `domain.primary` with a set that has a power or ground function: a second
/// one is [`UPF0041`] (6.43).
pub(super) fn mark_primary(
    h: &mut Host,
    cmd: &str,
    hd: &Ref,
    sets: &[Ref],
) -> Result<(), Exception> {
    if hd.handle.as_slice() != ["primary"] || !h.domains.map.contains_key(&hd.path) {
        return Ok(());
    }
    if sets.iter().any(|s| has_power_or_ground(h, s)) {
        if h.supply.primary_set.contains(&hd.path) {
            let msg = format!(
                "`{cmd}`: the primary supply set of `{}` has a power or ground association already (6.43)",
                hd.display()
            );
            return Err(h.raise(UPF0041, &msg));
        }
        h.supply.primary_set.insert(hd.path.clone());
    }
    Ok(())
}

/// The path of the name `text` (`.` is the current scope), which has to be an instance of the
/// design.
fn instance(h: &mut Host, cmd: &str, text: &str) -> Result<HierPath, Exception> {
    let path = if text == "." {
        h.scope.current.clone()
    } else {
        match h.scope.resolve(text) {
            Ok(p) => p,
            Err(e) => return Err(name_error(h, text, &e)),
        }
    };
    if !h.overlay().instance_exists(&path) {
        let msg = format!(
            "`{cmd}`: `{text}` (`/{}`) is not an instance of the design",
            path.as_flat()
        );
        return Err(h.raise(UPF0044, &msg));
    }
    Ok(path)
}

fn element_list(h: &mut Host, cmd: &str, opt: &str, v: &Value) -> Result<Vec<HierPath>, Exception> {
    let list = words(h, cmd, &format!("`{opt}`"), v)?;
    list.iter().map(|w| instance(h, cmd, w)).collect()
}

fn domain_list(h: &mut Host, cmd: &str, v: &Value) -> Result<Vec<HierPath>, Exception> {
    let list = words(h, cmd, "`-subdomains`", v)?;
    let mut out = Vec::new();
    for w in list {
        let p = match h.scope.resolve(&w) {
            Ok(p) => p,
            Err(e) => return Err(name_error(h, &w, &e)),
        };
        require_domain(h, cmd, &p)?;
        out.push(p);
    }
    Ok(out)
}

/// `-supply {handle [ref]}`.
fn supply(h: &mut Host, cmd: &str, v: &Value) -> Result<DomainSupply, Exception> {
    let w = words(h, cmd, "`-supply`", v)?;
    if w.is_empty() || w.len() > 2 {
        let msg = format!(
            "`{cmd}`: `-supply {}` is not `{{supply_set_handle [supply_set_ref]}}`",
            v.as_str()
        );
        return Err(bad_value(h, &msg));
    }
    let handle = simple_name(h, cmd, &w[0])?;
    let set = match w.get(1) {
        Some(r) => {
            let r = parse_ref(h, r)?;
            require_set(h, cmd, &r)?;
            Some(r)
        }
        None => None,
    };
    Ok(DomainSupply { handle, set })
}

fn supply_list(h: &mut Host, cmd: &str, opt: &str, v: &Value) -> Result<Vec<Ref>, Exception> {
    let list = refs(h, cmd, &format!("the list of `{opt}`"), v)?;
    for r in &list {
        require_set(h, cmd, r)?;
    }
    Ok(list)
}

/// What a domain command gave.
struct Given {
    name: String,
    composite: bool,
    update: bool,
    atomic: bool,
    elements: Option<Vec<HierPath>>,
    exclude: Option<Vec<HierPath>>,
    subdomains: Option<Vec<HierPath>>,
    supplies: Vec<DomainSupply>,
    available: Option<Vec<Ref>>,
    boundary: Option<Vec<Ref>>,
    func_types: Vec<FuncType>,
}

/// Checks and records one domain command.
fn make(h: &mut Host, cmd: &str, g: Given) -> Result<(), Exception> {
    let Ok(leaf) = seg(&g.name) else {
        let msg = format!("`{cmd}`: `{}` is not a simple name", g.name);
        return Err(h.raise(crate::codes::UPF0027, &msg));
    };
    let path = h.scope.current.join(leaf);
    let shown = format!("/{}", path.as_flat());
    if g.elements.is_some() && g.subdomains.is_some() {
        let msg = format!("`{cmd}`: `-elements` and `-subdomains` exclude each other (6.20)");
        return Err(h.raise(UPF0034, &msg));
    }
    let prior = h
        .domains
        .map
        .get(&path)
        .map(|i| (i.composite, i.available, i.boundary));
    match (prior.is_some(), g.update) {
        (false, true) => {
            let msg =
                format!("`{cmd}`: `-update` for `{shown}`, which no earlier command made (5.10)");
            return Err(h.raise(UPF0029, &msg));
        }
        (true, false) => {
            let msg = format!(
                "`{cmd}`: `{shown}` is made already; a later command for it needs `-update` (5.10)"
            );
            return Err(h.raise(UPF0030, &msg));
        }
        _ => {}
    }
    let composite = prior.map_or(g.composite || g.subdomains.is_some(), |i| i.0);
    if prior.is_some() {
        if composite && g.elements.is_some() {
            let msg = format!("`{cmd}`: `{shown}` is a composite domain and has no `-elements`");
            return Err(h.raise(UPF0034, &msg));
        }
        if !composite && g.subdomains.is_some() {
            let msg = format!(
                "`{cmd}`: `{shown}` is a power domain, not a composite one, and takes no `-subdomains`"
            );
            return Err(h.raise(UPF0034, &msg));
        }
    }
    let (base_avail, base_boundary) = prior
        .map_or((g.available.is_some(), g.boundary.is_some()), |i| {
            (i.1, i.2)
        });
    if prior.is_none() && g.boundary.is_some() && g.available.is_none() {
        let msg = format!(
            "`{cmd}`: `-boundary_supplies` needs `-available_supplies` in the base command (6.20)"
        );
        return Err(h.raise(UPF0049, &msg));
    }
    if prior.is_some() {
        let bad = if g.available.is_some() && !base_avail {
            Some("-available_supplies")
        } else if g.boundary.is_some() && !base_boundary {
            Some("-boundary_supplies")
        } else {
            None
        };
        if let Some(o) = bad {
            let msg = format!(
                "`{cmd}`: `{o}` in an update of `{shown}`, whose base command did not give it (6.20)"
            );
            return Err(h.raise(UPF0049, &msg));
        }
    }
    // The primary supply set takes a power or ground function once (6.43).
    let mut primary = false;
    for s in &g.supplies {
        if s.handle == "primary"
            && let Some(set) = &s.set
            && has_power_or_ground(h, set)
        {
            if primary || h.supply.primary_set.contains(&path) {
                let msg = format!(
                    "`{cmd}`: the primary supply set of `{shown}` has a power or ground association already (6.43)"
                );
                return Err(h.raise(UPF0041, &msg));
            }
            primary = true;
        }
    }
    if primary {
        h.supply.primary_set.insert(path.clone());
    }
    let info = h.domains.map.entry(path.clone()).or_insert_with(|| Info {
        composite,
        available: base_avail,
        boundary: base_boundary,
        handles: BTreeSet::new(),
        subdomains: BTreeSet::new(),
    });
    for s in &g.supplies {
        info.handles.insert(s.handle.clone());
    }
    info.subdomains
        .extend(g.subdomains.iter().flatten().cloned());
    h.record(CommandKind::CreateDomain(DomainCmd {
        name: path,
        composite: g.composite,
        update: g.update,
        atomic: g.atomic,
        elements: g.elements,
        exclude: g.exclude,
        subdomains: g.subdomains,
        supplies: g.supplies,
        available: g.available,
        boundary: g.boundary,
        func_types: g.func_types,
    }));
    Ok(())
}

const CREATE_POWER_DOMAIN: Spec = Spec {
    name: "create_power_domain",
    usage: "create_power_domain domain_name [-atomic] [-elements element_list] [-subdomains domain_list] [-exclude_elements exclude_list] [-supply {supply_set_handle [supply_set_ref]}]* [-available_supplies supply_set_ref_list [-boundary_supplies supply_set_ref_list]] [-define_func_type {supply_function pg_type_list}]* [-update]",
    positional: (1, 1),
    opts: &[
        Opt::flag("-atomic"),
        Opt::value("-elements"),
        Opt::value("-subdomains"),
        Opt::value("-exclude_elements"),
        Opt::repeated("-supply"),
        Opt::value("-available_supplies"),
        Opt::value("-boundary_supplies"),
        Opt::repeated("-define_func_type"),
        Opt::flag("-update"),
    ],
};

/// `create_power_domain` (6.20).
pub(super) fn create_power_domain(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_POWER_DOMAIN)?;
    let h = host(interp);
    let cmd = CREATE_POWER_DOMAIN.name;
    let elements = match args.value("-elements") {
        Some(v) => Some(element_list(h, cmd, "-elements", v)?),
        None => None,
    };
    let exclude = match args.value("-exclude_elements") {
        Some(v) => Some(element_list(h, cmd, "-exclude_elements", v)?),
        None => None,
    };
    let subdomains = match args.value("-subdomains") {
        Some(v) => Some(domain_list(h, cmd, v)?),
        None => None,
    };
    let mut supplies = Vec::new();
    for v in args.values("-supply") {
        supplies.push(supply(h, cmd, v)?);
    }
    let available = match args.value("-available_supplies") {
        Some(v) => Some(supply_list(h, cmd, "-available_supplies", v)?),
        None => None,
    };
    let boundary = match args.value("-boundary_supplies") {
        Some(v) => Some(supply_list(h, cmd, "-boundary_supplies", v)?),
        None => None,
    };
    let mut func_types = Vec::new();
    for v in args.values("-define_func_type") {
        let w = words(h, cmd, "`-define_func_type`", v)?;
        let (Some(f), pg) = (w.first().and_then(|f| Function::parse(f)), w.get(1)) else {
            let msg = format!(
                "`{cmd}`: `-define_func_type {}` is not `{{supply_function pg_type_list}}`",
                v.as_str()
            );
            return Err(bad_value(h, &msg));
        };
        let pg_types = match pg {
            Some(p) => words(h, cmd, "the pg_type list", &Value::from(p.as_str()))?,
            None => Vec::new(),
        };
        if w.len() != 2 || pg_types.is_empty() {
            let msg = format!(
                "`{cmd}`: `-define_func_type {}` is not `{{supply_function pg_type_list}}`",
                v.as_str()
            );
            return Err(bad_value(h, &msg));
        }
        func_types.push(FuncType {
            function: f,
            pg_types,
        });
    }
    let name = args.positional[0].as_str().to_owned();
    let g = Given {
        name,
        composite: false,
        update: args.has("-update"),
        atomic: args.has("-atomic"),
        elements,
        exclude,
        subdomains,
        supplies,
        available,
        boundary,
        func_types,
    };
    make(h, cmd, g)?;
    Ok(Value::empty())
}

const CREATE_COMPOSITE_DOMAIN: Spec = Spec {
    name: "create_composite_domain",
    usage: "create_composite_domain composite_domain_name [-subdomains subdomain_list] [-supply {supply_set_handle [supply_set_ref]}] [-update]",
    positional: (1, 1),
    opts: &[
        Opt::value("-subdomains"),
        Opt::value("-supply"),
        Opt::flag("-update"),
    ],
};

/// `create_composite_domain` (6.16).
pub(super) fn create_composite_domain(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_COMPOSITE_DOMAIN)?;
    let h = host(interp);
    let cmd = CREATE_COMPOSITE_DOMAIN.name;
    let subdomains = match args.value("-subdomains") {
        Some(v) => Some(domain_list(h, cmd, v)?),
        None => None,
    };
    let mut supplies = Vec::new();
    if let Some(v) = args.value("-supply") {
        let s = supply(h, cmd, v)?;
        if s.handle != "primary" {
            let msg = format!(
                "`{cmd}`: only the primary supply set handle can be given with `-supply`, not `{}` (6.16)",
                s.handle
            );
            return Err(bad_value(h, &msg));
        }
        supplies.push(s);
    }
    let g = Given {
        name: args.positional[0].as_str().to_owned(),
        composite: true,
        update: args.has("-update"),
        atomic: false,
        elements: None,
        exclude: None,
        subdomains,
        supplies,
        available: None,
        boundary: None,
        func_types: Vec::new(),
    };
    make(h, cmd, g)?;
    Ok(Value::empty())
}

// ---- the checks after the files ----------------------------------------------------------------

/// The depth of the deepest member of `set` at or above `path`.
fn deepest(view: &dyn DesignView, set: &HashSet<HierPath>, path: &HierPath) -> Option<usize> {
    let mut p = path.clone();
    loop {
        if set.contains(&p) {
            return Some(p.segments().count());
        }
        p = view.split_name(&p)?.0;
    }
}

/// The checks that need every command: 5.7.2 and 5.7.9 for the instances the domains name, the
/// atomic domains of 6.20, and the domains that never got `-elements`. Errors come in the order
/// of the paths, so they are the same at any thread count.
pub(crate) fn domain_problems(
    ds: &[Domain],
    view: &dyn DesignView,
) -> Vec<((u32, u32), Code, String)> {
    let mut out: Vec<((u32, u32), Code, String)> = Vec::new();
    // The explicit roots of the domains that are not composite, each with whether the domain
    // excludes it itself. Precedence ignores `-exclude_elements` (5.7.9), so the first check
    // takes every root; the extent of a domain (6.20 atomic domains) does not hold an excluded
    // root (5.9.3: the exclude of the element wins).
    let mut roots: BTreeMap<HierPath, Vec<(usize, bool)>> = BTreeMap::new();
    for (i, d) in ds.iter().enumerate() {
        if d.composite {
            continue;
        }
        if d.elements.is_none() {
            let msg = format!(
                "the power domain `/{}` has no `-elements` and no `-subdomains`, so its extent is empty (6.20)",
                d.name.as_flat()
            );
            out.push((d.at, UPF0074, msg));
        }
        let ex: HashSet<&HierPath> = d.exclude.iter().flatten().collect();
        for e in d.elements.iter().flatten() {
            roots
                .entry(e.clone())
                .or_default()
                .push((i, ex.contains(e)));
        }
    }
    let shown = |p: &HierPath| {
        if p.is_root() {
            "/".to_owned()
        } else {
            format!("/{}", p.as_flat())
        }
    };
    let mut reported: BTreeSet<(usize, usize, HierPath)> = BTreeSet::new();
    for (path, list) in &roots {
        if list.len() > 1 && list.iter().all(|&(i, _)| !ds[i].atomic) {
            let msg = format!(
                "the instance `{}` is named by the domains `/{}` and `/{}`, which are both not atomic: no unique domain (5.7.2, 5.7.9)",
                shown(path),
                ds[list[0].0].name.as_flat(),
                ds[list[1].0].name.as_flat()
            );
            out.push((ds[list[1].0].at, UPF0046, msg));
        }
    }
    for (i, d) in ds.iter().enumerate().filter(|(_, d)| d.atomic) {
        let ex: HashSet<HierPath> = d.exclude.iter().flatten().cloned().collect();
        let els: HashSet<HierPath> = d.elements.iter().flatten().cloned().collect();
        let own: Vec<&HierPath> = d
            .elements
            .iter()
            .flatten()
            .filter(|e| !ex.contains(*e))
            .collect();
        for root in own {
            for (path, list) in roots.range(root.clone()..) {
                // The paths whose text starts with the root are one run; not all of them are
                // below it in the design.
                if craft_core::hier_name::below(root.as_flat(), path.as_flat()).is_none() {
                    break;
                }
                if !view.at_or_below(path, root) {
                    continue;
                }
                // The deepest root of this domain at or above the path decides (5.9.3): an
                // explicit element below an excluded root stays in. The lookup walks the
                // ancestors of the path, so it costs the depth, not the length of the lists.
                if let Some(e) = deepest(view, &ex, path)
                    && deepest(view, &els, path).is_none_or(|n| e >= n)
                {
                    continue;
                }
                for &(j, _) in list.iter().filter(|&&(j, out)| j != i && !out) {
                    // The same instance in an atomic and a plain domain: the atomic one takes
                    // precedence (5.7.2).
                    if path == root && !ds[j].atomic {
                        continue;
                    }
                    let key = (i.min(j), i.max(j), path.clone());
                    if !reported.insert(key) {
                        continue;
                    }
                    let msg = format!(
                        "the instance `{}` of the domain `/{}` is in the extent of the atomic domain `/{}` (6.20)",
                        shown(path),
                        ds[j].name.as_flat(),
                        d.name.as_flat()
                    );
                    out.push((ds[i.max(j)].at, UPF0047, msg));
                }
            }
        }
    }
    out
}

/// The checks that need every command, reported at the place of the command that is wrong.
pub(crate) fn check_domains(h: &mut Host) {
    let ds = domains(&h.model);
    for (at, code, msg) in domain_problems(&ds, h.view.as_ref()) {
        h.report_at(
            Where {
                file: at.0,
                line: at.1,
                start: 0,
                end: 0,
            },
            code,
            &msg,
        );
    }
}

// ---- logic ports and nets ----------------------------------------------------------------------

const CREATE_LOGIC_PORT: Spec = Spec {
    name: "create_logic_port",
    usage: "create_logic_port port_name [-direction <in | out | inout>]",
    positional: (1, 1),
    opts: &[Opt::value("-direction")],
};

/// `create_logic_port` (6.19): a port of the current scope. A port of that name is not made
/// again (8.3.2 a 1).
pub(super) fn create_logic_port(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_LOGIC_PORT)?;
    let h = host(interp);
    let cmd = CREATE_LOGIC_PORT.name;
    let name = simple_name(h, cmd, args.positional[0].as_str())?;
    let direction = match args.value("-direction").map(Value::as_str) {
        None => None,
        Some("in") => Some(Direction::In),
        Some("out") => Some(Direction::Out),
        Some("inout") => Some(Direction::Inout),
        Some(other) => {
            let msg = format!("`{cmd}`: the direction `{other}` is not `in`, `out` or `inout`");
            return Err(bad_value(h, &msg));
        }
    };
    let want = direction.unwrap_or(Direction::DEFAULT);
    let scope = h.scope.current.clone();
    if let Some(Some(have)) = h.overlay().port(&scope, &name)
        && have != want
    {
        let msg = format!(
            "`{cmd}`: the port `{name}` is there with the direction `{}`, not `{}`",
            have.name(),
            want.name()
        );
        return Err(h.raise(UPF0054, &msg));
    }
    h.made.scope_mut(&scope).ports.insert(name.clone(), want);
    h.record(CommandKind::CreateLogicPort(LogicPort { name, direction }));
    Ok(Value::empty())
}

const CREATE_LOGIC_NET: Spec = Spec {
    name: "create_logic_net",
    usage: "create_logic_net net_name",
    positional: (1, 1),
    opts: &[],
};

/// `create_logic_net` (6.18): makes a net of the current scope, or names one that is there.
pub(super) fn create_logic_net(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_LOGIC_NET)?;
    let h = host(interp);
    let name = simple_name(h, CREATE_LOGIC_NET.name, args.positional[0].as_str())?;
    let scope = h.scope.current.clone();
    h.made.scope_mut(&scope).nets.insert(name.clone());
    h.record(CommandKind::CreateLogicNet { name });
    Ok(Value::empty())
}

const CONNECT_LOGIC_NET: Spec = Spec {
    name: "connect_logic_net",
    usage: "connect_logic_net net_name -ports port_list [-reconnect]",
    positional: (1, 1),
    opts: &[Opt::value("-ports"), Opt::flag("-reconnect")],
};

/// `connect_logic_net` (6.13). A port without a `/` is on the interface of the current scope;
/// `inst/pin` is the pin `pin` of a descendant instance. A pin of a leaf cell is not checked: the
/// design view has no pin lists.
pub(super) fn connect_logic_net(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CONNECT_LOGIC_NET)?;
    let h = host(interp);
    let cmd = CONNECT_LOGIC_NET.name;
    let net_name = simple_name(h, cmd, args.positional[0].as_str())?;
    let Some(list) = args.value("-ports") else {
        let msg = format!("`{cmd}` needs `-ports` (6.13)");
        return Err(h.raise(UPF0035, &msg));
    };
    let current = h.scope.current.clone();
    if !h.overlay().net(&current, &net_name) {
        let msg = format!("`{cmd}`: `{net_name}` is not a logic net of the current scope (6.13 a)");
        return Err(h.raise(UPF0044, &msg));
    }
    let net = match seg(&net_name) {
        Ok(s) => current.join(s),
        Err(_) => current.clone(),
    };
    let mut ports: Vec<PortRef> = Vec::new();
    for w in words(h, cmd, "`-ports`", list)? {
        let p = if craft_core::hier_name::has_sep(&w) {
            let abs = match h.scope.resolve(&w) {
                Ok(p) => p,
                Err(e) => return Err(name_error(h, &w, &e)),
            };
            let Some((inst, pin)) = abs.split_leaf() else {
                return Err(name_error(h, &w, &crate::scope::NameError::EmptyPart));
            };
            PortRef {
                instance: inst,
                pin: pin.to_owned(),
                of_scope: false,
            }
        } else {
            PortRef {
                instance: current.clone(),
                pin: w.clone(),
                of_scope: true,
            }
        };
        let ok = if p.of_scope {
            h.overlay().port(&p.instance, &p.pin).is_some()
        } else if !h.view.at_or_below(&p.instance, &current)
            || p.instance == current
            || !h.overlay().instance_exists(&p.instance)
        {
            false
        } else if h.view.scope(&p.instance).is_some() {
            h.overlay().port(&p.instance, &p.pin).is_some()
        } else {
            true
        };
        if !ok {
            let msg = format!(
                "`{cmd}`: `{w}` is not a port of the current scope or a pin of an instance below it"
            );
            return Err(h.raise(UPF0044, &msg));
        }
        if let Some(prior) = h.domains.connected.get(&p)
            && *prior != net.as_flat()
        {
            let msg = format!(
                "`{cmd}`: `{w}` is connected to the logic net `/{prior}` already, not `{net_name}` (6.13 e)"
            );
            return Err(h.raise(UPF0055, &msg));
        }
        ports.push(p);
    }
    for p in &ports {
        h.domains
            .connected
            .insert(p.clone(), net.as_flat().to_owned());
    }
    h.record(CommandKind::ConnectLogicNet(LogicConnection {
        net,
        ports,
        reconnect: args.has("-reconnect"),
    }));
    Ok(Value::empty())
}

/// Whether an earlier command made the domain `path`.
pub(super) fn is_domain(h: &Host, path: &HierPath) -> bool {
    h.domains.map.contains_key(path)
}
