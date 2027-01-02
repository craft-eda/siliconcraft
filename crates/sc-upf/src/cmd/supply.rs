//! The supply commands: `create_supply_port` (6.25), `create_supply_net` (6.24),
//! `create_supply_set` (6.26), `associate_supply_set` (6.10), `connect_supply_net` (6.14),
//! `connect_supply_set` (6.15), `set_equivalent` (6.44), `set_correlated` (6.40),
//! `set_variation` (6.54) and `add_supply_state` (6.8).
//!
//! A command checks everything, then records. The reader keeps a small index of what the file
//! made (`SupplyIndex`) for the checks the standard asks for: a name that is used twice, an
//! object that has to exist, a refinement (5.10). Handles of domains, switches and strategies
//! are not known yet (the later tasks read them), so a name with such a handle is kept as
//! written and checked when the resolver sees the domains.

use std::collections::BTreeMap;

use craft_core::hier_name::{HierPath, seg};
use craft_tclcore::{Exception, MoltResult, Value};

use crate::cmd::{Args, Opt, Spec, parse};
use crate::codes::{
    UPF0027, UPF0028, UPF0029, UPF0030, UPF0031, UPF0032, UPF0033, UPF0034, UPF0035, UPF0036,
    UPF0038, UPF0039, UPF0040, UPF0042, UPF0043,
};
use crate::interp::{Host, I, host};
use crate::load::name_error;
use crate::model::{
    Association, CommandKind, Connection, Correlation, Direction, Equivalence, Function, Members,
    NetState, Real, Ref, Resolve, SetConnection, StateValue, SupplyNet, SupplyPort, SupplySet,
    SupplyState, SupplyStates, Variation,
};
use crate::scope::{NameError, Scope};
use crate::view::{DesignView, ObjectKind};

/// The kind of a supply object the file created.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Port,
    Net,
    Set,
}

impl Obj {
    /// Whether the object is a supply port, also when a net of the name hides it.
    fn is_port(&self) -> bool {
        self.kind == Kind::Port || self.twin
    }
}

/// What the file created under a path.
pub(crate) struct Obj {
    kind: Kind,
    /// A port and a net of this name both exist (10.3.2.2.3, p. 245: "UPF also allows creation of
    /// supply port and supply nets with the same name in a given scope"). The object is then the net;
    /// a search by name for a port or a net finds it.
    twin: bool,
    domain: Option<Ref>,
    resolve: Option<Resolve>,
    /// The domains that `-reuse` made the net available in.
    reused: Vec<Ref>,
}

/// What the supply commands of the file made so far; the checks of the commands read it.
#[derive(Default)]
pub(crate) struct SupplyIndex {
    /// The ports, nets and sets by their path from the top of the design (one name space, 6.26).
    objects: BTreeMap<HierPath, Obj>,
    /// The functions of each supply set (or handle) with the net each is bound to.
    functions: BTreeMap<Ref, BTreeMap<Function, Ref>>,
    /// The named states of each supply object.
    states: BTreeMap<Ref, BTreeMap<String, StateValue>>,
    /// The variation range of each supply object.
    variations: BTreeMap<Ref, (Real, Real)>,
    /// The domains whose primary supply set `set_domain_supply_net` made (6.43).
    pub(super) primary_set: std::collections::BTreeSet<HierPath>,
}

/// Whether the supply set (or handle) `r` has a power or a ground function.
pub(super) fn has_power_or_ground(h: &Host, r: &Ref) -> bool {
    h.supply
        .functions
        .get(r)
        .is_some_and(|m| m.contains_key(&Function::Power) || m.contains_key(&Function::Ground))
}

// ---- names and values ----------------------------------------------------------------------

pub(super) fn bad_value(h: &mut Host, msg: &str) -> Exception {
    h.raise(UPF0033, msg)
}

/// The words of a Tcl list value, or [`UPF0033`].
pub(super) fn words(
    h: &mut Host,
    cmd: &str,
    what: &str,
    v: &Value,
) -> Result<Vec<String>, Exception> {
    match v.as_list() {
        Ok(l) => Ok(l.iter().map(|w| w.as_str().to_owned()).collect()),
        Err(e) => {
            let msg = format!(
                "`{cmd}`: {what} `{}` is not a list: {}",
                v.as_str(),
                e.value().as_str()
            );
            Err(bad_value(h, &msg))
        }
    }
}

/// `text` without the backslashes of escapes.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut esc = false;
    for c in text.chars() {
        if !esc && c == '\\' {
            esc = true;
        } else {
            esc = false;
            out.push(c);
        }
    }
    out
}

