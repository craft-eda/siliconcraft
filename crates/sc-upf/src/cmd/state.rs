//! The state commands `add_power_state` (6.5), `add_state_transition` (6.7) and
//! `create_power_state_group` (6.21), and the helpers the legacy commands of Annex D use
//! (`create_pst`, `add_pst_state`, `describe_state_transition`; see `legacy.rs`).
//!
//! The reader keeps an index of what the file defined for each object (`StateIndex`) for the
//! checks of 5.10 and 6.5.6: `-update`, refinement, `-complete`, simstates, the states a
//! transition names. Expressions are parsed when the command runs, with names rooted against
//! the scope of the command (`crate::expr`). Names that are not known to the file (ports and
//! nets of the design, handles of strategies and switches) are not classified, so the checks of
//! 6.5.6 apply to what the file made.

use std::collections::{BTreeMap, BTreeSet};

use craft_core::hier_name::{HierPath, seg};
use craft_tclcore::{Exception, MoltResult, Value};

use crate::cmd::domain::{is_domain, subdomains_of};
use crate::cmd::supply::{
    Kind, bad_value, design_has, made_kind, parse_ref, set_functions, simple_name, words,
};
use crate::cmd::{Args, Opt, Spec, parse};
use crate::codes::{
    UPF0011, UPF0012, UPF0027, UPF0029, UPF0030, UPF0031, UPF0034, UPF0035, UPF0056, UPF0057,
    UPF0058, UPF0059, UPF0060, UPF0061, UPF0062, UPF0063, UPF0064, UPF0065, UPF0066, UPF0067,
    UPF0068, UPF0069, UPF0070, UPF0072, UPF0076, UPF0077, UPF0078,
};
use crate::expr::{self, Expr, Name};
use crate::interp::{Host, I, Where, host};
use crate::model::{
    CommandKind, Function, LegacyPst, LegacyPstState, Legality, PowerExpr, PowerState,
    PowerStateGroup, PowerStates, Ref, Simstate, StateObject, StateTransition, StateTransitions,
};
use crate::view::ObjectKind;

/// What the file defined for one object.
#[derive(Default)]
struct Obj {
    /// The scope of the first `add_power_state` for the object; `None` if there is none.
    scope: Option<HierPath>,
    complete: bool,
    states: BTreeMap<String, Info>,
    /// The scope of the first `add_state_transition`.
    t_scope: Option<HierPath>,
    transitions: BTreeMap<String, StateTransition>,
}

/// The merged definition of a power state.
#[derive(Clone, Default)]
struct Info {
    logic: Option<Expr>,
    supply: Option<Expr>,
    simstate: Option<Simstate>,
    legality: Option<Legality>,
}

/// A table of `create_pst`.
pub(crate) struct Pst {
    /// The supplies in the order of `-supplies`.
    pub supplies: Vec<Ref>,
    pub states: BTreeSet<String>,
    /// The rows, one per `add_pst_state`: the state of each supply, `None` for a `*`.
    pub rows: Vec<(String, Vec<Option<String>>)>,
    /// The place and the scope of the `create_pst`.
    pub at: Where,
    pub scope: HierPath,
}

/// What the state commands made so far.
#[derive(Default)]
pub(crate) struct StateIndex {
    groups: BTreeSet<HierPath>,
    pub(super) psts: BTreeMap<HierPath, Pst>,
    objects: BTreeMap<Ref, Obj>,
    /// The commands run inside a power model (6.5.5). The commands that open one set it.
    pub(crate) in_power_model: bool,
}

/// The predefined power states of an object (4.7.4).
fn predefined(kind: StateObject) -> &'static [&'static str] {
    if kind == StateObject::Supply {
        &["UNDEFINED", "ERROR", "ON", "OFF"]
    } else {
        &["UNDEFINED", "ERROR"]
    }
}

/// The simstate of a predefined state (6.5.6 i to k).
fn predefined_simstate(kind: StateObject, name: &str) -> Option<Simstate> {
    match (kind, name) {
        (StateObject::Supply, "ON") => Some(Simstate::Normal),
        (StateObject::Supply, "OFF" | "ERROR") => Some(Simstate::Corrupt),
        _ => None,
    }
}

const KINDS: [StateObject; 5] = [
    StateObject::Supply,
    StateObject::Domain,
    StateObject::Group,
    StateObject::Model,
    StateObject::Instance,
];

// ---- the object ---------------------------------------------------------------------------------

/// The kind option of the command, if any; two of them are [`UPF0034`].
fn kind_flag(h: &mut Host, cmd: &str, args: &Args) -> Result<Option<StateObject>, Exception> {
    let given: Vec<StateObject> = KINDS
        .iter()
        .copied()
        .filter(|k| args.has(k.option()))
        .collect();
    if given.len() > 1 {
        let names: Vec<&str> = given.iter().map(|k| k.option()).collect();
        let msg = format!(
            "`{cmd}`: {} exclude each other (6.5.1)",
            names.join(" and ")
        );
        return Err(h.raise(UPF0034, &msg));
    }
    Ok(given.first().copied())
}

