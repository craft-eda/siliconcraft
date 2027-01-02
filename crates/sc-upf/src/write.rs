//! The UPF writer: an [`Intent`] as a series of UPF commands (IEEE Std 1801-2018, 5.1).
//!
//! The file reads back to the same record: [`crate::read`] and [`crate::resolve()`] of the written
//! text give an [`Intent`] equal to the written one, except for what is provenance (below). The
//! forms are the current ones. The one legacy form is the power state table (`create_pst` and
//! `add_pst_state`), because no current form can hold it, and `add_port_state` for a supply
//! state with a `min` and a `max` voltage, which `add_supply_state` has no form for.
//!
//! The text is in a total order that does not depend on the thread count or the map order:
//! every command goes by the file and line of the command that made it, then by its kind, then
//! by its index in its list. A `set_scope` comes before a command whose scope differs from the
//! current one. Every name is a rooted name (a leading `/`), except where UPF takes only a
//! simple name (the name of a new object, written in its scope) or where a name written
//! without a path means something else (a function, a handle or a state name in an
//! expression, a retention elements list).
//!
//! Every field of [`Intent`] is read in [`write()`] by destructuring without `..`, so a new field
//! does not compile until it is written or listed as provenance here:
//!
//! - `files`, `loads`: where the commands came from. A written file has no `load_upf`; a file
//!   that a file loaded is written after the commands of the file that loaded it, because the
//!   record keeps no position of a `load_upf`.
//! - the file and line of every entry: the written file has its own.
//! - `implicit_supply` and the entries of `design_attrs` and `port_attrs` of source
//!   [`AttrSource::Design`]: they come from the design and its library, not from UPF.
//! - `candidates` of a strategy, and `roots`, `handles` and `strategies` of a domain: resolved
//!   from the commands and the design.
//! - an entry that a power model made when it was applied (`Placed::model` is set): applying the
//!   written `apply_power_model` makes it again.
//!
//! A record that the forms of UPF cannot express is [`Unwritable`] and writes nothing; nothing
//! is dropped silently.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use craft_core::hier_name::HierPath;

use crate::expr::{Edge, Expr, Literal, Name as ExprName, Rel};
use crate::intent::{
    AttrSource, AttrTarget, ConnClass, DesignAttr, Intent, IntentDomain, IntentStrategy, Place,
    Placed, PortAttr, PortSel,
};
use crate::model::{
    AlwaysOnCell, AppliesTo, ApplyPowerModel, Association, Boundary, CellDef, Clamp, ClampType,
    Connection, Correlation, Detail, DiodeClamp, DomainSupply, Element, ElementList, Endpoint,
    Equivalence, Implemented, IsolationCell, IsolationLocation, LegacyPst, Legality, Level,
    LevelShifterCell, Location, LogicConnection, LogicPort, MapPowerSwitch, MapRepeater,
    MapRetention, Members, NameFormat, NetState, NoEnable, Parameter, PartialOn, PinGroup, PortMap,
    PowerExpr, PowerModelDef, PowerStateGroup, PowerStates, PowerSwitch, PowerSwitchCell, Purpose,
    Real, Ref, Resolve, RetParam, Retention, RetentionCell, RetentionFilter, RetentionList, Rule,
    Sense, SetConnection, ShiftDirection, ShifterLocation, StateObject, StateTransitions,
    StateValue, SupplyNet, SupplyPort, SupplySet, SupplyStates, SwitchStateKind, SwitchType,
    Target, Trigger, UseInterfaceCell, Variation,
};

/// Why a record cannot be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unwritable {
    /// What the forms of UPF cannot express, in words.
    pub what: String,
}

impl std::fmt::Display for Unwritable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the power intent cannot be written as UPF: {}",
            self.what
        )
    }
}

impl std::error::Error for Unwritable {}

type R<T> = Result<T, Unwritable>;

fn no<T>(what: impl Into<String>) -> R<T> {
    Err(Unwritable { what: what.into() })
}

// ---- Tcl words --------------------------------------------------------------------------------

/// The Tcl word whose value is `s`: bare when it needs no quoting, else in braces, else with
/// backslashes.
fn word(s: &str) -> String {
    if s.is_empty() {
        return "{}".to_owned();
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "_./-+*:=@%^,~!&|<>?#".contains(c);
    if s.chars().all(plain) && !s.starts_with('#') {
        return s.to_owned();
    }
    if braceable(s) {
        return format!("{{{s}}}");
    }
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\\' | '{' | '}' | '[' | ']' | '$' | '"' | ';' | ' ' | '#' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// Whether `s` is the value of a braced word as it stands: balanced braces, no backslash
/// before a brace or a newline, no backslash at the end.
fn braceable(s: &str) -> bool {
    let mut depth = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.peek() {
                None | Some('{' | '}' | '\n') => return false,
                Some(_) => {
                    chars.next();
                }
            },
            '{' => depth += 1,
            '}' => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    depth == 0
}

/// A Tcl list of the items, each quoted as one element.
fn list<S: AsRef<str>>(items: &[S]) -> String {
    items
        .iter()
        .map(|i| word(i.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A segment of a name with the characters that the readers of names take apart escaped.
fn esc(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for c in seg.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
            out.push(c);
        } else {
            out.push('\\');
            out.push(c);
        }
    }
    out
}

/// The rooted name of a path: `/` for the design top instance, `/a/b` below it.
fn abs(p: &HierPath) -> String {
    let mut name = String::new();
    for s in p.segments() {
        craft_core::hier_name::push_join(&mut name);
        name.push_str(&esc(s));
    }
    craft_core::hier_name::rooted(&name)
}

/// The rooted name of the member `name` (already escaped) of the instance `p`: `/name` for the
/// design top instance, `/a/b/name` below it.
fn abs_member(p: &HierPath, name: &str) -> String {
    let mut out = abs(p);
    if !p.is_root() {
        craft_core::hier_name::push_join(&mut out);
    }
    out.push_str(name);
    out
}

/// The rooted name of a reference, with its handle.
fn rf(r: &Ref) -> String {
    let mut out = abs(&r.path);
    for h in &r.handle {
        out.push('.');
        out.push_str(&esc(h));
    }
    out
}

fn leaf(p: &HierPath) -> String {
    p.split_leaf()
        .map_or_else(String::new, |(_, l)| l.to_owned())
}

fn parent(p: &HierPath) -> HierPath {
    p.split_leaf().map_or_else(HierPath::root, |(s, _)| s)
}

fn num(r: Real) -> String {
    craft_core::float::fmt_f64(r.get())
}

fn paths(v: &[HierPath]) -> String {
    list(&v.iter().map(abs).collect::<Vec<_>>())
}

fn refs(v: &[Ref]) -> String {
    list(&v.iter().map(rf).collect::<Vec<_>>())
}

fn boolean(b: bool) -> &'static str {
    if b { "TRUE" } else { "FALSE" }
}

// ---- names of the values ----------------------------------------------------------------------

fn legality(l: Legality) -> &'static str {
    match l {
        Legality::Legal => "-legal",
        Legality::Illegal => "-illegal",
    }
}

fn trigger(t: Trigger) -> &'static str {
    match t {
        Trigger::High => "high",
        Trigger::Low => "low",
        Trigger::Posedge => "posedge",
        Trigger::Negedge => "negedge",
    }
}

fn clamp(c: &Clamp) -> String {
    match c {
        Clamp::Zero => "0".to_owned(),
        Clamp::One => "1".to_owned(),
        Clamp::Any => "any".to_owned(),
        Clamp::Z => "Z".to_owned(),
        Clamp::Latch => "latch".to_owned(),
        Clamp::Known => "known".to_owned(),
        Clamp::Value(v) => v.clone(),
    }
}

fn level(l: Level) -> &'static str {
    match l {
        Level::High => "high",
        Level::Low => "low",
    }
}

// ---- expressions ------------------------------------------------------------------------------

/// The text of an expression whose names are rooted against `scope`: a name written without a
/// path (the flag `simple`) is written as its last part and its handle, so `scope` has to be
/// the parent of its path.
fn expr(e: &Expr, scope: &HierPath) -> R<String> {
    Ok(match e {
        Expr::Not(x) => format!("!{}", atom(x, scope)?),
        Expr::BitNot(x) => format!("~{}", atom(x, scope)?),
        Expr::Rel(op, a, b) => {
            let right = match &**b {
                Expr::State { .. } if matches!(op, Rel::Eq | Rel::Ne) => expr(b, scope)?,
                Expr::State { .. } => return no("a braced state on the right of a relation"),
                _ => atom(b, scope)?,
            };
            format!("{} {} {right}", atom(a, scope)?, op.symbol())
        }
        Expr::BitAnd(v) => join(v, " & ", scope)?,
        Expr::BitXor(v) => join(v, " ^ ", scope)?,
        Expr::BitOr(v) => join(v, " | ", scope)?,
        Expr::And(v) => join(v, " && ", scope)?,
        Expr::Or(v) => join(v, " || ", scope)?,
        Expr::Name(n) => name(n, scope)?,
        Expr::Literal(l) => literal(l),
        Expr::Interval { signal, edges } => {
            let mut out = format!("interval({}", name(signal, scope)?);
            for e in edges {
                out.push(' ');
                out.push_str(match e {
                    Edge::Posedge => "posedge",
                    Edge::Negedge => "negedge",
                });
            }
            out.push(')');
            out
        }
        Expr::State { state, voltage } => match voltage {
            Some(v) => format!("{{{state} {}}}", num(*v)),
            None => format!("{{{state}}}"),
        },
    })
}