/// The byte positions of the unescaped `ch` in `text`.
fn unescaped(text: &str, ch: char) -> Vec<usize> {
    let mut out = Vec::new();
    let mut esc = false;
    for (i, c) in text.char_indices() {
        if esc {
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == ch {
            out.push(i);
        }
    }
    out
}

/// A simple name: no hierarchy and no handle.
pub(super) fn simple_name(h: &mut Host, cmd: &str, text: &str) -> Result<String, Exception> {
    if text.is_empty() || !unescaped(text, '/').is_empty() || !unescaped(text, '.').is_empty() {
        let msg = format!("`{cmd}`: `{text}` is not a simple name (no `/`, no `.`)");
        return Err(h.raise(UPF0027, &msg));
    }
    Ok(unescape(text))
}

/// The name of an object, with an optional handle: the path from the top of the design
/// (relative to the scope, or to the design top instance after a leading `/`) and the dotted
/// parts after its last part.
pub(super) fn parse_ref(h: &mut Host, text: &str) -> Result<Ref, Exception> {
    match ref_in(&h.scope, text) {
        Ok(r) => Ok(r),
        Err(e) => Err(name_error(h, text, &e)),
    }
}

/// [`parse_ref`] without a host: the name against `scope`.
pub(crate) fn ref_in(scope: &Scope, text: &str) -> Result<Ref, NameError> {
    let tail_start = unescaped(text, '/').last().map_or(0, |i| i + 1);
    let dot = unescaped(&text[tail_start..], '.')
        .first()
        .map(|i| i + tail_start);
    let (base, handle_text) = match dot {
        Some(d) => (&text[..d], Some(&text[d + 1..])),
        None => (text, None),
    };
    let path = match scope.resolve(base) {
        Ok(p) if !p.is_root() => p,
        Ok(_) => return Err(NameError::EmptyPart),
        Err(e) => return Err(e),
    };
    let mut handle = Vec::new();
    if let Some(ht) = handle_text {
        let mut from = 0;
        let mut cuts = unescaped(ht, '.');
        cuts.push(ht.len());
        for c in cuts {
            let part = &ht[from..c];
            if part.is_empty() {
                return Err(NameError::EmptyPart);
            }
            handle.push(unescape(part));
            from = c + 1;
        }
    }
    Ok(Ref { path, handle })
}

/// A name without a handle (a domain, an instance).
fn plain_ref(h: &mut Host, cmd: &str, what: &str, text: &str) -> Result<Ref, Exception> {
    let r = parse_ref(h, text)?;
    if !r.handle.is_empty() {
        let msg =
            format!("`{cmd}`: {what} `{text}` is a name with a handle; a plain name is needed");
        return Err(bad_value(h, &msg));
    }
    Ok(r)
}

/// The path of an element or a port named `text`.
fn path_of(h: &mut Host, text: &str) -> Result<HierPath, Exception> {
    match parse_ref(h, text) {
        Ok(r) if r.handle.is_empty() => Ok(r.path),
        Ok(_) => Err(name_error(h, text, &NameError::EmptyPart)),
        Err(e) => Err(e),
    }
}

fn paths(h: &mut Host, cmd: &str, what: &str, v: &Value) -> Result<Vec<HierPath>, Exception> {
    let list = words(h, cmd, what, v)?;
    list.iter().map(|w| path_of(h, w)).collect()
}

pub(super) fn refs(h: &mut Host, cmd: &str, what: &str, v: &Value) -> Result<Vec<Ref>, Exception> {
    let list = words(h, cmd, what, v)?;
    list.iter().map(|w| parse_ref(h, w)).collect()
}

/// The object of the design at `path`: a port, a net or an instance of its scope.
pub(super) fn design_has(view: &dyn DesignView, path: &HierPath, kinds: &[ObjectKind]) -> bool {
    let Some((parent, leaf)) = path.split_leaf() else {
        return false;
    };
    // A scope is an instance, also when its name has several segments.
    if kinds.contains(&ObjectKind::Instance) && view.scope(path).is_some() {
        return true;
    }
    let Some(s) = view.scope(&parent) else {
        return false;
    };
    kinds.iter().any(|k| {
        view.objects(s, *k)
            .binary_search_by(|n| n.as_ref().cmp(leaf))
            .is_ok()
    })
}

/// Whether a supply object named by `r` is there: made by the file, or a port or net of the
/// design. A handle of a set the file made needs a function of the standard; a handle of
/// anything else (a domain, a switch, a strategy) is checked when those are read.
fn exists(h: &Host, r: &Ref) -> bool {
    if r.handle.is_empty() {
        // A supply set is no net: it is named through a function (`SS.power`).
        return h
            .supply
            .objects
            .get(&r.path)
            .is_some_and(|o| o.kind != Kind::Set)
            || design_has(
                h.view.as_ref(),
                &r.path,
                &[ObjectKind::Port, ObjectKind::Net],
            );
    }
    match h.supply.objects.get(&r.path) {
        Some(o) if o.kind == Kind::Set => {
            r.handle.len() == 1 && Function::parse(&r.handle[0]).is_some()
        }
        Some(_) => false,
        None => true,
    }
}

pub(super) fn require(h: &mut Host, cmd: &str, r: &Ref) -> Result<(), Exception> {
    if exists(h, r) {
        return Ok(());
    }
    let msg = format!(
        "`{cmd}`: `{}` is not a supply object made earlier or a port of the design",
        r.display()
    );
    Err(h.raise(UPF0032, &msg))
}

/// Whether the supply object the file made at `path` is a supply set: `None` if there is none.
pub(super) fn made_set(h: &Host, path: &HierPath) -> Option<bool> {
    h.supply.objects.get(path).map(|o| o.kind == Kind::Set)
}

/// A supply set the file made, or a handle (checked later).
pub(super) fn require_set(h: &mut Host, cmd: &str, r: &Ref) -> Result<(), Exception> {
    if r.handle.is_empty() {
        return match h.supply.objects.get(&r.path) {
            Some(o) if o.kind == Kind::Set => Ok(()),
            _ => {
                let msg = format!(
                    "`{cmd}`: `{}` is not a supply set made earlier",
                    r.display()
                );
                Err(h.raise(UPF0032, &msg))
            }
        };
    }
    require(h, cmd, r)
}

/// The name of a port or net to create, in the current scope.
fn new_path(
    h: &mut Host,
    cmd: &str,
    name: &str,
    domain: Option<&Value>,
) -> Result<(String, HierPath, Option<Ref>), Exception> {
    let name = simple_name(h, cmd, name)?;
    let domain = match domain {
        Some(d) => {
            let r = plain_ref(h, cmd, "the domain", d.as_str())?;
            super::domain::require_domain(h, cmd, &r.path)?;
            Some(r)
        }
        None => None,
    };
    let Ok(leaf) = seg(&name) else {
        let msg = format!("`{cmd}`: `{name}` is not a simple name");
        return Err(h.raise(UPF0027, &msg));
    };
    // With `-domain` the object is made in the scope of the domain (6.24, 6.25).
    let scope = domain
        .as_ref()
        .and_then(|d| d.path.split_leaf().map(|(p, _)| p))
        .unwrap_or_else(|| h.scope.current.clone());
    let path = scope.join(leaf);
    Ok((name, path, domain))
}

fn real(h: &mut Host, cmd: &str, text: &str) -> Result<Real, Exception> {
    if let Some(r) = text.parse::<f64>().ok().and_then(Real::new) {
        Ok(r)
    } else {
        let msg = format!("`{cmd}`: `{text}` is not a voltage (a finite number)");
        Err(bad_value(h, &msg))
    }
}

// ---- create_supply_port, create_supply_net ----------------------------------------------------

const CREATE_SUPPLY_PORT: Spec = Spec {
    name: "create_supply_port",
    usage: "create_supply_port port_name [-domain domain_name] [-direction <in | out | inout>]",
    positional: (1, 1),
    opts: &[Opt::value("-domain"), Opt::value("-direction")],
};

/// `create_supply_port port_name [-domain d] [-direction in|out|inout]` (6.25).
pub(super) fn create_supply_port(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_SUPPLY_PORT)?;
    let h = host(interp);
    let cmd = CREATE_SUPPLY_PORT.name;
    let (name, path, domain) =
        new_path(h, cmd, args.positional[0].as_str(), args.value("-domain"))?;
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
    // A port of the name of a net that has no port is allowed: the object stays the net.
    let twin = match h.supply.objects.get(&path) {
        None => false,
        Some(o) if o.kind == Kind::Net && !o.twin => true,
        Some(_) => {
            let msg = format!(
                "`{cmd}`: `/{}` is already a supply port, net or set",
                path.as_flat()
            );
            return Err(h.raise(UPF0028, &msg));
        }
    };
    h.made
        .scope_mut(&path.split_leaf().map_or_else(HierPath::root, |(p, _)| p))
        .supply_ports
        .insert(name.clone(), direction.unwrap_or(Direction::DEFAULT));
    if twin {
        if let Some(o) = h.supply.objects.get_mut(&path) {
            o.twin = true;
        }
    } else {
        h.supply.objects.insert(
            path,
            Obj {
                kind: Kind::Port,
                twin: false,
                domain: domain.clone(),
                resolve: None,
                reused: Vec::new(),
            },
        );
    }
    h.record(CommandKind::CreateSupplyPort(SupplyPort {
        name,
        domain,
        direction,
    }));
    Ok(Value::empty())
}