/// The kind of the object `r`, checked against the option `flag` (6.5.1, 6.7).
#[allow(
    clippy::match_same_arms,
    reason = "one arm per case of the table, kept apart to read"
)]
pub(super) fn classify(
    h: &mut Host,
    cmd: &str,
    r: &Ref,
    flag: Option<StateObject>,
) -> Result<StateObject, Exception> {
    let found = if r.handle.is_empty() {
        match made_kind(h, &r.path) {
            Some(Kind::Set) => Some(StateObject::Supply),
            Some(_) => None,
            None if is_domain(h, &r.path) => Some(StateObject::Domain),
            None if h.states.groups.contains(&r.path) => Some(StateObject::Group),
            None if h.overlay().instance_exists(&r.path) => Some(StateObject::Instance),
            None => None,
        }
    } else if made_kind(h, &r.path) == Some(Kind::Set) {
        // `SS.power` is a function, no set.
        None
    } else if r.handle.len() >= 2 && Function::parse(&r.handle[r.handle.len() - 1]).is_some() {
        // `PD.primary.power` is a function, no set.
        None
    } else if is_domain(h, &r.path) || flag == Some(StateObject::Supply) {
        // A handle of a domain; the handles of strategies and switches are checked when those
        // are read.
        Some(StateObject::Supply)
    } else {
        None
    };
    let ok = match flag {
        None => found,
        Some(StateObject::Model) => Some(StateObject::Model),
        Some(k) => found.filter(|f| *f == k),
    };
    if let Some(k) = ok {
        return Ok(k);
    }
    let what = match (found, flag) {
        (Some(_), Some(k)) => format!("it is not a {}", describe(k)),
        _ => "it is no supply set, power domain, composite domain, group or instance that the file or the design has".to_owned(),
    };
    let msg = format!(
        "`{cmd}`: `{}`{}: {what} (6.5.1)",
        r.display(),
        flag.map_or(String::new(), |k| format!(" with `{}`", k.option()))
    );
    Err(h.raise(UPF0058, &msg))
}

fn describe(k: StateObject) -> &'static str {
    match k {
        StateObject::Supply => "supply set or supply set handle",
        StateObject::Domain => "power domain",
        StateObject::Group => "power state group",
        StateObject::Model => "model",
        StateObject::Instance => "instance",
    }
}

// ---- expressions ----------------------------------------------------------------------------------

pub(super) fn parse_expr(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    text: &str,
) -> Result<Expr, Exception> {
    match expr::parse_in(text, &h.scope) {
        Ok(e) => Ok(e),
        Err(e) => {
            let code = if e.too_deep { UPF0057 } else { UPF0056 };
            let msg = format!(
                "`{cmd}`: `{opt} {{{text}}}` at column {}: {}",
                e.pos, e.message
            );
            Err(h.raise(code, &msg))
        }
    }
}

/// What a name in an expression is, as far as the file knows.
enum Class {
    /// A supply port or net the file made.
    Net,
    /// A function of a supply set (handle) `set`.
    Func(Ref),
    /// A supply set or handle.
    Set,
    Domain,
    Other,
}

#[allow(
    clippy::many_single_char_names,
    reason = "host, name, target and the parts of a match"
)]
fn class(h: &Host, n: &Name) -> Class {
    let t = &n.target;
    if t.handle.is_empty() {
        return match made_kind(h, &t.path) {
            Some(Kind::Port | Kind::Net) => Class::Net,
            Some(Kind::Set) => Class::Set,
            None if is_domain(h, &t.path) => Class::Domain,
            None => Class::Other,
        };
    }
    if made_kind(h, &t.path) == Some(Kind::Set) {
        return if t.handle.len() == 1 && Function::parse(&t.handle[0]).is_some() {
            Class::Func(Ref {
                path: t.path.clone(),
                handle: Vec::new(),
            })
        } else {
            Class::Other
        };
    }
    if is_domain(h, &t.path) {
        return match t.handle.as_slice() {
            [_] => Class::Set,
            [s, f] if Function::parse(f).is_some() => Class::Func(Ref {
                path: t.path.clone(),
                handle: vec![s.clone()],
            }),
            _ => Class::Other,
        };
    }
    Class::Other
}

/// The function of `object` that the name `n` is, written `object.f` or, without a path, `f`.
fn own_function(n: &Name, object: &Ref) -> Option<Function> {
    let t = &n.target;
    if t.path == object.path
        && t.handle.len() == object.handle.len() + 1
        && t.handle[..object.handle.len()] == object.handle[..]
    {
        return Function::parse(&t.handle[object.handle.len()]);
    }
    if n.simple {
        return n.state_name().as_deref().and_then(Function::parse);
    }
    None
}