fn join(v: &[Expr], op: &str, scope: &HierPath) -> R<String> {
    let mut parts = Vec::with_capacity(v.len());
    for e in v {
        parts.push(atom(e, scope)?);
    }
    Ok(parts.join(op))
}

/// The expression as an operand: an operator expression goes in parentheses, so the text reads
/// back to the same tree whatever its shape.
fn atom(e: &Expr, scope: &HierPath) -> R<String> {
    match e {
        Expr::Name(_)
        | Expr::Literal(_)
        | Expr::Interval { .. }
        | Expr::Not(_)
        | Expr::BitNot(_)
        | Expr::State { .. } => expr(e, scope),
        _ => Ok(format!("({})", expr(e, scope)?)),
    }
}

fn name(n: &ExprName, scope: &HierPath) -> R<String> {
    let mut out = if n.simple {
        if parent(&n.target.path) != *scope || n.target.path.is_root() {
            return no(format!(
                "the name `{}` of an expression is written without a path, but its scope is not the scope of the command",
                rf(&n.target)
            ));
        }
        esc(&leaf(&n.target.path))
    } else {
        abs(&n.target.path)
    };
    for h in &n.target.handle {
        out.push('.');
        out.push_str(&esc(h));
    }
    for s in &n.selects {
        let _ = write!(out, "[{s}]");
    }
    Ok(out)
}

fn literal(l: &Literal) -> String {
    match l {
        Literal::Number(v) => num(*v),
        Literal::Time { value, unit } => format!("{}{}", num(*value), unit.name()),
        Literal::Based { size, base, digits } => match size {
            Some(s) => format!("{s}'{base}{digits}"),
            None => format!("'{base}{digits}"),
        },
        Literal::Char(c) => format!("'{c}'"),
    }
}

/// The parents of the paths of the names in `e` that are written without a path.
fn simple_parents(e: &Expr, out: &mut Vec<HierPath>) {
    e.names(&mut |n, _, _| {
        if n.simple {
            out.push(parent(&n.target.path));
        }
    });
}

// ---- the commands, with their places ----------------------------------------------------------

/// One command with the place that orders it.
struct Cmd {
    at: (u32, u32),
    rank: u8,
    /// Among commands of one place and kind: a composite domain after its subdomains.
    sub: u32,
    index: usize,
    scope: Option<HierPath>,
    text: String,
}

/// The kinds, in the order of commands that stand at one place. A command that needs another
/// object comes after it.
mod rank {
    pub const VERSION: u8 = 0;
    pub const FORMAT: u8 = 1;
    pub const DOMAIN: u8 = 2;
    pub const PORT: u8 = 3;
    pub const NET: u8 = 4;
    pub const SET: u8 = 5;
    pub const DOMAIN_UPDATE: u8 = 6;
    pub const ASSOCIATION: u8 = 7;
    pub const CONNECTION: u8 = 8;
    pub const LOGIC: u8 = 9;
    pub const MISC: u8 = 10;
    pub const GROUP: u8 = 11;
    pub const STATE: u8 = 12;
    pub const SWITCH: u8 = 13;
    pub const STRATEGY: u8 = 14;
    pub const MAP: u8 = 15;
    pub const CELL: u8 = 16;
    pub const MODEL: u8 = 17;
    pub const ATTR: u8 = 18;
}

fn at_of(p: Place) -> (u32, u32) {
    (p.file, p.line)
}

struct Writer {
    cmds: Vec<Cmd>,
    /// The first place of each supply set, by its name.
    sets_at: BTreeMap<Ref, (u32, u32)>,
}

impl Writer {
    fn push(&mut self, at: (u32, u32), rank: u8, scope: Option<&HierPath>, text: String) {
        let index = self.cmds.len();
        self.cmds.push(Cmd {
            at,
            rank,
            sub: 0,
            index,
            scope: scope.cloned(),
            text,
        });
    }

    /// The place a command that names `names` can stand at: its own, or after the latest set
    /// that it names.
    fn ready<'a>(&self, at: (u32, u32), names: impl IntoIterator<Item = &'a Ref>) -> (u32, u32) {
        names
            .into_iter()
            .filter_map(|r| self.sets_at.get(r).copied())
            .fold(at, std::cmp::max)
    }
}