const CREATE_SUPPLY_NET: Spec = Spec {
    name: "create_supply_net",
    usage: "create_supply_net net_name [-domain domain_name] [-reuse] [-resolve <unresolved | one_hot | parallel | parallel_one_hot | function>]",
    positional: (1, 1),
    opts: &[
        Opt::value("-domain"),
        Opt::flag("-reuse"),
        Opt::value("-resolve"),
    ],
};

/// `create_supply_net net_name [-domain d] [-reuse] [-resolve r]` (6.24).
pub(super) fn create_supply_net(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_SUPPLY_NET)?;
    let h = host(interp);
    let cmd = CREATE_SUPPLY_NET.name;
    let (name, path, domain) =
        new_path(h, cmd, args.positional[0].as_str(), args.value("-domain"))?;
    let reuse = args.has("-reuse");
    let resolve = match args.value("-resolve").map(Value::as_str) {
        None => None,
        Some("unresolved") => Some(Resolve::Unresolved),
        Some("one_hot") => Some(Resolve::OneHot),
        Some("parallel") => Some(Resolve::Parallel),
        Some("parallel_one_hot") => Some(Resolve::ParallelOneHot),
        Some(f) if !f.is_empty() && !f.contains(char::is_whitespace) => {
            Some(Resolve::Function(f.to_owned()))
        }
        Some(other) => {
            let msg = format!("`{cmd}`: `-resolve {other}` is not a resolution of 6.24");
            return Err(bad_value(h, &msg));
        }
    };
    let existing = h.supply.objects.get(&path);
    if reuse {
        if domain.is_none() {
            let msg = format!("`{cmd}`: `-reuse` needs `-domain` (6.24 a)");
            return Err(h.raise(UPF0035, &msg));
        }
        let Some(prior) = existing.filter(|o| o.kind == Kind::Net && o.domain.is_some()) else {
            let msg = format!(
                "`{cmd}`: `-reuse` needs a supply net `{name}` that an earlier `create_supply_net -domain` made in this scope (6.24 a)"
            );
            return Err(h.raise(UPF0043, &msg));
        };
        if prior.domain == domain || domain.as_ref().is_some_and(|d| prior.reused.contains(d)) {
            let msg = format!("`{cmd}`: `{name}` is a net of this domain already (6.24)");
            return Err(h.raise(UPF0043, &msg));
        }
        if let Some(b) = &resolve {
            let a = prior.resolve.clone().unwrap_or(Resolve::Unresolved);
            if a != *b {
                let msg = format!(
                    "`{cmd}`: `-resolve {}` conflicts with `-resolve {}` of the command that made `{name}` (6.24 b)",
                    b.name(),
                    a.name()
                );
                return Err(h.raise(UPF0031, &msg));
            }
        }
        if let (Some(o), Some(d)) = (h.supply.objects.get_mut(&path), &domain) {
            o.reused.push(d.clone());
        }
    } else {
        // A net of the name of a port that has no net is allowed: the object becomes the net.
        let over_port = match existing {
            None => false,
            Some(o) if o.kind == Kind::Port && !o.twin => true,
            Some(_) => {
                let msg = format!(
                    "`{cmd}`: `/{}` is already a supply port, net or set",
                    path.as_flat()
                );
                return Err(h.raise(UPF0028, &msg));
            }
        };
        h.supply.objects.insert(
            path,
            Obj {
                kind: Kind::Net,
                twin: over_port,
                domain: domain.clone(),
                resolve: resolve.clone(),
                reused: Vec::new(),
            },
        );
    }
    h.record(CommandKind::CreateSupplyNet(SupplyNet {
        name,
        domain,
        reuse,
        resolve,
    }));
    Ok(Value::empty())
}