/// The checks of 6.5.6 on the expressions of one state, for what the file knows.
#[allow(
    clippy::match_same_arms,
    reason = "one arm per case of the table, kept apart to read"
)]
fn check_expressions(
    h: &mut Host,
    cmd: &str,
    kind: StateObject,
    object: &Ref,
    s: &PowerState,
) -> Result<(), Exception> {
    let name = &s.name;
    let shown = object.display();
    let kind_name = describe(kind);
    if s.supply.is_some() && kind != StateObject::Supply {
        let msg = format!(
            "`{cmd}`: `-supply_expr` of state `{name}` for `{shown}`, which is a {kind_name}; only supply sets have supply expressions (6.5.6 f)"
        );
        return Err(h.raise(UPF0059, &msg));
    }
    if s.simstate.is_some() && kind != StateObject::Supply {
        let msg = format!(
            "`{cmd}`: `-simstate` of state `{name}` for `{shown}`, which is a {kind_name}; only supply sets have simstates (6.5.6 g)"
        );
        return Err(h.raise(UPF0059, &msg));
    }
    if s.power.is_some() {
        if matches!(kind, StateObject::Supply | StateObject::Instance) {
            let msg = format!(
                "`{cmd}`: `-power_expr` of state `{name}` for `{shown}`, which is a {kind_name}; power expressions are for power domains, groups and models (6.5.5)"
            );
            return Err(h.raise(UPF0059, &msg));
        }
        if !h.states.in_power_model {
            let msg =
                format!("`{cmd}`: `-power_expr` of state `{name}` outside a power model (6.5.5)");
            return Err(h.raise(UPF0068, &msg));
        }
    }
    let mut problem: Option<String> = None;
    if let Some(e) = &s.logic {
        e.names(&mut |n, rhs, lhs| {
            if problem.is_some() || rhs {
                if rhs && problem.is_none() && lhs.is_some()
                    && let Some(Expr::Name(l)) = lhs
                        && l.target == *object
                        && n.state_name().as_deref() == Some(name.as_str())
                    {
                        problem = Some(format!("self:{name}"));
                    }
                return;
            }
            let c = class(h, n);
            let bad = match (kind, &c) {
                (StateObject::Supply, Class::Net) => Some("a supply net or port"),
                (StateObject::Supply, Class::Func(_)) => Some("a function of a supply set"),
                (StateObject::Supply, Class::Domain) => Some("the power states of a domain"),
                (StateObject::Supply, Class::Set) if n.target != *object => {
                    Some("the power states of another supply set")
                }
                (StateObject::Domain, Class::Net) => Some("a supply port or net"),
                (StateObject::Domain, Class::Func(_)) => Some("a function of a supply set"),
                _ => None,
            };
            if bad.is_none() && kind == StateObject::Group {
                let b = match c {
                    Class::Net => Some("a supply port or net"),
                    Class::Func(_) => Some("a function of a supply set"),
                    _ => None,
                };
                if let Some(b) = b {
                    problem = Some(format!(
                        "grp:`-logic_expr` of state `{name}` refers to `{}`, {b}, which the logic expression of a group may not (6.5.6 e)",
                        n.target.display()
                    ));
                }
                return;
            }
            if bad.is_none()
                && kind == StateObject::Domain
                && matches!(c, Class::Domain)
                && let Some(subs) = subdomains_of(h, &object.path)
                && !subs.contains(&n.target.path)
            {
                problem = Some(format!(
                    "sub:`-logic_expr` of state `{name}` of the composite domain `{shown}` refers to the power states of `{}`, which is not one of its subdomains (6.5.6 d)",
                    n.target.display()
                ));
                return;
            }
            if let Some(b) = bad {
                problem = Some(format!(
                    "`-logic_expr` of state `{name}` refers to `{}`, {b}, which the logic expression of a {kind_name} may not (6.5.6 b, c)",
                    n.target.display()
                ));
            }
        });
    }
    match problem.take() {
        Some(p) if p.starts_with("self:") => {
            let msg = format!(
                "`{cmd}`: the logic expression of state `{name}` of `{shown}` refers to that state (6.5.6 q)"
            );
            return Err(h.raise(UPF0061, &msg));
        }
        Some(p) if p.starts_with("grp:") => {
            return Err(h.raise(UPF0076, &format!("`{cmd}`: {}", &p[4..])));
        }
        Some(p) if p.starts_with("sub:") => {
            return Err(h.raise(UPF0077, &format!("`{cmd}`: {}", &p[4..])));
        }
        Some(p) => {
            return Err(h.raise(UPF0060, &format!("`{cmd}`: {p}")));
        }
        None => {}
    }
    if let (Some(e), StateObject::Supply) = (&s.supply, kind) {
        let mut referred = false;
        let bound = set_functions(h, object).cloned();
        let nets: Vec<Ref> = bound
            .iter()
            .flat_map(|m| {
                [Function::Power, Function::Ground]
                    .into_iter()
                    .filter_map(|f| m.get(&f).cloned())
            })
            .collect();
        e.names(&mut |n, rhs, _| {
            if rhs || problem.is_some() {
                return;
            }
            match own_function(n, object) {
                Some(Function::Power | Function::Ground) => referred = true,
                Some(_) => {}
                None => match class(h, n) {
                    Class::Func(set) if set != *object => {
                        problem = Some(format!(
                            "`-supply_expr` of state `{name}` refers to `{}`, a function of another supply set (6.5.6 a)",
                            n.target.display()
                        ));
                    }
                    _ => {
                        if nets.contains(&n.target) {
                            referred = true;
                        }
                    }
                },
            }
        });
        if let Some(p) = problem {
            return Err(h.raise(UPF0060, &format!("`{cmd}`: {p}")));
        }
        if !nets.is_empty() && !referred {
            let msg = format!(
                "`{cmd}`: the supply expression of state `{name}` of `{shown}` refers to neither the power nor the ground function (6.5.6 a)"
            );
            return Err(h.raise(UPF0060, &msg));
        }
    }
    Ok(())
}

// ---- update and merge ---------------------------------------------------------------------------

/// Whether `new` is `old` or `old` with the `net == state` terms refined to `net == {state
/// voltage}` (6.5.4).
fn refines(old: &Expr, new: &Expr) -> bool {
    if old == new {
        return true;
    }
    match (old, new) {
        (Expr::Name(n), Expr::State { state, .. }) => n.state_name().as_deref() == Some(state),
        (
            Expr::State {
                state: a,
                voltage: None,
            },
            Expr::State {
                state: b,
                voltage: Some(_),
            },
        ) => a == b,
        (Expr::Rel(o1, a1, b1), Expr::Rel(o2, a2, b2)) => {
            o1 == o2 && refines(a1, a2) && refines(b1, b2)
        }
        (Expr::Not(a), Expr::Not(b)) | (Expr::BitNot(a), Expr::BitNot(b)) => refines(a, b),
        (Expr::And(a), Expr::And(b))
        | (Expr::Or(a), Expr::Or(b))
        | (Expr::BitAnd(a), Expr::BitAnd(b))
        | (Expr::BitOr(a), Expr::BitOr(b))
        | (Expr::BitXor(a), Expr::BitXor(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| refines(x, y))
        }
        _ => false,
    }
}