/// The text of a UPF file for `intent`.
///
/// # Errors
/// [`Unwritable`] for a record that the forms of UPF cannot express.
pub fn write(intent: &Intent) -> R<String> {
    // Every field is named: a field that is added has to be written or listed as provenance.
    let Intent {
        top_module,
        files: _,
        versions,
        loads: _,
        domains,
        supply_ports,
        supply_nets,
        supply_sets,
        associations,
        net_connections,
        set_connections,
        equivalences,
        correlations,
        variations,
        supply_states,
        logic_ports,
        logic_nets,
        logic_connections,
        power_states,
        transitions,
        groups,
        psts,
        switches,
        switch_maps,
        strategies,
        retention_lists,
        partial_on,
        repeater_maps,
        retention_maps,
        interface_cells,
        name_format,
        cells,
        power_models,
        applications,
        parameters,
        design_attrs,
        port_attrs,
        implicit_supply: _,
    } = intent;
    let mut w = Writer {
        cmds: Vec::new(),
        sets_at: BTreeMap::new(),
    };
    // Entries that a power model made are made again by the application.
    #[allow(
        clippy::items_after_statements,
        reason = "the helper stands where it is used"
    )]
    fn own<T>(v: &[Placed<T>]) -> impl Iterator<Item = (usize, &Placed<T>)> {
        v.iter().enumerate().filter(|(_, p)| p.model.is_none())
    }
    // An entry of a model has to come from an application that is in the record.
    let applied: std::collections::BTreeSet<&str> =
        applications.iter().map(|a| a.item.model.as_str()).collect();
    macro_rules! orphans {
        ($($l:ident),*) => {$(
            for p in $l.iter() {
                if let Some(m) = &p.model
                    && !applied.contains(m.as_str())
                {
                    return no(format!(
                        "an entry of the power model `{m}` whose application did not finish (a Tcl error the file caught)"
                    ));
                }
            }
        )*};
    }
    orphans!(
        versions,
        supply_ports,
        supply_nets,
        supply_sets,
        associations,
        net_connections,
        set_connections,
        equivalences,
        correlations,
        variations,
        supply_states,
        logic_ports,
        logic_nets,
        logic_connections,
        power_states,
        transitions,
        groups,
        psts,
        switches,
        switch_maps,
        retention_lists,
        repeater_maps,
        retention_maps,
        interface_cells,
        cells,
        power_models,
        parameters
    );
    for (_, s) in own(supply_sets) {
        if s.item.name.handle.is_empty() {
            w.sets_at.entry(s.item.name.clone()).or_insert(at_of(s.at));
        }
    }

    for (_, p) in own(versions) {
        w.push(
            at_of(p.at),
            rank::VERSION,
            None,
            format!("upf_version {}", word(&p.item)),
        );
    }
    if let Some(t) = name_format_text(name_format) {
        w.push((0, 0), rank::FORMAT, None, t);
    }
    if let Some(p) = partial_on {
        let v = match p {
            PartialOn::Off => "OFF",
            PartialOn::FullOn => "FULL_ON",
        };
        w.push(
            (0, 0),
            rank::FORMAT,
            None,
            format!("set_partial_on_translation {v}"),
        );
    }
    if let Some(m) = model_with_unmarked_entries(power_models) {
        return no(format!(
            "the power model `{m}` runs a strategy or attribute command, whose entries carry no mark of the model"
        ));
    }
    let by_model = model_domains(applications, power_models);
    for d in domains {
        if by_model.contains(&(parent(&d.domain.name), leaf(&d.domain.name))) {
            continue;
        }
        let first = w.cmds.len();
        domain(&mut w, d)?;
        let depth = domain_depth(&d.domain, domains, 0);
        for c in &mut w.cmds[first..] {
            c.sub = depth;
        }
    }
    for (_, p) in own(supply_ports) {
        let c = port_text(&p.item);
        w.push(at_of(p.at), rank::PORT, Some(&p.scope), c);
    }
    for (_, p) in own(supply_nets) {
        let c = net_text(&p.item);
        w.push(at_of(p.at), rank::NET, Some(&p.scope), c);
    }
    for (_, p) in own(supply_sets) {
        let c = set_text(&p.item);
        w.push(at_of(p.at), rank::SET, Some(&p.scope), c);
    }
    for (_, p) in own(associations) {
        let c = association_text(&p.item);
        w.push(at_of(p.at), rank::ASSOCIATION, Some(&p.scope), c);
    }
    for (_, p) in own(net_connections) {
        let c = connection_text(&p.item.class, &p.item.connection)?;
        w.push(at_of(p.at), rank::CONNECTION, Some(&p.scope), c);
    }
    for (_, p) in own(set_connections) {
        let c = set_connection_text(&p.item.connection);
        w.push(at_of(p.at), rank::CONNECTION, Some(&p.scope), c);
    }
    for (_, p) in own(equivalences) {
        let c = equivalence_text(&p.item);
        w.push(at_of(p.at), rank::MISC, Some(&p.scope), c);
    }
    for (_, p) in own(correlations) {
        let c = correlation_text(&p.item);
        w.push(at_of(p.at), rank::MISC, Some(&p.scope), c);
    }
    for (_, p) in own(variations) {
        let c = variation_text(&p.item);
        w.push(at_of(p.at), rank::MISC, Some(&p.scope), c);
    }
    for (_, p) in own(supply_states) {
        let c = supply_states_text(&p.item)?;
        w.push(at_of(p.at), rank::STATE, Some(&p.scope), c);
    }
    for (_, p) in own(logic_ports) {
        let c = logic_port_text(&p.item);
        w.push(at_of(p.at), rank::LOGIC, Some(&p.scope), c);
    }
    for (_, p) in own(logic_nets) {
        w.push(
            at_of(p.at),
            rank::LOGIC,
            Some(&p.scope),
            format!("create_logic_net {}", word(&p.item)),
        );
    }
    for (_, p) in own(logic_connections) {
        let c = logic_connection_text(&p.item, &p.scope);
        w.push(at_of(p.at), rank::LOGIC, Some(&p.scope), c);
    }
    for (_, p) in own(groups) {
        let c = group_text(&p.item);
        w.push(at_of(p.at), rank::GROUP, Some(&p.scope), c);
    }
    for (_, p) in own(psts) {
        for (k, c) in pst_text(&p.item).into_iter().enumerate() {
            let _ = k;
            w.push(at_of(p.at), rank::GROUP, Some(&p.item.scope), c);
        }
    }
    for (_, p) in own(power_states) {
        let c = power_states_text(&p.item, &p.scope)?;
        w.push(at_of(p.at), rank::STATE, Some(&p.scope), c);
    }
    // A legacy `describe_state_transition` may update from another scope; `add_state_transition`
    // needs the scope of the first command for the object.
    let mut first_scope: BTreeMap<(StateObject, &Ref), &HierPath> = BTreeMap::new();
    for (_, p) in own(transitions) {
        if !p.item.update {
            first_scope
                .entry((p.item.kind, &p.item.object))
                .or_insert(&p.scope);
        }
    }
    for (_, p) in own(transitions) {
        let c = transitions_text(&p.item);
        let scope = first_scope
            .get(&(p.item.kind, &p.item.object))
            .copied()
            .unwrap_or(&p.scope);
        w.push(at_of(p.at), rank::STATE, Some(scope), c);
    }
    for (_, p) in own(switches) {
        let c = switch_text(&p.item)?;
        w.push(at_of(p.at), rank::SWITCH, Some(&p.scope), c);
    }
    for (_, p) in own(switch_maps) {
        let c = switch_map_text(&p.item);
        w.push(at_of(p.at), rank::SWITCH, Some(&p.scope), c);
    }
    for (_, p) in own(retention_lists) {
        let c = retention_list_text(&p.item, &p.scope)?;
        w.push(at_of(p.at), rank::STRATEGY, Some(&p.scope), c);
    }
    for s in strategies {
        strategy(&mut w, s)?;
    }
    for (_, p) in own(repeater_maps) {
        let c = repeater_map_text(&p.item, &p.scope)?;
        w.push(at_of(p.at), rank::MAP, Some(&p.scope), c);
    }
    for (_, p) in own(retention_maps) {
        let c = retention_map_text(&p.item, &p.scope)?;
        w.push(at_of(p.at), rank::MAP, Some(&p.scope), c);
    }
    for (_, p) in own(interface_cells) {
        let c = interface_cell_text(&p.item, &p.scope)?;
        w.push(at_of(p.at), rank::MAP, Some(&p.scope), c);
    }
    for (_, p) in own(cells) {
        let c = cell_text(&p.item, &p.scope)?;
        w.push(at_of(p.at), rank::CELL, Some(&p.scope), c);
    }
    for (_, p) in own(power_models) {
        let c = power_model_text(&p.item);
        w.push(at_of(p.at), rank::MODEL, Some(&p.scope), c);
    }
    for (_, p) in own(parameters) {
        let c = parameter_text(&p.item);
        w.push(at_of(p.at), rank::MODEL, Some(&p.scope), c);
    }
    for (_, p) in own(applications) {
        let c = application_text(&p.item);
        w.push(at_of(p.at), rank::MODEL, Some(&p.scope), c);
    }
    for a in design_attrs {
        if let Some(c) = design_attr_text(a) {
            let at = a.at.map_or((0, 0), at_of);
            w.push(at, rank::ATTR, None, c);
        }
    }
    for a in port_attrs {
        if let Some(c) = port_attr_text(a)? {
            let at = a.at.map_or((0, 0), at_of);
            // The supply attributes of a port come with `-elements {.}` or simple port names.
            let here = match &a.target {
                AttrTarget::Instance(p) if is_scoped_attr(&a.name) => Some(p.clone()),
                _ => None,
            };
            w.push(at, rank::ATTR, here.as_ref(), c);
        }
    }

    w.cmds.sort_by_key(|a| (a.at, a.rank, a.sub, a.index));
    let mut out = format!("# Power intent of the module {top_module}.\n");
    let mut scope = HierPath::root();
    for c in &w.cmds {
        if let Some(s) = &c.scope
            && *s != scope
        {
            let _ = writeln!(out, "set_scope {}", word(&abs(s)));
            scope = s.clone();
        }
        out.push_str(&c.text);
        out.push('\n');
    }
    Ok(out)
}

/// The domains that power models made when they were applied, as (scope, name): the body of
/// the model creates a domain of that name, and the model was applied to the scope. One pass
/// over the bodies and the applications.
fn model_domains(
    applications: &[Placed<ApplyPowerModel>],
    models: &[Placed<PowerModelDef>],
) -> std::collections::BTreeSet<(HierPath, String)> {
    let mut out = std::collections::BTreeSet::new();
    for m in models {
        let words: Vec<&str> = m
            .item
            .body
            .split(|c: char| c.is_whitespace() || c == '{' || c == '}')
            .filter(|w| !w.is_empty())
            .collect();
        let made: Vec<&str> = words
            .windows(2)
            .filter(|w| w[0] == "create_power_domain" || w[0] == "create_composite_domain")
            .map(|w| w[1])
            .collect();
        if made.is_empty() {
            continue;
        }
        for a in applications.iter().filter(|a| a.item.model == m.item.name) {
            for inst in &a.item.instances {
                for n in &made {
                    out.insert((inst.clone(), (*n).to_owned()));
                }
            }
        }
    }
    out
}

/// A power model body with a command whose entries carry no mark of the model: the written
/// application would make them again.
fn model_with_unmarked_entries(models: &[Placed<PowerModelDef>]) -> Option<&str> {
    const UNMARKED: [&str; 6] = [
        "set_isolation",
        "set_level_shifter",
        "set_repeater",
        "set_retention",
        "set_design_attributes",
        "set_port_attributes",
    ];
    models
        .iter()
        .find(|m| {
            m.item
                .body
                .split(|c: char| c.is_whitespace() || c == '{' || c == '}')
                .any(|w| UNMARKED.contains(&w))
        })
        .map(|m| m.item.name.as_str())
}

/// The depth of a domain in the tree of composite domains: a composite domain is one deeper than
/// its deepest subdomain, so a subdomain is written first.
fn domain_depth(d: &crate::model::Domain, all: &[IntentDomain], level: u32) -> u32 {
    if level > 64 {
        return level;
    }
    d.subdomains
        .iter()
        .flatten()
        .filter_map(|s| all.iter().find(|x| x.domain.name == *s))
        .map(|s| 1 + domain_depth(&s.domain, all, level + 1))
        .max()
        .unwrap_or(0)
}

// ---- supplies ---------------------------------------------------------------------------------

fn port_text(p: &SupplyPort) -> String {
    let mut c = format!("create_supply_port {}", word(&p.name));
    if let Some(d) = &p.domain {
        let _ = write!(c, " -domain {}", word(&rf(d)));
    }
    if let Some(d) = p.direction {
        let _ = write!(c, " -direction {}", d.name());
    }
    c
}

fn net_text(n: &SupplyNet) -> String {
    let mut c = format!("create_supply_net {}", word(&n.name));
    if let Some(d) = &n.domain {
        let _ = write!(c, " -domain {}", word(&rf(d)));
    }
    if n.reuse {
        c.push_str(" -reuse");
    }
    if let Some(r) = &n.resolve {
        let _ = write!(
            c,
            " -resolve {}",
            word(match r {
                Resolve::Function(f) => f,
                other => other.name(),
            })
        );
    }
    c
}