// ---- create_supply_set -----------------------------------------------------------------------

const CREATE_SUPPLY_SET: Spec = Spec {
    name: "create_supply_set",
    usage: "create_supply_set set_name [-function {func_name net_name}]* [-update]",
    positional: (1, 1),
    opts: &[Opt::repeated("-function"), Opt::flag("-update")],
};

/// The functions of the `-function` options.
fn functions(h: &mut Host, cmd: &str, args: &Args) -> Result<Vec<(Function, Ref)>, Exception> {
    let mut out: Vec<(Function, Ref)> = Vec::new();
    for v in args.values("-function") {
        let w = words(h, cmd, "`-function`", v)?;
        let [f, n] = w.as_slice() else {
            let msg = format!(
                "`{cmd}`: `-function {}` is not `{{func_name net_name}}`",
                v.as_str()
            );
            return Err(bad_value(h, &msg));
        };
        let Some(func) = Function::parse(f) else {
            let msg = format!(
                "`{cmd}`: `{f}` is not a supply function (power, ground, nwell, pwell, deepnwell, deeppwell)"
            );
            return Err(bad_value(h, &msg));
        };
        let net = parse_ref(h, n)?;
        require(h, cmd, &net)?;
        if net.handle.is_empty()
            && h.supply
                .objects
                .get(&net.path)
                .is_some_and(|o| o.domain.is_some())
        {
            let msg = format!(
                "`{cmd}`: `{}` was made with `-domain` and cannot be a function of a supply set (6.24)",
                net.display()
            );
            return Err(h.raise(UPF0042, &msg));
        }
        if let Some((_, prior)) = out.iter().find(|(g, _)| *g == func)
            && *prior != net
        {
            let msg = format!(
                "`{cmd}`: the function `{f}` is bound to `{}` and to `{}`",
                prior.display(),
                net.display()
            );
            return Err(h.raise(UPF0031, &msg));
        }
        out.push((func, net));
    }
    Ok(out)
}

/// Checks and makes a supply set (or refines one): the shared part of `create_supply_set` and
/// the rewrite of `set_domain_supply_net`. `name` has a handle for a supply set handle.
#[allow(
    clippy::match_same_arms,
    reason = "one arm per case of the table, kept apart to read"
)]
pub(super) fn make_set(
    h: &mut Host,
    cmd: &str,
    name: Ref,
    update: bool,
    functions: Vec<(Function, Ref)>,
) -> Result<(), Exception> {
    let shown = name.display();
    if name.handle.is_empty() {
        let prior = h.supply.objects.get(&name.path).map(|o| o.kind);
        match (prior, update) {
            (None, false) => {}
            (None, true) => {
                let msg = format!(
                    "`{cmd}`: `-update` for `{shown}`, which no earlier command made (5.10)"
                );
                return Err(h.raise(UPF0029, &msg));
            }
            (Some(Kind::Set), false) => {
                let msg = format!(
                    "`{cmd}`: `{shown}` is made already; a later command for it needs `-update` (5.10)"
                );
                return Err(h.raise(UPF0030, &msg));
            }
            (Some(Kind::Set), true) => {}
            (Some(_), _) => {
                let msg = format!("`{cmd}`: `{shown}` is already a supply port or net");
                return Err(h.raise(UPF0028, &msg));
            }
        }
    } else if !update {
        // A handle is defined by its domain, switch or strategy, so it is made already (6.26).
        let msg = format!(
            "`{cmd}`: `{shown}` is a supply set handle, which is defined already; a command for it needs `-update` (6.26)"
        );
        return Err(h.raise(UPF0030, &msg));
    }
    if let Some(bound) = h.supply.functions.get(&name) {
        for (f, net) in &functions {
            if let Some(prior) = bound.get(f).filter(|p| *p != net) {
                let msg = format!(
                    "`{cmd}`: `{shown}` has the function `{}` on `{}`; `{}` conflicts with it (5.10)",
                    f.name(),
                    prior.display(),
                    net.display()
                );
                return Err(h.raise(UPF0031, &msg));
            }
        }
    }
    let bound = h.supply.functions.entry(name.clone()).or_default();
    for (f, net) in &functions {
        bound.insert(*f, net.clone());
    }
    if name.handle.is_empty() && !update {
        h.supply.objects.insert(
            name.path.clone(),
            Obj {
                kind: Kind::Set,
                twin: false,
                domain: None,
                resolve: None,
                reused: Vec::new(),
            },
        );
    }
    h.record(CommandKind::CreateSupplySet(SupplySet {
        name,
        update,
        functions,
    }));
    Ok(())
}