/// Checks the first command and the `-update` rules of 5.10 for `has` (an earlier command for
/// the object) in the scope `first`.
fn check_update(
    h: &mut Host,
    cmd: &str,
    object: &Ref,
    update: bool,
    first: Option<&HierPath>,
    rewritten: bool,
) -> Result<(), Exception> {
    let shown = object.display();
    match (update, first) {
        (true, None) => {
            let msg = format!(
                "`{cmd}`: `-update` for `{shown}`, which no earlier `{cmd}` command made (5.10)"
            );
            Err(h.raise(UPF0029, &msg))
        }
        (false, Some(_)) => {
            let msg = format!(
                "`{cmd}`: `{shown}` has a `{cmd}` command already; a later one needs `-update` (5.10)"
            );
            Err(h.raise(UPF0030, &msg))
        }
        (true, Some(s)) if *s != h.scope.current && !rewritten => {
            let msg = format!(
                "`{cmd}`: `-update` for `{shown}` in another scope than the first `{cmd}` command, `/{}` (5.10)",
                s.as_flat()
            );
            Err(h.raise(UPF0072, &msg))
        }
        _ => Ok(()),
    }
}

/// Merges `states` into the definitions of the object, then records. `update` is what the
/// command gave.
pub(super) fn apply_states(
    h: &mut Host,
    cmd: &str,
    kind: StateObject,
    object: &Ref,
    update: bool,
    states: Vec<PowerState>,
    complete: bool,
) -> Result<(), Exception> {
    let shown = object.display();
    let (first, was_complete, mut working) = match h.states.objects.get(object) {
        Some(o) => (o.scope.clone(), o.complete, o.states.clone()),
        None => (None, false, BTreeMap::new()),
    };
    check_update(h, cmd, object, update, first.as_ref(), false)?;
    let mut seen = BTreeSet::new();
    for s in &states {
        let name = &s.name;
        if !seen.insert(name.clone()) {
            let msg = format!("`{cmd}`: the state `{name}` is defined twice in one command");
            return Err(h.raise(UPF0070, &msg));
        }
        let prior = working.get(name).cloned();
        let is_predefined = predefined(kind).contains(&name.as_str());
        if prior.is_none() {
            if let Some((base, _)) = name.rsplit_once('.') {
                let base_ok = working.contains_key(base)
                    || (kind == StateObject::Supply && matches!(base, "ON" | "OFF"));
                if !base_ok {
                    let msg = format!(
                        "`{cmd}`: the state `{name}` of `{shown}` refines `{base}`, which is not a definite power state of the object (6.5.1)"
                    );
                    return Err(h.raise(UPF0064, &msg));
                }
            } else if was_complete && !is_predefined {
                let msg = format!(
                    "`{cmd}`: the new power state `{name}` of `{shown}`, which an earlier command marked `-complete` (6.5.6 p)"
                );
                return Err(h.raise(UPF0063, &msg));
            }
        }
        let mut info = prior.unwrap_or_else(|| Info {
            simstate: predefined_simstate(kind, name),
            ..Info::default()
        });
        let conflict = |h: &mut Host, what: &str, old: &str, new: &str| {
            let msg = format!(
                "`{cmd}`: the state `{name}` of `{shown}` has {what} `{old}` already; `{new}` conflicts with it (5.10)"
            );
            h.raise(UPF0031, &msg)
        };
        if let Some(l) = &s.logic {
            match &info.logic {
                Some(o) if o != l => {
                    return Err(conflict(
                        h,
                        "another `-logic_expr`",
                        "the earlier expression",
                        "this one",
                    ));
                }
                _ => info.logic = Some(l.clone()),
            }
        }
        if let Some(sx) = &s.supply {
            match &info.supply {
                Some(o) if !refines(o, sx) => {
                    return Err(conflict(
                        h,
                        "another `-supply_expr`",
                        "the earlier expression",
                        "this one",
                    ));
                }
                _ => info.supply = Some(sx.clone()),
            }
        }
        if s.logic.is_some() && refers_back(h, object, &working, name, info.logic.as_ref()) {
            let msg = format!(
                "`{cmd}`: the logic expression of the state `{name}` of `{shown}` refers to that state through other states (6.5.6 q)"
            );
            return Err(h.raise(UPF0078, &msg));
        }
        if let Some(new) = s.simstate {
            let ok = match info.simstate {
                None => true,
                Some(Simstate::NotNormal) => new != Simstate::Normal,
                Some(o) => o == new,
            };
            if !ok {
                let msg = format!(
                    "`{cmd}`: the state `{name}` of `{shown}` has the simstate {} already; {} conflicts with it (6.5.6 h)",
                    info.simstate.map_or("none", Simstate::name),
                    new.name()
                );
                return Err(h.raise(UPF0062, &msg));
            }
            info.simstate = Some(new);
        }
        match (info.legality, s.legality) {
            (Some(Legality::Illegal), Some(Legality::Legal)) => {
                return Err(conflict(h, "the legality", "-illegal", "-legal"));
            }
            (_, Some(n)) => info.legality = Some(n),
            _ => {}
        }
        working.insert(name.clone(), info);
    }
    let o = h.states.objects.entry(object.clone()).or_default();
    o.states = working;
    o.scope = first.or_else(|| Some(h.scope.current.clone()));
    o.complete |= complete;
    h.record(CommandKind::AddPowerState(PowerStates {
        kind,
        object: object.clone(),
        update,
        states,
        complete,
    }));
    Ok(())
}