fn set_text(s: &SupplySet) -> String {
    // A set is named by its simple name in its scope; a handle by its rooted name.
    let name = if s.name.handle.is_empty() {
        leaf(&s.name.path)
    } else {
        rf(&s.name)
    };
    let mut c = format!("create_supply_set {}", word(&name));
    if s.update {
        c.push_str(" -update");
    }
    for (f, n) in &s.functions {
        let _ = write!(
            c,
            " -function {}",
            word(&list(&[f.name().to_owned(), rf(n)]))
        );
    }
    c
}

fn association_text(a: &Association) -> String {
    let mut c = format!("associate_supply_set {}", word(&refs(&a.sets)));
    if let Some(h) = &a.handle {
        let _ = write!(c, " -handle {}", word(&rf(h)));
    }
    c
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the class is read with the connection"
)]
fn connection_text(class: &ConnClass, x: &Connection) -> R<String> {
    let mut c = format!("connect_supply_net {}", word(&rf(&x.net)));
    if !x.ports.is_empty() {
        let _ = write!(c, " -ports {}", word(&paths(&x.ports)));
        if x.elements.is_some()
            || x.cells.is_some()
            || x.domain.is_some()
            || !x.pg_types.is_empty()
            || x.vct.is_none() && !matches!(class, ConnClass::Part | ConnClass::Port)
        {
            // `-ports` excludes the other options; a record that has both is not from a command.
            if x.elements.is_some()
                || x.cells.is_some()
                || x.domain.is_some()
                || !x.pg_types.is_empty()
            {
                return no("a supply net connection with `-ports` and another selection");
            }
        }
    } else if !x.pg_types.is_empty() {
        let _ = write!(c, " -pg_type {}", word(&list(&x.pg_types)));
    }
    if let Some(e) = &x.elements {
        let _ = write!(c, " -elements {}", word(&paths(e)));
    }
    if let Some(cells) = &x.cells {
        let _ = write!(c, " -cells {}", word(&list(cells)));
    }
    if let Some(d) = &x.domain {
        let _ = write!(c, " -domain {}", word(&rf(d)));
    }
    if let Some(v) = &x.vct {
        let _ = write!(c, " -vct {}", word(v));
    }
    Ok(c)
}

fn set_connection_text(x: &SetConnection) -> String {
    let mut c = format!("connect_supply_set {}", word(&rf(&x.set)));
    for (f, pg) in &x.connect {
        let _ = write!(
            c,
            " -connect {}",
            word(&list(&[f.name().to_owned(), list(pg)]))
        );
    }
    if let Some(e) = &x.elements {
        let _ = write!(c, " -elements {}", word(&paths(e)));
    }
    if let Some(e) = &x.exclude_elements {
        let _ = write!(c, " -exclude_elements {}", word(&paths(e)));
    }
    if let Some(t) = x.transitive {
        let _ = write!(c, " -transitive {}", boolean(t));
    }
    c
}

fn members(m: Members) -> &'static str {
    match m {
        Members::Nets => "-nets",
        Members::Sets => "-sets",
    }
}

fn equivalence_text(e: &Equivalence) -> String {
    let mut c = String::from("set_equivalent");
    if e.function_only {
        c.push_str(" -function_only");
    }
    if let Some(i) = e.interchangeable {
        let _ = write!(c, " -interchangeable {}", boolean(i));
    }
    let _ = write!(c, " {} {}", members(e.members), word(&refs(&e.names)));
    c
}

fn correlation_text(x: &Correlation) -> String {
    let groups: Vec<String> = x.groups.iter().map(|g| refs(g)).collect();
    format!(
        "set_correlated {} {}",
        members(x.members),
        word(&list(&groups))
    )
}

fn variation_text(v: &Variation) -> String {
    format!(
        "set_variation -supply {} -range {}",
        word(&refs(&v.supplies)),
        word(&list(&[num(v.low), num(v.high)]))
    )
}

fn supply_states_text(s: &SupplyStates) -> R<String> {
    let legacy = s.states.iter().any(|x| {
        matches!(
            x.value,
            StateValue::On { min, max, .. } if min.is_some() || max.is_some()
        )
    });
    let mut c = format!(
        "{} {}",
        if legacy {
            "add_port_state"
        } else {
            "add_supply_state"
        },
        word(&rf(&s.object))
    );
    for st in &s.states {
        let value: Vec<String> = match st.value {
            StateValue::Off => vec!["off".to_owned()],
            StateValue::On {
                net_state,
                nom,
                min,
                max,
            } => {
                if legacy {
                    if net_state.is_some() {
                        return no(
                            "a supply state with a net state and a minimum or maximum voltage",
                        );
                    }
                    match (min, nom, max) {
                        (Some(lo), None, Some(hi)) => vec![num(lo), num(hi)],
                        (Some(lo), Some(n), Some(hi)) => vec![num(lo), num(n), num(hi)],
                        (None, Some(n), None) => vec![num(n)],
                        _ => {
                            return no(
                                "a supply state with only one of the minimum and maximum voltages",
                            );
                        }
                    }
                } else {
                    match (net_state, nom) {
                        (Some(ns), Some(n)) => vec![net_state_name(ns).to_owned(), num(n)],
                        (None, Some(n)) => vec![num(n)],
                        _ => return no("a supply state with no voltage"),
                    }
                }
            }
        };
        let _ = write!(
            c,
            " -state {}",
            word(&list(&[st.name.clone(), list(&value)]))
        );
    }
    Ok(c)
}

fn net_state_name(n: NetState) -> &'static str {
    n.name()
}

// ---- domains ----------------------------------------------------------------------------------

fn domain_supply(s: &DomainSupply) -> String {
    match &s.set {
        Some(r) => word(&list(&[s.handle.clone(), rf(r)])),
        None => word(&list(std::slice::from_ref(&s.handle))),
    }
}

fn domain(w: &mut Writer, d: &IntentDomain) -> R<()> {
    let d = &d.domain;
    let at = d.at;
    let scope = parent(&d.name);
    let name = word(&leaf(&d.name));
    let composite_only = d.composite && d.subdomains.is_none();
    let mut c = if composite_only {
        if d.atomic
            || d.elements.is_some()
            || d.exclude.is_some()
            || d.available.is_some()
            || d.boundary.is_some()
            || !d.func_types.is_empty()
        {
            return no(
                "a composite domain with `-subdomains` absent and options of a power domain",
            );
        }
        format!("create_composite_domain {name}")
    } else {
        if !d.composite && d.subdomains.is_some() {
            return no("a power domain with subdomains");
        }
        let mut c = format!("create_power_domain {name}");
        if d.atomic {
            c.push_str(" -atomic");
        }
        c
    };
    if let Some(e) = &d.elements {
        let _ = write!(c, " -elements {}", word(&paths(e)));
    }
    if let Some(e) = &d.subdomains {
        let _ = write!(c, " -subdomains {}", word(&paths(e)));
    }
    if let Some(e) = &d.exclude {
        let _ = write!(c, " -exclude_elements {}", word(&paths(e)));
    }
    // A supply set that a later command makes is given by an update that follows the set.
    let mut late: Vec<(&DomainSupply, (u32, u32))> = Vec::new();
    for s in &d.supplies {
        let later = s
            .set
            .as_ref()
            .and_then(|r| w.sets_at.get(r).copied())
            .filter(|p| *p >= at);
        match later {
            Some(p) => late.push((s, p)),
            None => {
                let _ = write!(c, " -supply {}", domain_supply(s));
            }
        }
    }
    if let Some(a) = &d.available {
        let _ = write!(c, " -available_supplies {}", word(&refs(a)));
        if let Some(b) = &d.boundary {
            let _ = write!(c, " -boundary_supplies {}", word(&refs(b)));
        }
    } else if d.boundary.is_some() {
        return no("a domain with `-boundary_supplies` and no `-available_supplies`");
    }
    for f in &d.func_types {
        let _ = write!(
            c,
            " -define_func_type {}",
            word(&list(&[f.function.name().to_owned(), list(&f.pg_types)]))
        );
    }
    w.push(at, rank::DOMAIN, Some(&scope), c);
    for (s, p) in late {
        let cmd = if composite_only {
            "create_composite_domain"
        } else {
            "create_power_domain"
        };
        w.push(
            p,
            rank::DOMAIN_UPDATE,
            Some(&scope),
            format!("{cmd} {name} -update -supply {}", domain_supply(s)),
        );
    }
    Ok(())
}

// ---- logic ------------------------------------------------------------------------------------

fn logic_port_text(p: &LogicPort) -> String {
    let mut c = format!("create_logic_port {}", word(&p.name));
    if let Some(d) = p.direction {
        let _ = write!(c, " -direction {}", d.name());
    }
    c
}