/// `create_supply_set set_name [-function {f net}]* [-update]` (6.26).
pub(super) fn create_supply_set(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_SUPPLY_SET)?;
    let h = host(interp);
    let cmd = CREATE_SUPPLY_SET.name;
    let text = args.positional[0].as_str();
    let name = parse_ref(h, text)?;
    if name.handle.is_empty() {
        simple_name(h, cmd, text)?;
    }
    let functions = functions(h, cmd, &args)?;
    make_set(h, cmd, name, args.has("-update"), functions)?;
    Ok(Value::empty())
}

// ---- associate_supply_set --------------------------------------------------------------------

const ASSOCIATE_SUPPLY_SET: Spec = Spec {
    name: "associate_supply_set",
    usage: "associate_supply_set supply_set_name_list [-handle supply_set_handle]",
    positional: (1, 1),
    opts: &[Opt::value("-handle")],
};

/// The handles of a strategy or a power switch take one set (6.10).
const SINGLE_HANDLES: &[&str] = &[
    "isolation_supply",
    "input_supply",
    "output_supply",
    "internal_supply",
    "retention_supply",
    "repeater_supply",
    "switch_supply",
];

/// `associate_supply_set supply_set_name_list [-handle supply_set_handle]` (6.10).
pub(super) fn associate_supply_set(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &ASSOCIATE_SUPPLY_SET)?;
    let h = host(interp);
    let cmd = ASSOCIATE_SUPPLY_SET.name;
    let sets = refs(h, cmd, "the list of supply sets", &args.positional[0])?;
    for s in &sets {
        require_set(h, cmd, s)?;
    }
    let handle = match args.value("-handle") {
        Some(v) => {
            let r = parse_ref(h, v.as_str())?;
            if r.handle.is_empty() {
                let msg = format!(
                    "`{cmd}`: `-handle {}` is not a supply set handle (it has no `.`)",
                    v.as_str()
                );
                return Err(bad_value(h, &msg));
            }
            Some(r)
        }
        None => None,
    };
    if handle.is_none() && sets.len() < 2 {
        let msg = format!("`{cmd}` associates two or more supply sets, or one with `-handle`");
        return Err(h.raise(UPF0035, &msg));
    }
    if let Some(hd) = &handle {
        super::domain::check_handle(h, cmd, hd)?;
        let last = hd.handle.last().map_or("", String::as_str);
        let last = last.split('[').next().unwrap_or(last);
        // `domain.strategy.name` and `switch.switch_supply`; `domain.name` is a set of the domain.
        let single = if last == "switch_supply" {
            hd.handle.len() == 1
        } else {
            hd.handle.len() >= 2 && SINGLE_HANDLES.contains(&last)
        };
        if sets.len() > 1 && single {
            let msg = format!(
                "`{cmd}`: the handle `{}` is of a strategy or a power switch and takes one supply set, not {}",
                hd.display(),
                sets.len()
            );
            return Err(h.raise(UPF0039, &msg));
        }
    }
    if let Some(hd) = &handle {
        super::domain::mark_primary(h, cmd, hd, &sets)?;
    }
    h.record(CommandKind::AssociateSupplySet(Association {
        sets,
        handle,
    }));
    Ok(Value::empty())
}

// ---- connect_supply_net, connect_supply_set --------------------------------------------------

const CONNECT_SUPPLY_NET: Spec = Spec {
    name: "connect_supply_net",
    usage: "connect_supply_net net_name [-elements list] [-ports list] [-pg_type list]* [-vct name] [-cells list] [-domain domain_name]",
    positional: (1, 1),
    opts: &[
        Opt::value("-elements"),
        Opt::value("-ports"),
        Opt::repeated("-pg_type"),
        Opt::value("-vct"),
        Opt::value("-cells"),
        Opt::value("-domain"),
    ],
};

/// Whether `path` is a port the connection can reach: a supply port the file made, a port of
/// the design, or a pin of a leaf cell instance (its cell is not known to the reader yet).
fn port_known(h: &Host, path: &HierPath) -> bool {
    if h.supply.objects.get(path).is_some_and(Obj::is_port)
        || design_has(h.view.as_ref(), path, &[ObjectKind::Port])
    {
        return true;
    }
    let Some((parent, _)) = path.split_leaf() else {
        return false;
    };
    !parent.is_root()
        && h.view.scope(&parent).is_none()
        && design_has(h.view.as_ref(), &parent, &[ObjectKind::Instance])
}