/// The states that the logic expression `e` names with a term `object == state`.
fn state_edges(e: &Expr) -> Vec<(Ref, String)> {
    let mut out = Vec::new();
    e.names(&mut |n, rhs, lhs| {
        if rhs
            && let Some(Expr::Name(l)) = lhs
            && let Some(s) = n.state_name()
        {
            out.push((l.target.clone(), s));
        }
    });
    out
}

/// Whether the logic expression `logic` of the state `name` of `object` reaches that state
/// through the logic expressions of other states (6.5.6 q). The direct reference is
/// [`UPF0061`]'s, found by `check_expressions`. `working` holds the states of the object the
/// command is merging. Each state is visited once, so the cost follows the states reached.
fn refers_back(
    h: &Host,
    object: &Ref,
    working: &BTreeMap<String, Info>,
    name: &str,
    logic: Option<&Expr>,
) -> bool {
    let target = (object.clone(), name.to_owned());
    let mut stack: Vec<(Ref, String)> = logic.map(state_edges).unwrap_or_default();
    let mut visited: BTreeSet<(Ref, String)> = BTreeSet::new();
    while let Some(node) = stack.pop() {
        if node == target {
            // The direct term of the state itself is no indirect reference.
            continue;
        }
        if !visited.insert(node.clone()) {
            continue;
        }
        let found = if node.0 == *object {
            working.get(&node.1)
        } else {
            h.states
                .objects
                .get(&node.0)
                .and_then(|o| o.states.get(&node.1))
        };
        for next in found
            .and_then(|i| i.logic.as_ref())
            .map(state_edges)
            .unwrap_or_default()
        {
            if next == target {
                return true;
            }
            stack.push(next);
        }
    }
    false
}

/// The states `kind` of `object` has: predefined and defined.
fn known_states(h: &Host, kind: StateObject, object: &Ref) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = predefined(kind).iter().map(|s| (*s).to_owned()).collect();
    if let Some(o) = h.states.objects.get(object) {
        out.extend(o.states.keys().cloned());
    }
    out
}

/// Checks one transition and merges it; `Ok` gives the transition to keep.
fn check_transition(
    h: &mut Host,
    cmd: &str,
    kind: StateObject,
    object: &Ref,
    t: &StateTransition,
    refining: bool,
) -> Result<(), Exception> {
    let shown = object.display();
    let name = &t.name;
    if t.from.is_some() != t.to.is_some() {
        let msg = format!(
            "`{cmd}`: the transition `{name}` has `-from` without `-to` or the reverse (6.7)"
        );
        return Err(h.raise(UPF0035, &msg));
    }
    if t.from.is_none() && t.paired.is_empty() && !refining {
        let msg = format!(
            "`{cmd}`: the transition `{name}` has neither `-from` and `-to` nor `-paired` (6.7)"
        );
        return Err(h.raise(UPF0067, &msg));
    }
    let empty: Vec<String> = Vec::new();
    let from = t.from.as_ref().unwrap_or(&empty);
    let to = t.to.as_ref().unwrap_or(&empty);
    let mut named: Vec<&String> = from.iter().chain(to).collect();
    for (a, b) in &t.paired {
        named.push(a);
        named.push(b);
    }
    // The states of an instance come from its model.
    if kind != StateObject::Instance {
        let known = known_states(h, kind, object);
        for s in named {
            if !known.contains(s) {
                let msg = format!(
                    "`{cmd}`: `{s}` in the transition `{name}` is not a power state of `{shown}` (6.7)"
                );
                return Err(h.raise(UPF0065, &msg));
            }
        }
    }
    let same = from
        .iter()
        .find(|f| to.contains(f))
        .or_else(|| t.paired.iter().find(|(a, b)| a == b).map(|(a, _)| a));
    if let Some(s) = same {
        let msg = format!(
            "`{cmd}`: the transition `{name}` goes from `{s}` to `{s}`; a self-transition cannot be detected (6.7)"
        );
        return Err(h.raise(UPF0066, &msg));
    }
    Ok(())
}

/// Merges the transitions into the object's, then records.
#[allow(
    clippy::too_many_arguments,
    reason = "the pieces of one transition table"
)]
pub(super) fn apply_transitions(
    h: &mut Host,
    cmd: &str,
    kind: StateObject,
    object: &Ref,
    update: bool,
    transitions: Vec<StateTransition>,
    complete: bool,
    rewritten: bool,
) -> Result<(), Exception> {
    let shown = object.display();
    let (first, mut working) = match h.states.objects.get(object) {
        Some(o) => (o.t_scope.clone(), o.transitions.clone()),
        None => (None, BTreeMap::new()),
    };
    check_update(h, cmd, object, update, first.as_ref(), rewritten)?;
    let mut seen = BTreeSet::new();
    for t in &transitions {
        if !seen.insert(t.name.clone()) {
            let msg = format!(
                "`{cmd}`: the transition `{}` is defined twice in one command",
                t.name
            );
            return Err(h.raise(UPF0070, &msg));
        }
        // An update of a transition may give only what it adds.
        check_transition(
            h,
            cmd,
            kind,
            object,
            t,
            update && working.contains_key(&t.name),
        )?;
        if let Some(old) = working.get(&t.name) {
            let differs = (old.from.is_some() && t.from.is_some() && old.from != t.from)
                || (old.to.is_some() && t.to.is_some() && old.to != t.to)
                || (!old.paired.is_empty() && !t.paired.is_empty() && old.paired != t.paired)
                || (old.legality == Some(Legality::Illegal) && t.legality == Some(Legality::Legal));
            if differs {
                let msg = format!(
                    "`{cmd}`: the transition `{}` of `{shown}` has other states or legality than its earlier definition (5.10)",
                    t.name
                );
                return Err(h.raise(UPF0031, &msg));
            }
        }
        let mut merged = working.get(&t.name).cloned().unwrap_or_else(|| t.clone());
        merged.from = t.from.clone().or(merged.from);
        merged.to = t.to.clone().or(merged.to);
        if !t.paired.is_empty() {
            merged.paired.clone_from(&t.paired);
        }
        merged.legality = t.legality.or(merged.legality);
        working.insert(t.name.clone(), merged);
    }
    let o = h.states.objects.entry(object.clone()).or_default();
    o.transitions = working;
    o.t_scope = first.or_else(|| Some(h.scope.current.clone()));
    h.record(CommandKind::AddStateTransition(StateTransitions {
        kind,
        object: object.clone(),
        update,
        transitions,
        complete,
    }));
    Ok(())
}