fn logic_connection_text(x: &LogicConnection, _scope: &HierPath) -> String {
    let ports: Vec<String> = x
        .ports
        .iter()
        .map(|p| {
            if p.of_scope {
                esc(&p.pin)
            } else {
                abs_member(&p.instance, &esc(&p.pin))
            }
        })
        .collect();
    let mut c = format!(
        "connect_logic_net {} -ports {}",
        word(&leaf(&x.net)),
        word(&list(&ports))
    );
    if x.reconnect {
        c.push_str(" -reconnect");
    }
    c
}

// ---- states -----------------------------------------------------------------------------------

fn group_text(g: &PowerStateGroup) -> String {
    format!("create_power_state_group {}", word(&leaf(&g.name.path)))
}

/// `create_pst` and `add_pst_state`: the legacy form is the only one that holds a table.
fn pst_text(t: &LegacyPst) -> Vec<String> {
    let name = word(&leaf(&t.name.path));
    let mut out = vec![format!(
        "create_pst {name} -supplies {}",
        word(&refs(&t.supplies))
    )];
    for s in &t.states {
        let values: Vec<String> = s
            .values
            .iter()
            .map(|v| v.clone().unwrap_or_else(|| "*".to_owned()))
            .collect();
        out.push(format!(
            "add_pst_state {} -pst {name} -state {}",
            word(&s.name),
            word(&list(&values))
        ));
    }
    out
}

fn object_flag(k: StateObject) -> &'static str {
    k.option()
}

fn power_expr(p: &PowerExpr) -> String {
    match p {
        PowerExpr::Literal {
            static_value,
            dynamic_value,
        } => list(&[static_value.clone(), dynamic_value.clone()]),
        PowerExpr::Function { name, params } => {
            if params.is_empty() {
                list(std::slice::from_ref(name))
            } else {
                list(&[name.clone(), list(params)])
            }
        }
    }
}

fn power_states_text(s: &PowerStates, scope: &HierPath) -> R<String> {
    let mut c = format!(
        "add_power_state {} {}",
        object_flag(s.kind),
        word(&rf(&s.object))
    );
    if s.update {
        c.push_str(" -update");
    }
    for st in &s.states {
        let mut inner = vec![st.name.clone()];
        if let Some(e) = &st.logic {
            inner.push("-logic_expr".to_owned());
            inner.push(expr(e, scope)?);
        }
        if let Some(e) = &st.supply {
            inner.push("-supply_expr".to_owned());
            inner.push(expr(e, scope)?);
        }
        if let Some(p) = &st.power {
            inner.push("-power_expr".to_owned());
            inner.push(power_expr(p));
        }
        if let Some(sim) = st.simstate {
            inner.push("-simstate".to_owned());
            inner.push(sim.name().to_owned());
        }
        if let Some(l) = st.legality {
            inner.push(legality(l).to_owned());
        }
        let _ = write!(c, " -state {}", word(&list(&inner)));
    }
    if s.complete {
        c.push_str(" -complete");
    }
    Ok(c)
}

fn transitions_text(s: &StateTransitions) -> String {
    let mut c = format!(
        "add_state_transition {} {}",
        object_flag(s.kind),
        word(&rf(&s.object))
    );
    if s.update {
        c.push_str(" -update");
    }
    for t in &s.transitions {
        let mut inner = vec![t.name.clone()];
        if let Some(f) = &t.from {
            inner.push("-from".to_owned());
            inner.push(list(f));
        }
        if let Some(f) = &t.to {
            inner.push("-to".to_owned());
            inner.push(list(f));
        }
        if !t.paired.is_empty() {
            inner.push("-paired".to_owned());
            let pairs: Vec<String> = t
                .paired
                .iter()
                .map(|(a, b)| list(&[a.clone(), b.clone()]))
                .collect();
            inner.push(list(&pairs));
        }
        if let Some(l) = t.legality {
            inner.push(legality(l).to_owned());
        }
        let _ = write!(c, " -transition {}", word(&list(&inner)));
    }
    if s.complete {
        c.push_str(" -complete");
    }
    c
}

// ---- switches ---------------------------------------------------------------------------------

fn switch_text(s: &PowerSwitch) -> R<String> {
    let mut c = format!("create_power_switch {}", word(&leaf(&s.name)));
    let mut instances: Vec<String> = s.instances.iter().map(abs).collect();
    instances.extend(std::iter::repeat_n(String::new(), s.removed_instances));
    if s.update {
        let _ = write!(c, " -update -instances {}", word(&list(&instances)));
        return Ok(c);
    }
    if let Some(g) = s.grain {
        let _ = write!(c, " -switch_type {}", g.name());
    }
    let port = |p: &str, net: Option<String>| -> String {
        match net {
            Some(n) => word(&list(&[p.to_owned(), n])),
            None => word(&list(&[p.to_owned()])),
        }
    };
    if let Some(o) = &s.output {
        let _ = write!(
            c,
            " -output_supply_port {}",
            port(&o.port, o.net.as_ref().map(rf))
        );
    }
    for i in &s.inputs {
        let _ = write!(
            c,
            " -input_supply_port {}",
            port(&i.port, i.net.as_ref().map(rf))
        );
    }
    for k in &s.controls {
        let _ = write!(
            c,
            " -control_port {}",
            port(&k.port, k.net.as_ref().map(abs))
        );
    }
    for st in &s.states {
        let e = expr(&st.expr, &s.name)?;
        let (opt, items) = match st.kind {
            SwitchStateKind::On => {
                let Some(input) = &st.input else {
                    return no("an on state of a switch with no input supply port");
                };
                ("-on_state", vec![st.name.clone(), input.clone(), e])
            }
            SwitchStateKind::OnPartial => {
                let Some(input) = &st.input else {
                    return no("a partial on state of a switch with no input supply port");
                };
                ("-on_partial_state", vec![st.name.clone(), input.clone(), e])
            }
            SwitchStateKind::Off => ("-off_state", vec![st.name.clone(), e]),
            SwitchStateKind::Error => ("-error_state", vec![st.name.clone(), e]),
        };
        let _ = write!(c, " {opt} {}", word(&list(&items)));
    }
    if let Some(r) = &s.supply_set {
        let _ = write!(c, " -supply_set {}", word(&rf(r)));
    }
    for a in &s.acks {
        let mut items = vec![a.port.clone(), a.net.as_ref().map_or_else(String::new, abs)];
        if let Some(e) = &a.expr {
            items.push(expr(e, &s.name)?);
        }
        let _ = write!(c, " -ack_port {}", word(&list(&items)));
    }
    for (p, d) in &s.ack_delays {
        let _ = write!(c, " -ack_delay {}", word(&list(&[p.clone(), d.clone()])));
    }
    if let Some(d) = &s.domain {
        let _ = write!(c, " -domain {}", word(&abs(d)));
    }
    if !instances.is_empty() {
        let _ = write!(c, " -instances {}", word(&list(&instances)));
    }
    Ok(c)
}

fn pairs(v: &[(String, String)]) -> String {
    let items: Vec<String> = v
        .iter()
        .map(|(a, b)| list(&[a.clone(), b.clone()]))
        .collect();
    list(&items)
}

fn switch_map_text(m: &MapPowerSwitch) -> String {
    let mut c = format!(
        "map_power_switch {} -lib_cells {}",
        word(&paths(&m.switches)),
        word(&list(&m.lib_cells))
    );
    if let Some(p) = &m.port_map {
        let _ = write!(c, " -port_map {}", word(&pairs(p)));
    }
    c
}

// ---- strategies -------------------------------------------------------------------------------

fn name_format_text(n: &NameFormat) -> Option<String> {
    let NameFormat {
        isolation_prefix,
        isolation_suffix,
        level_shift_prefix,
        level_shift_suffix,
        implicit_supply_suffix,
        implicit_logic_prefix,
        implicit_logic_suffix,
    } = n;
    let mut c = String::from("name_format");
    let mut any = false;
    for (opt, v) in [
        ("-isolation_prefix", isolation_prefix),
        ("-isolation_suffix", isolation_suffix),
        ("-level_shift_prefix", level_shift_prefix),
        ("-level_shift_suffix", level_shift_suffix),
        ("-implicit_supply_suffix", implicit_supply_suffix),
        ("-implicit_logic_prefix", implicit_logic_prefix),
        ("-implicit_logic_suffix", implicit_logic_suffix),
    ] {
        if let Some(v) = v {
            any = true;
            let _ = write!(c, " {opt} {}", word(v));
        }
    }
    any.then_some(c)
}

fn target(t: &Target) -> String {
    format!("{}{}", abs(&t.path), t.part.as_deref().unwrap_or(""))
}

/// An element: a rooted name, or the bare name of an elements list of the scope.
fn element(e: &Element, scope: &HierPath) -> R<String> {
    if e.class == crate::model::Granularity::List {
        if e.target.part.is_some() || parent(&e.target.path) != *scope {
            return no("an elements list that is not in the scope of the command");
        }
        return Ok(esc(&leaf(&e.target.path)));
    }
    Ok(target(&e.target))
}