/// `connect_supply_net net_name ...` (6.14).
pub(super) fn connect_supply_net(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CONNECT_SUPPLY_NET)?;
    let h = host(interp);
    let cmd = CONNECT_SUPPLY_NET.name;
    let net = parse_ref(h, args.positional[0].as_str())?;
    require(h, cmd, &net)?;
    let ports = match args.value("-ports") {
        Some(v) => {
            let list = paths(h, cmd, "`-ports`", v)?;
            for p in &list {
                if !port_known(h, p) {
                    let msg = format!(
                        "`{cmd}`: the port `/{}` is not a supply port made earlier, a port of the design or a pin of an instance",
                        p.as_flat()
                    );
                    return Err(h.raise(UPF0032, &msg));
                }
            }
            Some(list)
        }
        None => None,
    };
    let mut pg_types = Vec::new();
    for v in args.values("-pg_type") {
        let list = words(h, cmd, "`-pg_type`", v)?;
        if list.is_empty() {
            return Err(bad_value(h, &format!("`{cmd}`: `-pg_type` has no pg_type")));
        }
        pg_types.extend(list);
    }
    let elements = match args.value("-elements") {
        Some(v) => {
            let list = paths(h, cmd, "`-elements`", v)?;
            for p in &list {
                if h.view.scope(p).is_none()
                    && !design_has(h.view.as_ref(), p, &[ObjectKind::Instance])
                {
                    let msg = format!(
                        "`{cmd}`: the instance `/{}` is not in the design",
                        p.as_flat()
                    );
                    return Err(h.raise(UPF0032, &msg));
                }
            }
            Some(list)
        }
        None => None,
    };
    let cells = match args.value("-cells") {
        Some(v) => Some(words(h, cmd, "`-cells`", v)?),
        None => None,
    };
    let domain = match args.value("-domain") {
        Some(d) => {
            let r = plain_ref(h, cmd, "the domain", d.as_str())?;
            super::domain::require_domain(h, cmd, &r.path)?;
            Some(r)
        }
        None => None,
    };
    let vct = args.value("-vct").map(|v| v.as_str().to_owned());
    if ports.is_some() {
        for o in ["-cells", "-domain", "-elements", "-pg_type"] {
            if args.has(o) {
                let msg = format!("`{cmd}`: `-ports` excludes `{o}` (6.14)");
                return Err(h.raise(UPF0034, &msg));
            }
        }
    } else if pg_types.is_empty() {
        let msg = format!("`{cmd}` needs `-ports` or `-pg_type` (6.14)");
        return Err(h.raise(UPF0035, &msg));
    } else if cells.is_none() && domain.is_none() && elements.is_none() {
        let msg = format!(
            "`{cmd}`: `-pg_type` needs one or more of `-cells`, `-domain` and `-elements` (6.14)"
        );
        return Err(h.raise(UPF0035, &msg));
    }
    h.record(CommandKind::ConnectSupplyNet(Connection {
        net,
        ports: ports.unwrap_or_default(),
        pg_types,
        elements,
        cells,
        domain,
        vct,
    }));
    Ok(Value::empty())
}

const CONNECT_SUPPLY_SET: Spec = Spec {
    name: "connect_supply_set",
    usage: "connect_supply_set supply_set_ref {-connect {supply_function pg_type_list}}* [-elements list] [-exclude_elements list] [-transitive [TRUE | FALSE]]",
    positional: (1, 1),
    opts: &[
        Opt::repeated("-connect"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::optional_bool("-transitive"),
    ],
};

/// `connect_supply_set supply_set_ref ...` (6.15).
pub(super) fn connect_supply_set(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CONNECT_SUPPLY_SET)?;
    let h = host(interp);
    let cmd = CONNECT_SUPPLY_SET.name;
    let set = parse_ref(h, args.positional[0].as_str())?;
    require_set(h, cmd, &set)?;
    let mut connect = Vec::new();
    for v in args.values("-connect") {
        let w = words(h, cmd, "`-connect`", v)?;
        let [f, pg] = w.as_slice() else {
            let msg = format!(
                "`{cmd}`: `-connect {}` is not `{{supply_function pg_type_list}}`",
                v.as_str()
            );
            return Err(bad_value(h, &msg));
        };
        let Some(func) = Function::parse(f) else {
            let msg = format!("`{cmd}`: `{f}` is not a supply function");
            return Err(bad_value(h, &msg));
        };
        let list = words(h, cmd, "the pg_type list", &Value::from(pg.as_str()))?;
        if list.is_empty() {
            let msg = format!("`{cmd}`: `-connect {f}` has no pg_type");
            return Err(bad_value(h, &msg));
        }
        connect.push((func, list));
    }
    let elements = match args.value("-elements") {
        Some(v) => Some(paths(h, cmd, "`-elements`", v)?),
        None => None,
    };
    let exclude_elements = match args.value("-exclude_elements") {
        Some(v) => Some(paths(h, cmd, "`-exclude_elements`", v)?),
        None => None,
    };
    h.record(CommandKind::ConnectSupplySet(SetConnection {
        set,
        connect,
        elements,
        exclude_elements,
        transitive: args.optional_bool("-transitive"),
    }));
    Ok(Value::empty())
}

// ---- set_equivalent, set_correlated, set_variation --------------------------------------------

const SET_EQUIVALENT: Spec = Spec {
    name: "set_equivalent",
    usage: "set_equivalent [-function_only] [-interchangeable [TRUE | FALSE]] [-nets supply_net_name_list] [-sets supply_set_name_list]",
    positional: (0, 0),
    opts: &[
        Opt::flag("-function_only"),
        Opt::optional_bool("-interchangeable"),
        Opt::value("-nets"),
        Opt::value("-sets"),
    ],
};

/// Which of `-nets` and `-sets` a command has, and its value.
fn members<'a>(h: &mut Host, cmd: &str, args: &'a Args) -> Result<(Members, &'a Value), Exception> {
    match (args.value("-nets"), args.value("-sets")) {
        (Some(n), None) => Ok((Members::Nets, n)),
        (None, Some(s)) => Ok((Members::Sets, s)),
        (Some(_), Some(_)) => {
            let msg = format!("`{cmd}`: `-nets` and `-sets` exclude each other");
            Err(h.raise(UPF0034, &msg))
        }
        (None, None) => {
            let msg = format!("`{cmd}` needs `-nets` or `-sets`");
            Err(h.raise(UPF0035, &msg))
        }
    }
}