/// Whether the file has an `add_state_transition` for the object.
pub(super) fn has_transitions(h: &Host, object: &Ref) -> bool {
    h.states
        .objects
        .get(object)
        .is_some_and(|o| o.t_scope.is_some())
}

// ---- add_power_state --------------------------------------------------------------------------------

const ADD_POWER_STATE: Spec = Spec {
    name: "add_power_state",
    usage: "add_power_state [-supply | -domain | -group | -model | -instance] object_name [-update] [-state {state_name [-logic_expr {boolean_expression}] [-supply_expr {boolean_expression}] [-power_expr {power_expression}] [-simstate simstate] [-legal | -illegal]}]* [-complete]",
    positional: (1, 1),
    opts: &[
        Opt::flag("-supply"),
        Opt::flag("-domain"),
        Opt::flag("-group"),
        Opt::flag("-model"),
        Opt::flag("-instance"),
        Opt::flag("-update"),
        Opt::repeated("-state"),
        Opt::flag("-complete"),
    ],
};

/// A state or transition name: simple parts, the state of `add_power_state` also with dots.
fn state_name(h: &mut Host, cmd: &str, text: &str, dotted: bool) -> Result<String, Exception> {
    if dotted {
        if text.is_empty() || text.starts_with('-') || text.split('.').any(str::is_empty) {
            let msg = format!(
                "`{cmd}`: `{text}` is not a state name (a simple name, or `abstract.simple`, 6.5.1)"
            );
            return Err(h.raise(UPF0027, &msg));
        }
        for part in text.split('.') {
            simple_name(h, cmd, part)?;
        }
        return Ok(text.to_owned());
    }
    simple_name(h, cmd, text)
}