fn elements(l: &ElementList, scope: &HierPath) -> R<Option<String>> {
    match l {
        None => Ok(None),
        Some(v) => {
            let mut items = Vec::with_capacity(v.len());
            for e in v {
                items.push(element(e, scope)?);
            }
            Ok(Some(word(&list(&items))))
        }
    }
}

fn endpoint(e: &Endpoint) -> String {
    match e {
        Endpoint::Domain(p) => abs(p),
        Endpoint::Supply(r) => rf(r),
    }
}

fn list_scope(l: &ElementList, hints: &mut Vec<HierPath>) {
    for e in l.iter().flatten() {
        if e.class == crate::model::Granularity::List {
            hints.push(parent(&e.target.path));
        }
    }
}

/// The scope a strategy is written in: the one that its bare names need, if any.
fn strategy_scope(s: &crate::model::Strategy) -> R<Option<HierPath>> {
    let mut hints: Vec<HierPath> = Vec::new();
    list_scope(&s.elements, &mut hints);
    list_scope(&s.exclude, &mut hints);
    if let Detail::Retention(r) = &s.detail {
        for e in [
            &r.save_condition,
            &r.restore_condition,
            &r.retention_condition,
        ]
        .into_iter()
        .flatten()
        {
            simple_parents(e, &mut hints);
        }
    }
    match hints.split_first() {
        None => Ok(None),
        Some((first, rest)) => {
            if rest.iter().any(|h| h != first) {
                return no("a strategy whose bare names need two scopes");
            }
            Ok(Some(first.clone()))
        }
    }
}

fn strategy(w: &mut Writer, s: &IntentStrategy) -> R<()> {
    let s = &s.strategy;
    let scope = strategy_scope(s)?;
    let here = scope.clone().unwrap_or_default();
    let mut c = format!(
        "{} {} -domain {}",
        s.kind.command(),
        word(&leaf(&s.name)),
        word(&abs(&s.domain))
    );
    if let Some(e) = elements(&s.elements, &here)? {
        let _ = write!(c, " -elements {e}");
    }
    if let Some(e) = elements(&s.exclude, &here)? {
        let _ = write!(c, " -exclude_elements {e}");
    }
    if let Some(e) = &s.source {
        let _ = write!(c, " -source {}", word(&endpoint(e)));
    }
    if let Some(e) = &s.sink {
        let _ = write!(c, " -sink {}", word(&endpoint(e)));
    }
    if let Some(b) = s.diff_supply_only {
        let _ = write!(c, " -diff_supply_only {}", boolean(b));
    }
    if let Some(b) = s.use_functional_equivalence {
        let _ = write!(c, " -use_functional_equivalence {}", boolean(b));
    }
    if let Some(a) = s.applies_to {
        let _ = write!(
            c,
            " -applies_to {}",
            match a {
                AppliesTo::Inputs => "inputs",
                AppliesTo::Outputs => "outputs",
                AppliesTo::Both => "both",
            }
        );
    }
    if let Some(b) = s.applies_to_boundary {
        let _ = write!(
            c,
            " -applies_to_boundary {}",
            match b {
                Boundary::Lower => "lower",
                Boundary::Upper => "upper",
                Boundary::Both => "both",
            }
        );
    }
    for (opt, v) in [
        ("-applies_to_clamp", &s.applies_to_clamp),
        ("-applies_to_sink_off_clamp", &s.applies_to_sink_off_clamp),
        (
            "-applies_to_source_off_clamp",
            &s.applies_to_source_off_clamp,
        ),
    ] {
        if let Some(v) = v {
            let _ = write!(c, " {opt} {}", word(&clamp(v)));
        }
    }
    if let Some(l) = s.location {
        let _ = write!(
            c,
            " -location {}",
            match l {
                Location::SelfDomain => "self",
                Location::Other => "other",
                Location::Parent => "parent",
                Location::Fanout => "fanout",
            }
        );
    }
    if let Some(p) = &s.name_prefix {
        let _ = write!(c, " -name_prefix {}", word(p));
    }
    if let Some(p) = &s.name_suffix {
        let _ = write!(c, " -name_suffix {}", word(p));
    }
    if !s.instances.is_empty() {
        let pairs: Vec<String> = s
            .instances
            .iter()
            .map(|i: &Implemented| {
                let mut items = vec![i.instance.as_ref().map_or_else(String::new, abs)];
                if let Some(t) = &i.target {
                    items.push(target(t));
                }
                list(&items)
            })
            .collect();
        let _ = write!(c, " -instance {}", word(&list(&pairs)));
    }
    let mut deps: Vec<&Ref> = Vec::new();
    for e in [&s.source, &s.sink].into_iter().flatten() {
        if let Endpoint::Supply(r) = e {
            deps.push(r);
        }
    }
    match &s.detail {
        Detail::Isolation(i) => {
            if i.no_isolation {
                c.push_str(" -no_isolation");
            }
            if i.force_isolation {
                c.push_str(" -force_isolation");
            }
            if let Some(v) = &i.clamp_value {
                let items: Vec<String> = v.iter().map(clamp).collect();
                let _ = write!(c, " -clamp_value {}", word(&list(&items)));
            }
            if let Some(v) = &i.isolation_signal {
                let items: Vec<String> = v.iter().map(target).collect();
                let _ = write!(c, " -isolation_signal {}", word(&list(&items)));
            }
            if let Some(v) = &i.isolation_sense {
                let items: Vec<&str> = v
                    .iter()
                    .map(|x| match x {
                        Sense::High => "high",
                        Sense::Low => "low",
                    })
                    .collect();
                let _ = write!(c, " -isolation_sense {}", word(&list(&items)));
            }
            if let Some(v) = &i.isolation_supply {
                let _ = write!(c, " -isolation_supply {}", word(&refs(v)));
                deps.extend(v.iter());
            }
        }
        Detail::LevelShifter(l) => {
            if let Some(r) = l.rule {
                let _ = write!(
                    c,
                    " -rule {}",
                    match r {
                        Rule::LowToHigh => "low_to_high",
                        Rule::HighToLow => "high_to_low",
                        Rule::Both => "both",
                    }
                );
            }
            if let Some(t) = l.threshold {
                let _ = write!(c, " -threshold {}", num(t));
            }
            if l.no_shift {
                c.push_str(" -no_shift");
            }
            if l.force_shift {
                c.push_str(" -force_shift");
            }
            for (opt, v) in [
                ("-input_supply", &l.input_supply),
                ("-output_supply", &l.output_supply),
                ("-internal_supply", &l.internal_supply),
            ] {
                if let Some(v) = v {
                    let _ = write!(c, " {opt} {}", word(&rf(v)));
                    deps.push(v);
                }
            }
        }
        Detail::Repeater(r) => {
            if let Some(v) = &r.repeater_supply {
                let _ = write!(c, " -repeater_supply {}", word(&rf(v)));
                deps.push(v);
            }
        }
        Detail::Retention(r) => retention_options(&mut c, r, &here, &mut deps)?,
    }
    let at = w.ready(s.at, deps);
    w.push(at, rank::STRATEGY, scope.as_ref(), c);
    Ok(())
}

fn retention_options<'a>(
    c: &mut String,
    r: &'a Retention,
    scope: &HierPath,
    deps: &mut Vec<&'a Ref>,
) -> R<()> {
    if let Some(v) = &r.retention_supply {
        let _ = write!(c, " -retention_supply {}", word(&rf(v)));
        deps.push(v);
    }
    if r.no_retention {
        c.push_str(" -no_retention");
    }
    for (opt, v) in [
        ("-save_signal", &r.save_signal),
        ("-restore_signal", &r.restore_signal),
    ] {
        if let Some((t, l)) = v {
            let _ = write!(
                c,
                " {opt} {}",
                word(&list(&[target(t), trigger(*l).to_owned()]))
            );
        }
    }
    for (opt, v) in [
        ("-save_condition", &r.save_condition),
        ("-restore_condition", &r.restore_condition),
        ("-retention_condition", &r.retention_condition),
    ] {
        if let Some(e) = v {
            let _ = write!(c, " {opt} {}", word(&expr(e, scope)?));
        }
    }
    if r.use_retention_as_primary {
        c.push_str(" -use_retention_as_primary");
    }
    if let Some(p) = &r.parameters {
        let items: Vec<&str> = p
            .iter()
            .map(|x| match x {
                RetParam::RetSupCor => "RET_SUP_COR",
                RetParam::NoRetSupCor => "NO_RET_SUP_COR",
                RetParam::SavResCor => "SAV_RES_COR",
                RetParam::NoSavResCor => "NO_SAV_RES_COR",
            })
            .collect();
        let _ = write!(c, " -parameters {}", word(&list(&items)));
    }
    Ok(())
}