/// `set_equivalent ...` (6.44).
pub(super) fn set_equivalent(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_EQUIVALENT)?;
    let h = host(interp);
    let cmd = SET_EQUIVALENT.name;
    let (kind, value) = members(h, cmd, &args)?;
    let names = refs(h, cmd, "the list of names", value)?;
    if names.len() < 2 {
        let msg = format!(
            "`{cmd}` declares two or more supplies equivalent, not {}",
            names.len()
        );
        return Err(bad_value(h, &msg));
    }
    let function_only = args.has("-function_only");
    let interchangeable = args.optional_bool("-interchangeable");
    if interchangeable.is_some() && !function_only {
        h.note(
            UPF0040,
            "`set_equivalent -interchangeable` has no effect without `-function_only`: electrically equivalent supplies are always interchangeable (6.44)",
        );
    }
    h.record(CommandKind::SetEquivalent(Equivalence {
        members: kind,
        names,
        function_only,
        interchangeable,
    }));
    Ok(Value::empty())
}

const SET_CORRELATED: Spec = Spec {
    name: "set_correlated",
    usage: "set_correlated [-nets {{supply_net_name_list}*}] [-sets {{supply_set_name_list}*}]",
    positional: (0, 0),
    opts: &[Opt::value("-nets"), Opt::value("-sets")],
};

/// `set_correlated ...` (6.40).
pub(super) fn set_correlated(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_CORRELATED)?;
    let h = host(interp);
    let cmd = SET_CORRELATED.name;
    let (kind, value) = members(h, cmd, &args)?;
    let lists = match value.as_list() {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("`{cmd}`: the value is not a list: {}", e.value().as_str());
            return Err(bad_value(h, &msg));
        }
    };
    let mut groups = Vec::new();
    for sub in lists.iter() {
        let g = refs(h, cmd, "a sublist", sub)?;
        if g.len() < 2 {
            let msg = format!(
                "`{cmd}`: the sublist `{}` has fewer than two names; the value is a list of sublists",
                sub.as_str()
            );
            return Err(bad_value(h, &msg));
        }
        groups.push(g);
    }
    if groups.is_empty() {
        let msg = format!("`{cmd}`: the list has no sublist");
        return Err(bad_value(h, &msg));
    }
    h.record(CommandKind::SetCorrelated(Correlation {
        members: kind,
        groups,
    }));
    Ok(Value::empty())
}

const SET_VARIATION: Spec = Spec {
    name: "set_variation",
    usage: "set_variation -supply supply_name_list -range {low_factor high_factor}",
    positional: (0, 0),
    opts: &[Opt::value("-supply"), Opt::value("-range")],
};

/// `set_variation -supply list -range {low high}` (6.54).
pub(super) fn set_variation(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_VARIATION)?;
    let h = host(interp);
    let cmd = SET_VARIATION.name;
    let (Some(supply), Some(range)) = (args.value("-supply"), args.value("-range")) else {
        let msg = format!("`{cmd}` needs `-supply` and `-range`");
        return Err(h.raise(UPF0035, &msg));
    };
    let supplies = refs(h, cmd, "the list of supplies", supply)?;
    if supplies.is_empty() {
        return Err(bad_value(h, &format!("`{cmd}`: `-supply` has no name")));
    }
    let w = words(h, cmd, "`-range`", range)?;
    let [lo, hi] = w.as_slice() else {
        let msg = format!(
            "`{cmd}`: `-range {}` is not `{{low_factor high_factor}}`",
            range.as_str()
        );
        return Err(bad_value(h, &msg));
    };
    let (low, high) = (real(h, cmd, lo)?, real(h, cmd, hi)?);
    if low > high {
        let msg = format!("`{cmd}`: the low factor `{lo}` is above the high factor `{hi}`");
        return Err(bad_value(h, &msg));
    }
    for s in &supplies {
        if let Some((l, u)) = h.supply.variations.get(s).filter(|v| **v != (low, high)) {
            let msg = format!(
                "`{cmd}`: `{}` has the variation {{{} {}}} already; {{{lo} {hi}}} differs (6.54)",
                s.display(),
                l.get(),
                u.get()
            );
            return Err(h.raise(crate::codes::UPF0037, &msg));
        }
    }
    for s in &supplies {
        h.supply.variations.insert(s.clone(), (low, high));
    }
    h.record(CommandKind::SetVariation(Variation {
        supplies,
        low,
        high,
    }));
    Ok(Value::empty())
}

// ---- add_supply_state --------------------------------------------------------------------------

const ADD_SUPPLY_STATE: Spec = Spec {
    name: "add_supply_state",
    usage: "add_supply_state object_name {-state {name <{[net_state] nom_voltage} | off>}}*",
    positional: (1, 1),
    opts: &[Opt::repeated("-state")],
};

/// The value words of a state: `off`, `nom`, `net_state nom`, and for the legacy command
/// `min max` and `min nom max` (D.2.3.2).
fn state_value(
    h: &mut Host,
    cmd: &str,
    w: &[String],
    legacy: bool,
) -> Result<StateValue, Exception> {
    let on = |net_state, nom, min, max| StateValue::On {
        net_state,
        nom,
        min,
        max,
    };
    match w {
        [o] if o == "off" => Ok(StateValue::Off),
        [v] => Ok(on(None, Some(real(h, cmd, v)?), None, None)),
        [s, v] if !legacy && NetState::parse(s).is_some() => {
            Ok(on(NetState::parse(s), Some(real(h, cmd, v)?), None, None))
        }
        [lo, hi] if legacy => Ok(on(
            None,
            None,
            Some(real(h, cmd, lo)?),
            Some(real(h, cmd, hi)?),
        )),
        [lo, nom, hi] if legacy => Ok(on(
            None,
            Some(real(h, cmd, nom)?),
            Some(real(h, cmd, lo)?),
            Some(real(h, cmd, hi)?),
        )),
        _ => {
            let msg = format!(
                "`{cmd}`: the state value `{}` is not `off`, a voltage or a net state and a voltage{}",
                w.join(" "),
                if legacy {
                    ", `min max` or `min nom max`"
                } else {
                    ""
                }
            );
            Err(bad_value(h, &msg))
        }
    }
}