/// The words of one braced item of `-state` or `-transition`: the name, then the options of
/// `opts` (`(name, takes a value)`), each at most once.
#[allow(clippy::type_complexity, reason = "one use")]
fn item_options(
    h: &mut Host,
    cmd: &str,
    what: &str,
    v: &Value,
    opts: &[(&'static str, bool)],
) -> Result<(String, Vec<(&'static str, Option<String>)>), Exception> {
    let w = words(h, cmd, what, v)?;
    let Some(name) = w.first().filter(|n| !n.starts_with('-')) else {
        let msg = format!("`{cmd}`: `{} {}` has no name first", what, v.as_str());
        return Err(bad_value(h, &msg));
    };
    let mut out: Vec<(&'static str, Option<String>)> = Vec::new();
    let mut i = 1;
    while i < w.len() {
        let word = w[i].as_str();
        i += 1;
        let Some(&(oname, takes)) = opts.iter().find(|(n, _)| *n == word) else {
            let msg =
                format!("`{word}` is not an option of {what} of `{cmd}` in IEEE Std 1801-2018");
            return Err(h.raise(UPF0011, &msg));
        };
        if out.iter().any(|(n, _)| *n == oname) {
            let msg = format!("`{cmd}`: {what} `{name}` has the option `{word}` twice");
            return Err(h.raise(UPF0012, &msg));
        }
        if takes {
            let Some(val) = w.get(i) else {
                let msg = format!("`{cmd}`: the option `{word}` of `{name}` has no value");
                return Err(h.raise(crate::codes::UPF0010, &msg));
            };
            i += 1;
            out.push((oname, Some(val.clone())));
        } else {
            out.push((oname, None));
        }
    }
    Ok((name.clone(), out))
}

fn has(opts: &[(&'static str, Option<String>)], name: &str) -> bool {
    opts.iter().any(|(n, _)| *n == name)
}

fn val<'a>(opts: &'a [(&'static str, Option<String>)], name: &str) -> Option<&'a str> {
    opts.iter()
        .find(|(n, _)| *n == name)
        .and_then(|(_, v)| v.as_deref())
}

fn legality(
    h: &mut Host,
    cmd: &str,
    name: &str,
    opts: &[(&'static str, Option<String>)],
) -> Result<Option<Legality>, Exception> {
    match (has(opts, "-legal"), has(opts, "-illegal")) {
        (true, true) => {
            let msg = format!(
                "`{cmd}`: `{name}` has `-legal` and `-illegal`, which exclude each other (6.5)"
            );
            Err(h.raise(UPF0034, &msg))
        }
        (true, false) => Ok(Some(Legality::Legal)),
        (false, true) => Ok(Some(Legality::Illegal)),
        _ => Ok(None),
    }
}

/// `-power_expr {a b}`: two values with units, or a function and its parameters (6.5.5).
pub(super) fn power_expr(h: &mut Host, cmd: &str, text: &str) -> Result<PowerExpr, Exception> {
    let w = words(h, cmd, "`-power_expr`", &Value::from(text))?;
    let is_value = |s: &str| s.starts_with(|c: char| c.is_ascii_digit() || c == '.');
    match w.as_slice() {
        [a, b] if is_value(a) && is_value(b) => Ok(PowerExpr::Literal {
            static_value: a.clone(),
            dynamic_value: b.clone(),
        }),
        [f] | [f, _] if !is_value(f) && !f.is_empty() => {
            let params = match w.get(1) {
                Some(p) => words(
                    h,
                    cmd,
                    "the parameters of `-power_expr`",
                    &Value::from(p.as_str()),
                )?,
                None => Vec::new(),
            };
            Ok(PowerExpr::Function {
                name: f.clone(),
                params,
            })
        }
        _ => {
            let msg = format!(
                "`{cmd}`: `-power_expr {{{text}}}` is not two values with units or a function and its parameters (6.5.5)"
            );
            Err(bad_value(h, &msg))
        }
    }
}

/// `add_power_state` (6.5).
#[allow(
    clippy::items_after_statements,
    reason = "the table of the options stands where it is used"
)]
pub(super) fn add_power_state(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &ADD_POWER_STATE)?;
    let h = host(interp);
    let cmd = ADD_POWER_STATE.name;
    let flag = kind_flag(h, cmd, &args)?;
    let object = parse_ref(h, args.positional[0].as_str())?;
    let kind = classify(h, cmd, &object, flag)?;
    const INNER: &[(&str, bool)] = &[
        ("-logic_expr", true),
        ("-supply_expr", true),
        ("-power_expr", true),
        ("-simstate", true),
        ("-legal", false),
        ("-illegal", false),
    ];
    let mut states = Vec::new();
    for v in args.values("-state") {
        let (name, opts) = item_options(h, cmd, "`-state`", v, INNER)?;
        let name = state_name(h, cmd, &name, true)?;
        let logic = match val(&opts, "-logic_expr") {
            Some(t) => Some(parse_expr(h, cmd, "-logic_expr", t)?),
            None => None,
        };
        let supply = match val(&opts, "-supply_expr") {
            Some(t) => Some(parse_expr(h, cmd, "-supply_expr", t)?),
            None => None,
        };
        let power = match val(&opts, "-power_expr") {
            Some(t) => Some(power_expr(h, cmd, t)?),
            None => None,
        };
        let simstate = match val(&opts, "-simstate") {
            Some(t) => {
                if let Some(s) = Simstate::parse(t) {
                    Some(s)
                } else {
                    let msg = format!(
                        "`{cmd}`: `-simstate {t}` of `{name}` is not NORMAL, CORRUPT_ON_CHANGE, CORRUPT_STATE_ON_CHANGE, CORRUPT_STATE_ON_ACTIVITY, CORRUPT_ON_ACTIVITY, CORRUPT or NOT_NORMAL (6.5)"
                    );
                    return Err(bad_value(h, &msg));
                }
            }
            None => None,
        };
        let legality = legality(h, cmd, &name, &opts)?;
        let s = PowerState {
            name,
            logic,
            supply,
            power,
            simstate,
            legality,
        };
        check_expressions(h, cmd, kind, &object, &s)?;
        states.push(s);
    }
    apply_states(
        h,
        cmd,
        kind,
        &object,
        args.has("-update"),
        states,
        args.has("-complete"),
    )?;
    Ok(Value::empty())
}

// ---- add_state_transition ------------------------------------------------------------------------------

const ADD_STATE_TRANSITION: Spec = Spec {
    name: "add_state_transition",
    usage: "add_state_transition [-supply | -domain | -group | -model | -instance] object_name [-update] [-transition {transition_name [-from from_list -to to_list] [-paired {{from_state to_state}*}] [-legal | -illegal]}]* [-complete]",
    positional: (1, 1),
    opts: &[
        Opt::flag("-supply"),
        Opt::flag("-domain"),
        Opt::flag("-group"),
        Opt::flag("-model"),
        Opt::flag("-instance"),
        Opt::flag("-update"),
        Opt::repeated("-transition"),
        Opt::flag("-complete"),
    ],
};

/// A list of state names.
fn state_list(h: &mut Host, cmd: &str, what: &str, text: &str) -> Result<Vec<String>, Exception> {
    let w = words(h, cmd, what, &Value::from(text))?;
    w.iter().map(|s| state_name(h, cmd, s, true)).collect()
}

/// The `{from to}` pairs of `-paired`.
fn pairs(h: &mut Host, cmd: &str, text: &str) -> Result<Vec<(String, String)>, Exception> {
    let w = words(h, cmd, "`-paired`", &Value::from(text))?;
    let mut out = Vec::new();
    for p in w {
        let pw = words(h, cmd, "a pair of `-paired`", &Value::from(p.as_str()))?;
        let [a, b] = pw.as_slice() else {
            let msg = format!("`{cmd}`: `{p}` in `-paired` is not `{{from_state to_state}}` (6.7)");
            return Err(bad_value(h, &msg));
        };
        out.push((state_name(h, cmd, a, true)?, state_name(h, cmd, b, true)?));
    }
    Ok(out)
}

/// A transition from the words of its options.
pub(super) fn transition(
    h: &mut Host,
    cmd: &str,
    name: &str,
    opts: &[(&'static str, Option<String>)],
) -> Result<StateTransition, Exception> {
    let from = match val(opts, "-from") {
        Some(t) => Some(state_list(h, cmd, "`-from`", t)?),
        None => None,
    };
    let to = match val(opts, "-to") {
        Some(t) => Some(state_list(h, cmd, "`-to`", t)?),
        None => None,
    };
    let paired = match val(opts, "-paired") {
        Some(t) => pairs(h, cmd, t)?,
        None => Vec::new(),
    };
    Ok(StateTransition {
        name: name.to_owned(),
        from,
        to,
        paired,
        legality: legality(h, cmd, name, opts)?,
    })
}

/// The inner options of a transition.
pub(super) const TRANSITION_OPTS: &[(&str, bool)] = &[
    ("-from", true),
    ("-to", true),
    ("-paired", true),
    ("-legal", false),
    ("-illegal", false),
];

/// `add_state_transition` (6.7).
pub(super) fn add_state_transition(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &ADD_STATE_TRANSITION)?;
    let h = host(interp);
    let cmd = ADD_STATE_TRANSITION.name;
    let flag = kind_flag(h, cmd, &args)?;
    let object = parse_ref(h, args.positional[0].as_str())?;
    let kind = classify(h, cmd, &object, flag)?;
    let mut ts = Vec::new();
    for v in args.values("-transition") {
        let (name, opts) = item_options(h, cmd, "`-transition`", v, TRANSITION_OPTS)?;
        let name = simple_name(h, cmd, &name)?;
        ts.push(transition(h, cmd, &name, &opts)?);
    }
    apply_transitions(
        h,
        cmd,
        kind,
        &object,
        args.has("-update"),
        ts,
        args.has("-complete"),
        false,
    )?;
    Ok(Value::empty())
}

// ---- create_power_state_group --------------------------------------------------------------------------

/// Whether `path` is a name that something in the scope has.
fn name_taken(h: &Host, path: &HierPath) -> bool {
    made_kind(h, path).is_some()
        || is_domain(h, path)
        || h.states.groups.contains(path)
        || h.states.psts.contains_key(path)
        || design_has(
            h.view.as_ref(),
            path,
            &[ObjectKind::Instance, ObjectKind::Port, ObjectKind::Net],
        )
}

/// Makes the group `text` in the current scope; the name must be free (5.5).
pub(super) fn new_group(h: &mut Host, cmd: &str, text: &str) -> Result<HierPath, Exception> {
    let name = simple_name(h, cmd, text)?;
    let Ok(leaf) = seg(&name) else {
        let msg = format!("`{cmd}`: `{name}` is not a simple name");
        return Err(h.raise(UPF0027, &msg));
    };
    let path = h.scope.current.join(leaf);
    if name_taken(h, &path) {
        let msg = format!(
            "`{cmd}`: `/{}` is the name of another object of the scope (5.5)",
            path.as_flat()
        );
        return Err(h.raise(UPF0069, &msg));
    }
    Ok(path)
}

/// Keeps the group in the index and records it.
pub(super) fn commit_group(h: &mut Host, path: HierPath) {
    h.states.groups.insert(path.clone());
    h.record(CommandKind::CreatePowerStateGroup(PowerStateGroup {
        name: Ref {
            path,
            handle: Vec::new(),
        },
    }));
}

const CREATE_POWER_STATE_GROUP: Spec = Spec {
    name: "create_power_state_group",
    usage: "create_power_state_group group_name",
    positional: (1, 1),
    opts: &[],
};

/// `create_power_state_group group_name` (6.21).
pub(super) fn create_power_state_group(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_POWER_STATE_GROUP)?;
    let h = host(interp);
    let path = new_group(
        h,
        CREATE_POWER_STATE_GROUP.name,
        args.positional[0].as_str(),
    )?;
    let name = h.scope.name_of(&path);
    commit_group(h, path);
    Ok(Value::from(name.as_str()))
}

/// Keeps a PST of `create_pst`.
pub(super) fn add_pst(h: &mut Host, path: HierPath, supplies: Vec<Ref>) {
    let (at, scope) = (h.cmd, h.scope.current.clone());
    h.states.psts.insert(
        path,
        Pst {
            supplies,
            states: BTreeSet::new(),
            rows: Vec::new(),
            at,
            scope,
        },
    );
}

/// Whether two rows of a PST can hold at the same time: every supply that both rows give has
/// the same state (a `*` gives none).
fn rows_overlap(a: &[Option<String>], b: &[Option<String>]) -> bool {
    a.iter().zip(b).all(|(x, y)| match (x, y) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    })
}

/// The first earlier row of `table` that `row` overlaps. The cost is the rows of the table
/// times its supplies, per row; a table is written by hand and has tens of rows.
pub(super) fn first_overlap<'a>(table: &'a Pst, row: &[Option<String>]) -> Option<&'a str> {
    table
        .rows
        .iter()
        .find(|(_, r)| rows_overlap(r, row))
        .map(|(n, _)| n.as_str())
}

/// At the end of the files: one record per PST, at the place of its `create_pst`, with its rows
/// in the order written.
pub(crate) fn record_psts(h: &mut Host) {
    #[allow(clippy::type_complexity, reason = "one use")]
    let tables: Vec<(HierPath, Where, HierPath, Vec<Ref>, Vec<LegacyPstState>)> = h
        .states
        .psts
        .iter()
        .map(|(p, t)| {
            let rows = t
                .rows
                .iter()
                .map(|(name, values)| LegacyPstState {
                    name: name.clone(),
                    values: values.clone(),
                })
                .collect();
            (p.clone(), t.at, t.scope.clone(), t.supplies.clone(), rows)
        })
        .collect();
    for (path, at, scope, supplies, states) in tables {
        h.cmd = at;
        let saved = std::mem::replace(&mut h.scope.current, scope.clone());
        h.record(CommandKind::LegacyPst(LegacyPst {
            name: Ref {
                path,
                handle: Vec::new(),
            },
            scope,
            supplies,
            states,
        }));
        h.scope.current = saved;
    }
}