fn retention_list_text(l: &RetentionList, scope: &HierPath) -> R<String> {
    let mut items = Vec::with_capacity(l.elements.len());
    for e in &l.elements {
        items.push(element(e, scope)?);
    }
    let mut c = format!(
        "set_retention_elements {} -elements {}",
        word(&leaf(&l.name)),
        word(&list(&items))
    );
    if let Some(f) = l.applies_to {
        let _ = write!(
            c,
            " -applies_to {}",
            match f {
                RetentionFilter::Required => "required",
                RetentionFilter::Optional => "optional",
                RetentionFilter::NotRequired => "not_required",
                RetentionFilter::NotOptional => "not_optional",
            }
        );
    }
    if let Some(e) = elements(&l.exclude, scope)? {
        let _ = write!(c, " -exclude_elements {e}");
    }
    if let Some(p) = l.purpose {
        let _ = write!(
            c,
            " -retention_purpose {}",
            match p {
                Purpose::Required => "required",
                Purpose::Optional => "optional",
            }
        );
    }
    if let Some(t) = l.transitive {
        let _ = write!(c, " -transitive {}", boolean(t));
    }
    Ok(c)
}

fn port_map(m: &[PortMap]) -> String {
    let items: Vec<String> = m
        .iter()
        .map(|p| list(&[p.port.clone(), p.net_ref.clone()]))
        .collect();
    list(&items)
}

fn strategy_names(v: &[HierPath]) -> Vec<String> {
    v.iter().map(leaf).collect()
}

fn repeater_map_text(m: &MapRepeater, scope: &HierPath) -> R<String> {
    let mut c = format!(
        "map_repeater_cell {} -domain {}",
        word(&leaf(&m.strategy)),
        word(&abs(&m.domain))
    );
    if let Some(e) = elements(&m.elements, scope)? {
        let _ = write!(c, " -elements {e}");
    }
    if let Some(e) = elements(&m.exclude, scope)? {
        let _ = write!(c, " -exclude_elements {e}");
    }
    if let Some(l) = &m.lib_cells {
        let _ = write!(c, " -lib_cells {}", word(&list(l)));
    }
    Ok(c)
}

fn retention_map_text(m: &MapRetention, scope: &HierPath) -> R<String> {
    let mut c = format!(
        "map_retention_cell {} -domain {}",
        word(&list(&strategy_names(&m.strategies))),
        word(&abs(&m.domain))
    );
    if let Some(e) = elements(&m.elements, scope)? {
        let _ = write!(c, " -elements {e}");
    }
    if let Some(e) = elements(&m.exclude, scope)? {
        let _ = write!(c, " -exclude_elements {e}");
    }
    if let Some(l) = &m.lib_cells {
        let _ = write!(c, " -lib_cells {}", word(&list(l)));
    }
    if let Some(t) = &m.lib_cell_type {
        let _ = write!(c, " -lib_cell_type {}", word(t));
    }
    if let Some(n) = &m.lib_model_name {
        let _ = write!(c, " -lib_model_name {}", word(n));
    }
    if let Some(p) = &m.port_map {
        let _ = write!(c, " -port_map {}", word(&port_map(p)));
    }
    Ok(c)
}

fn interface_cell_text(m: &UseInterfaceCell, scope: &HierPath) -> R<String> {
    let mut c = format!(
        "use_interface_cell {} -strategy {} -domain {} -lib_cells {}",
        word(&m.name),
        word(&list(&strategy_names(&m.strategies))),
        word(&abs(&m.domain)),
        word(&list(&m.lib_cells))
    );
    if let Some(p) = &m.port_map {
        let _ = write!(c, " -port_map {}", word(&port_map(p)));
    }
    if let Some(e) = elements(&m.elements, scope)? {
        let _ = write!(c, " -elements {e}");
    }
    if let Some(e) = elements(&m.exclude, scope)? {
        let _ = write!(c, " -exclude_elements {e}");
    }
    if let Some(v) = &m.applies_to_clamp {
        let _ = write!(c, " -applies_to_clamp {}", word(&clamp(v)));
    }
    if let Some(v) = &m.update_any {
        let _ = write!(c, " -update_any {}", word(&clamp(v)));
    }
    if m.force_function {
        c.push_str(" -force_function");
    }
    if let Some(v) = &m.inverter_supply_set {
        let _ = write!(c, " -inverter_supply_set {}", word(&refs(v)));
    }
    Ok(c)
}

// ---- cells ------------------------------------------------------------------------------------

fn pin_groups(g: &[PinGroup]) -> String {
    let items: Vec<String> = g
        .iter()
        .map(|p| {
            let mut v = vec![p.input.clone(), p.output.clone()];
            if let Some(e) = &p.enable {
                v.push(e.clone());
            }
            list(&v)
        })
        .collect();
    list(&items)
}

fn ranges(r: &[(Real, Real)]) -> String {
    let items: Vec<String> = r.iter().map(|(a, b)| list(&[num(*a), num(*b)])).collect();
    list(&items)
}

#[allow(clippy::ref_option, reason = "the field is `&Option<T>` at the call")]
fn opt_word(c: &mut String, opt: &str, v: &Option<String>) {
    if let Some(v) = v {
        let _ = write!(c, " {opt} {}", word(v));
    }
}

#[allow(clippy::ref_option, reason = "the field is `&Option<T>` at the call")]
fn opt_list(c: &mut String, opt: &str, v: &Option<Vec<String>>) {
    if let Some(v) = v {
        let _ = write!(c, " {opt} {}", word(&list(v)));
    }
}

fn cell_text(def: &CellDef, scope: &HierPath) -> R<String> {
    Ok(match def {
        CellDef::AlwaysOn(a) => always_on(a, scope)?,
        CellDef::DiodeClamp(d) => diode(d),
        CellDef::Isolation(i) => isolation_cell(i),
        CellDef::LevelShifter(l) => level_shifter_cell(l, scope)?,
        CellDef::PowerSwitch(p) => power_switch_cell(p, scope)?,
        CellDef::Retention(r) => retention_cell(r, scope)?,
    })
}

fn always_on(a: &AlwaysOnCell, scope: &HierPath) -> R<String> {
    let mut c = format!(
        "define_always_on_cell -cells {} -power {} -ground {}",
        word(&list(&a.cells)),
        word(&a.power),
        word(&a.ground)
    );
    opt_word(&mut c, "-power_switchable", &a.power_switchable);
    opt_word(&mut c, "-ground_switchable", &a.ground_switchable);
    if let Some(p) = &a.isolated_pins {
        let items: Vec<String> = p.iter().map(|l| list(l)).collect();
        let _ = write!(c, " -isolated_pins {}", word(&list(&items)));
    }
    if let Some(e) = &a.enable {
        let mut items = Vec::with_capacity(e.len());
        for x in e {
            items.push(match x {
                Some(x) => expr(x, scope)?,
                None => String::new(),
            });
        }
        let _ = write!(c, " -enable {}", word(&list(&items)));
    }
    Ok(c)
}

fn diode(d: &DiodeClamp) -> String {
    let mut c = format!(
        "define_diode_clamp -cells {} -data_pins {}",
        word(&list(&d.cells)),
        word(&list(&d.data_pins))
    );
    if let Some(t) = d.clamp_type {
        let _ = write!(
            c,
            " -type {}",
            match t {
                ClampType::Power => "power",
                ClampType::Ground => "ground",
                ClampType::Both => "both",
            }
        );
    }
    opt_word(&mut c, "-power", &d.power);
    opt_word(&mut c, "-ground", &d.ground);
    c
}

fn isolation_cell(i: &IsolationCell) -> String {
    let mut c = format!("define_isolation_cell -cells {}", word(&list(&i.cells)));
    opt_word(&mut c, "-power", &i.power);
    opt_word(&mut c, "-ground", &i.ground);
    opt_word(&mut c, "-enable", &i.enable);
    if let Some(l) = i.clamp_cell {
        let _ = write!(c, " -clamp_cell {}", level(l));
    }
    if let Some(g) = &i.pin_groups {
        let _ = write!(c, " -pin_groups {}", word(&pin_groups(g)));
    }
    if let Some(n) = i.no_enable {
        let _ = write!(
            c,
            " -no_enable {}",
            match n {
                NoEnable::High => "high",
                NoEnable::Low => "low",
                NoEnable::Hold => "hold",
            }
        );
    }
    opt_list(&mut c, "-always_on_pins", &i.always_on_pins);
    opt_list(&mut c, "-aux_enables", &i.aux_enables);
    opt_word(&mut c, "-power_switchable", &i.power_switchable);
    opt_word(&mut c, "-ground_switchable", &i.ground_switchable);
    if let Some(l) = i.valid_location {
        let _ = write!(
            c,
            " -valid_location {}",
            match l {
                IsolationLocation::Source => "source",
                IsolationLocation::Sink => "sink",
                IsolationLocation::On => "on",
                IsolationLocation::Off => "off",
                IsolationLocation::Any => "any",
            }
        );
    }
    if i.non_dedicated {
        c.push_str(" -non_dedicated");
    }
    c
}