/// Checks the `-state` options for the object `object` and gives the states. `legacy` takes
/// the forms of `add_port_state`.
pub(super) fn states(
    h: &mut Host,
    cmd: &str,
    object: &Ref,
    values: &[&Value],
    legacy: bool,
) -> Result<SupplyStates, Exception> {
    let mut out: Vec<SupplyState> = Vec::new();
    for v in values {
        let w = words(h, cmd, "`-state`", v)?;
        let [name, value] = w.as_slice() else {
            let msg = format!("`{cmd}`: `-state {}` is not `{{name value}}`", v.as_str());
            return Err(bad_value(h, &msg));
        };
        let name = simple_name(h, cmd, name)?;
        let vw = words(h, cmd, "the state value", &Value::from(value.as_str()))?;
        let value = state_value(h, cmd, &vw, legacy)?;
        if let StateValue::On { nom, min, max, .. } = value {
            let seq: Vec<Real> = [min, nom, max].into_iter().flatten().collect();
            if seq.windows(2).any(|w| w[0] > w[1]) {
                let msg = format!(
                    "`{cmd}`: the state value `{}` is not min <= nom <= max",
                    vw.join(" ")
                );
                return Err(bad_value(h, &msg));
            }
        }
        let prior = out
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.value)
            .or_else(|| {
                h.supply
                    .states
                    .get(object)
                    .and_then(|m| m.get(&name))
                    .copied()
            });
        if prior.is_some_and(|p| p != value) {
            let msg = format!(
                "`{cmd}`: the state `{name}` of `{}` has another value already",
                object.display()
            );
            return Err(h.raise(UPF0036, &msg));
        }
        out.push(SupplyState { name, value });
    }
    Ok(SupplyStates {
        object: object.clone(),
        states: out,
    })
}

/// Keeps the states in the index and records them.
pub(super) fn commit_states(h: &mut Host, s: SupplyStates) {
    let known = h.supply.states.entry(s.object.clone()).or_default();
    for st in &s.states {
        known.insert(st.name.clone(), st.value);
    }
    h.record(CommandKind::AddSupplyState(s));
}

/// `add_supply_state object_name {-state {name value}}*` (6.8).
pub(super) fn add_supply_state(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &ADD_SUPPLY_STATE)?;
    let h = host(interp);
    let cmd = ADD_SUPPLY_STATE.name;
    let object = parse_ref(h, args.positional[0].as_str())?;
    require(h, cmd, &object)?;
    let s = states(h, cmd, &object, &args.values("-state"), false)?;
    commit_states(h, s);
    Ok(Value::empty())
}

/// The supply port `object`, which `add_port_state` needs.
pub(super) fn require_port(h: &mut Host, cmd: &str, object: &Ref) -> Result<(), Exception> {
    let ok = object.handle.is_empty()
        && match h.supply.objects.get(&object.path) {
            Some(o) => o.is_port(),
            None => design_has(h.view.as_ref(), &object.path, &[ObjectKind::Port]),
        };
    if ok {
        return Ok(());
    }
    let msg = format!(
        "`{cmd}`: `{}` is not a supply port made earlier or a port of the design (6.4)",
        object.display()
    );
    Err(h.raise(UPF0032, &msg))
}

/// The note of a legacy command read in its current form.
pub(super) fn rewritten(h: &mut Host, legacy: &str, current: &str) {
    h.note(
        UPF0038,
        &format!("`{legacy}` is a legacy command of IEEE Std 1801-2018 (Annex D); it is read as {current}"),
    );
}

/// Makes the supply port `path` that a power switch has in its own scope (6.22).
pub(super) fn register_port(h: &mut Host, path: HierPath, name: &str, direction: Direction) {
    h.made
        .scope_mut(&path.split_leaf().map_or_else(HierPath::root, |(p, _)| p))
        .supply_ports
        .insert(name.to_owned(), direction);
    h.supply.objects.insert(
        path,
        Obj {
            kind: Kind::Port,
            twin: false,
            domain: None,
            resolve: None,
            reused: Vec::new(),
        },
    );
}

/// Whether a supply port, net or set is made at `path` by the file.
pub(super) fn is_made(h: &Host, path: &HierPath) -> bool {
    h.supply.objects.contains_key(path)
}

/// Whether the file made a supply port at `path` (a net of the same name does not hide it).
pub(super) fn made_port(h: &Host, path: &HierPath) -> bool {
    h.supply.objects.get(path).is_some_and(Obj::is_port)
}

/// The kind of supply object the file made at `path`.
pub(super) fn made_kind(h: &Host, path: &HierPath) -> Option<Kind> {
    h.supply.objects.get(path).map(|o| o.kind)
}

/// The functions the file bound for the supply set (or handle) `set`.
pub(super) fn set_functions<'a>(h: &'a Host, set: &Ref) -> Option<&'a BTreeMap<Function, Ref>> {
    h.supply.functions.get(set)
}