fn level_shifter_cell(l: &LevelShifterCell, scope: &HierPath) -> R<String> {
    let mut c = format!("define_level_shifter_cell -cells {}", word(&list(&l.cells)));
    for (opt, v) in [
        ("-input_voltage_range", &l.input_voltage_range),
        ("-output_voltage_range", &l.output_voltage_range),
        ("-ground_input_voltage_range", &l.ground_input_voltage_range),
        (
            "-ground_output_voltage_range",
            &l.ground_output_voltage_range,
        ),
    ] {
        if let Some(r) = v {
            let _ = write!(c, " {opt} {}", word(&ranges(r)));
        }
    }
    if let Some(d) = l.direction {
        let _ = write!(
            c,
            " -direction {}",
            match d {
                ShiftDirection::LowToHigh => "low_to_high",
                ShiftDirection::HighToLow => "high_to_low",
                ShiftDirection::Both => "both",
            }
        );
    }
    opt_word(&mut c, "-input_power_pin", &l.input_power_pin);
    opt_word(&mut c, "-output_power_pin", &l.output_power_pin);
    opt_word(&mut c, "-input_ground_pin", &l.input_ground_pin);
    opt_word(&mut c, "-output_ground_pin", &l.output_ground_pin);
    opt_word(&mut c, "-ground", &l.ground);
    opt_word(&mut c, "-power", &l.power);
    opt_word(&mut c, "-enable", &l.enable);
    if let Some(g) = &l.pin_groups {
        let _ = write!(c, " -pin_groups {}", word(&pin_groups(g)));
    }
    if let Some(v) = l.valid_location {
        let _ = write!(
            c,
            " -valid_location {}",
            match v {
                ShifterLocation::Source => "source",
                ShifterLocation::Sink => "sink",
                ShifterLocation::Either => "either",
                ShifterLocation::Any => "any",
            }
        );
    }
    if let Some(e) = &l.bypass_enable {
        let _ = write!(c, " -bypass_enable {}", word(&expr(e, scope)?));
    }
    if let Some(n) = l.multi_stage {
        let _ = write!(c, " -multi_stage {n}");
    }
    Ok(c)
}

fn power_switch_cell(p: &PowerSwitchCell, scope: &HierPath) -> R<String> {
    let mut c = format!(
        "define_power_switch_cell -cells {} -type {} -stage_1_enable {}",
        word(&list(&p.cells)),
        match p.switch_type {
            SwitchType::Footer => "footer",
            SwitchType::Header => "header",
        },
        word(&expr(&p.stage_1_enable, scope)?)
    );
    if let Some(e) = &p.stage_1_output {
        let _ = write!(c, " -stage_1_output {}", word(&expr(e, scope)?));
    }
    opt_word(&mut c, "-power_switchable", &p.power_switchable);
    opt_word(&mut c, "-power", &p.power);
    opt_word(&mut c, "-ground_switchable", &p.ground_switchable);
    opt_word(&mut c, "-ground", &p.ground);
    if let Some(e) = &p.stage_2_enable {
        let _ = write!(c, " -stage_2_enable {}", word(&expr(e, scope)?));
    }
    if let Some(e) = &p.stage_2_output {
        let _ = write!(c, " -stage_2_output {}", word(&expr(e, scope)?));
    }
    opt_list(&mut c, "-always_on_pins", &p.always_on_pins);
    opt_word(&mut c, "-gate_bias_pin", &p.gate_bias_pin);
    Ok(c)
}

fn retention_cell(r: &RetentionCell, scope: &HierPath) -> R<String> {
    let mut c = format!(
        "define_retention_cell -cells {} -power {} -ground {}",
        word(&list(&r.cells)),
        word(&r.power),
        word(&r.ground)
    );
    opt_word(&mut c, "-cell_type", &r.cell_type);
    opt_list(&mut c, "-always_on_pins", &r.always_on_pins);
    for (opt, v) in [
        ("-restore_function", &r.restore_function),
        ("-save_function", &r.save_function),
    ] {
        if let Some((pin, t)) = v {
            let _ = write!(
                c,
                " {opt} {}",
                word(&list(&[pin.clone(), trigger(*t).to_owned()]))
            );
        }
    }
    for (opt, v) in [
        ("-restore_check", &r.restore_check),
        ("-save_check", &r.save_check),
        ("-retention_check", &r.retention_check),
    ] {
        if let Some(e) = v {
            let _ = write!(c, " {opt} {}", word(&expr(e, scope)?));
        }
    }
    opt_list(&mut c, "-hold_check", &r.hold_check);
    opt_list(&mut c, "-always_on_components", &r.always_on_components);
    opt_word(&mut c, "-power_switchable", &r.power_switchable);
    opt_word(&mut c, "-ground_switchable", &r.ground_switchable);
    Ok(c)
}

// ---- power models -----------------------------------------------------------------------------

fn power_model_text(m: &PowerModelDef) -> String {
    let mut c = format!("define_power_model {}", word(&m.name));
    if !m.for_models.is_empty() {
        let _ = write!(c, " -for {}", word(&list(&m.for_models)));
    }
    let _ = write!(c, " {}", word(&m.body));
    c
}

fn parameter_text(p: &Parameter) -> String {
    let mut c = format!("add_parameter {}", word(&p.name));
    if let Some(t) = p.param_type {
        let _ = write!(c, " -type {}", t.name());
    }
    let _ = write!(c, " -default {}", word(&p.default));
    if let Some(d) = &p.description {
        let _ = write!(c, " -description {}", word(d));
    }
    c
}

fn application_text(a: &ApplyPowerModel) -> String {
    let mut c = format!("apply_power_model {}", word(&a.model));
    if a.elements_given {
        let _ = write!(c, " -elements {}", word(&paths(&a.instances)));
    }
    if !a.supply_map.is_empty() {
        let _ = write!(c, " -supply_map {}", word(&pairs(&a.supply_map)));
    }
    if !a.port_map.is_empty() {
        let _ = write!(c, " -port_map {}", word(&pairs(&a.port_map)));
    }
    if !a.parameters.is_empty() {
        let _ = write!(c, " -parameters {}", word(&pairs(&a.parameters)));
    }
    c
}

// ---- attributes -------------------------------------------------------------------------------

fn design_attr_text(a: &DesignAttr) -> Option<String> {
    if a.source != AttrSource::Upf {
        return None;
    }
    let target = match &a.target {
        AttrTarget::Instance(p) => format!("-elements {}", word(&list(&[abs(p)]))),
        AttrTarget::Model(m) => format!("-models {}", word(&list(std::slice::from_ref(m)))),
    };
    Some(format!(
        "set_design_attributes {target} -attribute {}",
        word(&list(&[a.name.clone(), a.value.clone()]))
    ))
}

fn is_scoped_attr(name: &str) -> bool {
    name == "UPF_driver_supply" || name == "UPF_receiver_supply"
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "one of several writers with the same signature"
)]
fn port_attr_text(a: &PortAttr) -> R<Option<String>> {
    if a.source != AttrSource::Upf {
        return Ok(None);
    }
    let mut c = String::from("set_port_attributes");
    match (&a.target, &a.ports) {
        (AttrTarget::Instance(_), PortSel::All) if is_scoped_attr(&a.name) => {
            c.push_str(" -elements .");
            if !a.except.is_empty() {
                let ex: Vec<String> = a.except.iter().map(|p| esc(p)).collect();
                let _ = write!(c, " -exclude_ports {}", word(&list(&ex)));
            }
        }
        (AttrTarget::Instance(_), PortSel::Named { port, part }) if is_scoped_attr(&a.name) => {
            let _ = write!(
                c,
                " -ports {}",
                word(&list(&[format!(
                    "{}{}",
                    esc(port),
                    part.as_deref().unwrap_or("")
                )]))
            );
        }
        (AttrTarget::Model(m), PortSel::All) => {
            let _ = write!(c, " -model {}", word(m));
            if !a.except.is_empty() {
                let _ = write!(c, " -exclude_ports {}", word(&list(&a.except)));
            }
        }
        (AttrTarget::Model(m), PortSel::Named { port, part }) => {
            let _ = write!(
                c,
                " -model {} -ports {}",
                word(m),
                word(&list(&[format!("{port}{}", part.as_deref().unwrap_or(""))]))
            );
        }
        (AttrTarget::Instance(i), PortSel::All) => {
            let _ = write!(c, " -elements {}", word(&list(&[abs(i)])));
            if !a.except.is_empty() {
                let ex: Vec<String> = a.except.iter().map(|p| abs_member(i, &esc(p))).collect();
                let _ = write!(c, " -exclude_ports {}", word(&list(&ex)));
            }
        }
        (AttrTarget::Instance(i), PortSel::Named { port, part }) => {
            let _ = write!(
                c,
                " -ports {}",
                word(&list(&[abs_member(
                    i,
                    &format!("{}{}", esc(port), part.as_deref().unwrap_or("")),
                )]))
            );
        }
    }
    if let Some(d) = &a.dirs {
        let names: Vec<&str> = d.iter().map(|x| x.name()).collect();
        let _ = write!(c, " -applies_to {}", word(&list(&names)));
    }
    let _ = write!(
        c,
        " -attribute {}",
        word(&list(&[a.name.clone(), a.value.clone()]))
    );
    Ok(Some(c))
}
