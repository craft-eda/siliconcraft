//! The query commands of 11.1: `upf_query_object_properties`, `upf_query_object_type`,
//! `upf_object_in_class`, `upf_query_object_pathname` and `query_upf`.
//!
//! The queries read the model as it is when they run: the commands before them, nothing the
//! file does later, and none of the checks that run after the files. The first query starts
//! phase 5 (11.1.1): from then on only `set_scope`, `find_objects`, `load_upf` and the queries
//! run (`parse` checks it). A handle is the name of an object with the design top module as its
//! first part (`/top/inst/PD`), a supply set handle or a strategy as `PD.name`, and a power
//! model as `/name`. The information model has more classes and properties than the file can
//! make from the commands this reader keeps: the classes and properties below are the ones it
//! can answer.

use std::collections::BTreeSet;

use craft_core::hier_name::{Form, HierPath};
use craft_tclcore::{Exception, MoltResult, Value};

use crate::cmd::strategy::shown;
use crate::cmd::supply::bad_value;
use crate::cmd::{Opt, Spec, parse};
use crate::codes::{UPF0034, UPF0035, UPF0050, UPF0051, UPF0141, UPF0142, UPF0143};
use crate::find::{Leaf, Mode, Query, Types};
use crate::interp::{Host, I, host};
use crate::load::{check_scope, name_error};
use crate::model::{CommandKind, Direction, Domain, StrategyKind, domains, strategies};
use crate::scope::Scope;

/// The commands that run in phase 5 (11.1.1), besides the queries.
pub(crate) const PHASE5: &[&str] = &[
    "set_scope",
    "find_objects",
    "load_upf",
    "load_upf_protected",
    "bind_checker",
    "upf_query_object_properties",
    "upf_query_object_type",
    "upf_object_in_class",
    "upf_query_object_pathname",
    "query_upf",
];

/// Every class of the information model (10.6), for the check of `-class`.
const CLASSES: &[&str] = &[
    "upfAckPortT",
    "upfAttributeT",
    "upfBaseHdlT",
    "upfBaseNamedT",
    "upfBaseRelationshipT",
    "upfBaseT",
    "upfBaseUpfT",
    "upfBoundaryStrategyT",
    "upfCellT",
    "upfCompositeDomainT",
    "upfDesignT",
    "upfExpressionT",
    "upfExtentClassT",
    "upfExtentT",
    "upfHdlDeclT",
    "upfHdlMultiBitSliceT",
    "upfHdlNetBitT",
    "upfHdlNetClassT",
    "upfHdlNetMultiBitT",
    "upfHdlPortBitT",
    "upfHdlPortClassT",
    "upfHdlPortMultiBitT",
    "upfHdlScopeT",
    "upfIsolationStrategyT",
    "upfLevelShifterStrategyT",
    "upfLogicNetT",
    "upfLogicPortT",
    "upfNamedRefT",
    "upfNetClassT",
    "upfNetworkClassT",
    "upfPortClassT",
    "upfPowerDomainT",
    "upfPowerModelT",
    "upfPowerStateGroupT",
    "upfPowerStateT",
    "upfPowerStateTableT",
    "upfPowerStateTransitionT",
    "upfPowerSwitchStateT",
    "upfPowerSwitchT",
    "upfPstStateT",
    "upfRepeaterStrategyT",
    "upfRetentionStrategyT",
    "upfSignalSenseT",
    "upfStateClassT",
    "upfStrategyT",
    "upfSupplyNetT",
    "upfSupplyPortStateT",
    "upfSupplyPortT",
    "upfSupplySetT",
    "upfSupplyTypeT",
];

/// The classes an object of class `class` is a member of (10.6).
fn membership(class: &str) -> &'static [&'static str] {
    match class {
        "upfPowerDomainT" => &[
            "upfPowerDomainT",
            "upfExtentClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfCompositeDomainT" => &[
            "upfCompositeDomainT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfIsolationStrategyT" => &[
            "upfIsolationStrategyT",
            "upfBoundaryStrategyT",
            "upfStrategyT",
            "upfExtentClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfLevelShifterStrategyT" => &[
            "upfLevelShifterStrategyT",
            "upfBoundaryStrategyT",
            "upfStrategyT",
            "upfExtentClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfRepeaterStrategyT" => &[
            "upfRepeaterStrategyT",
            "upfBoundaryStrategyT",
            "upfStrategyT",
            "upfExtentClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfRetentionStrategyT" => &[
            "upfRetentionStrategyT",
            "upfStrategyT",
            "upfExtentClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfSupplySetT" => &["upfSupplySetT", "upfBaseUpfT", "upfBaseNamedT", "upfBaseT"],
        "upfNamedRefT" => &["upfNamedRefT", "upfBaseUpfT", "upfBaseNamedT", "upfBaseT"],
        "upfSupplyNetT" => &[
            "upfSupplyNetT",
            "upfNetClassT",
            "upfNetworkClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfSupplyPortT" => &[
            "upfSupplyPortT",
            "upfPortClassT",
            "upfNetworkClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfLogicNetT" => &[
            "upfLogicNetT",
            "upfNetClassT",
            "upfNetworkClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfLogicPortT" => &[
            "upfLogicPortT",
            "upfPortClassT",
            "upfNetworkClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfPowerSwitchT" => &[
            "upfPowerSwitchT",
            "upfExtentClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfPowerStateGroupT" => &[
            "upfPowerStateGroupT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        "upfPowerModelT" => &[
            "upfPowerModelT",
            "upfExtentClassT",
            "upfBaseUpfT",
            "upfBaseNamedT",
            "upfBaseT",
        ],
        _ => &["upfHdlScopeT", "upfBaseHdlT", "upfBaseNamedT", "upfBaseT"],
    }
}

/// The value of a property.
enum Prop {
    Str(String),
    Int(u32),
    List(Vec<String>),
}

impl Prop {
    fn value(&self) -> Value {
        match self {
            Prop::Str(s) => Value::from(s.as_str()),
            Prop::Int(i) => Value::from(i64::from(*i)),
            Prop::List(l) => Value::from(
                l.iter()
                    .map(|s| Value::from(s.as_str()))
                    .collect::<Vec<_>>(),
            ),
        }
    }
}

/// An object of the model built so far.
struct Found {
    class: &'static str,
    path: HierPath,
    handle: Vec<String>,
    props: Vec<(&'static str, Prop)>,
}

/// The text of the handle of `path` with `handle` parts: the design top module first.
fn handle_text(top: &str, path: &HierPath, handle: &[String]) -> String {
    let mut out = craft_core::hier_name::rooted(top);
    if !path.is_root() {
        craft_core::hier_name::push_join(&mut out);
        out.push_str(path.as_flat());
    }
    for h in handle {
        out.push('.');
        out.push_str(h);
    }
    out
}

fn strategy_class(k: StrategyKind) -> &'static str {
    match k {
        StrategyKind::Isolation => "upfIsolationStrategyT",
        StrategyKind::LevelShifter => "upfLevelShifterStrategyT",
        StrategyKind::Repeater => "upfRepeaterStrategyT",
        StrategyKind::Retention => "upfRetentionStrategyT",
    }
}

fn leaf_name(path: &HierPath) -> String {
    path.split_leaf()
        .map_or_else(String::new, |(_, l)| l.to_owned())
}

/// The properties every UPF object has: name, parent, file, line and creation scope.
fn common(
    h: &Host,
    path: &HierPath,
    handle: &[String],
    at: Option<(u32, u32)>,
    scope: Option<&HierPath>,
) -> Vec<(&'static str, Prop)> {
    let top = h.view.top_module();
    let mut out = vec![(
        "upf_name",
        Prop::Str(handle.last().cloned().unwrap_or_else(|| leaf_name(path))),
    )];
    let parent = if handle.is_empty() {
        path.split_leaf().map(|(p, _)| handle_text(top, &p, &[]))
    } else {
        Some(handle_text(top, path, &handle[..handle.len() - 1]))
    };
    if let Some(p) = parent {
        out.push(("upf_parent", Prop::Str(p)));
    }
    if let Some((file, line)) = at {
        let name = h
            .model
            .files
            .get(file as usize)
            .map_or_else(String::new, |p| p.display().to_string());
        out.push(("upf_file", Prop::Str(name)));
        out.push(("upf_line", Prop::Int(line)));
    }
    if let Some(s) = scope {
        out.push(("upf_creation_scope", Prop::Str(handle_text(top, s, &[]))));
    }
    out
}

/// The object a handle names, as the model has it now.
#[allow(clippy::too_many_lines)]
fn lookup(h: &mut Host, text: &str) -> Result<Found, Exception> {
    let top = h.view.top_module().to_owned();
    let bad = |h: &mut Host, why: &str| {
        let msg = format!("the handle `{text}` {why} (11.1)");
        h.raise(UPF0141, &msg)
    };
    let (base, hint) = match text.split_once('@') {
        Some((b, c)) => (b, Some(c)),
        None => (text, None),
    };
    if !craft_core::hier_name::starts_with_sep(base) {
        return Err(bad(h, "does not start with `/`"));
    }
    let found = lookup_base(h, base, &top);
    let Some(f) = found else {
        return Err(bad(h, "is not an object of the model built so far"));
    };
    if let Some(c) = hint
        && c != f.class
    {
        return Err(bad(h, "names no object of that class"));
    }
    Ok(f)
}

#[allow(clippy::too_many_lines)]
fn lookup_base(h: &Host, base: &str, top: &str) -> Option<Found> {
    // A power model: `/name`.
    let single = &base[1..];
    if !(craft_core::hier_name::has_sep(single) || single.contains('.')) && single != top {
        let cmds = &h.model.commands;
        for rec in cmds {
            if let CommandKind::DefinePowerModel(d) = &rec.kind
                && d.name == single
            {
                let mut props = common(h, &HierPath::root(), &[], Some((rec.file, rec.line)), None);
                props.retain(|(k, _)| matches!(*k, "upf_file" | "upf_line"));
                props.insert(0, ("upf_name", Prop::Str(d.name.clone())));
                props.push((
                    "upf_for_models",
                    Prop::List(d.models().iter().map(|m| (*m).to_owned()).collect()),
                ));
                return Some(Found {
                    class: "upfPowerModelT",
                    path: HierPath::root(),
                    handle: Vec::new(),
                    props,
                });
            }
        }
        return None;
    }
    let (path, handle) = if base == format!("/{top}") {
        (HierPath::root(), Vec::new())
    } else {
        let rel = base.strip_prefix(&format!("/{top}"))?;
        if !craft_core::hier_name::starts_with_sep(rel) {
            return None;
        }
        let r = crate::cmd::supply::ref_in(&Scope::root(top), rel).ok()?;
        (r.path, r.handle)
    };
    let ds = domains(&h.model);
    let cmds = &h.model.commands;
    let made = |scope: &HierPath, name: &str, domain: Option<&crate::model::Ref>| {
        let base = domain
            .and_then(|d| d.path.split_leaf().map(|(p, _)| p))
            .unwrap_or_else(|| scope.clone());
        craft_core::hier_name::seg(name).ok().map(|l| base.join(l))
    };
    if handle.is_empty() {
        for rec in cmds {
            let at = Some((rec.file, rec.line));
            let class: Option<&'static str> = match &rec.kind {
                CommandKind::CreateDomain(c) if c.name == path => {
                    let d = ds.iter().find(|d| d.name == path);
                    Some(if d.is_some_and(|d| d.composite) {
                        "upfCompositeDomainT"
                    } else {
                        "upfPowerDomainT"
                    })
                }
                CommandKind::CreateSupplyPort(p)
                    if made(&rec.scope, &p.name, p.domain.as_ref()).as_ref() == Some(&path) =>
                {
                    Some("upfSupplyPortT")
                }
                CommandKind::CreateSupplyNet(n)
                    if made(&rec.scope, &n.name, n.domain.as_ref()).as_ref() == Some(&path) =>
                {
                    Some("upfSupplyNetT")
                }
                CommandKind::CreateSupplySet(s)
                    if s.name.handle.is_empty() && s.name.path == path && !s.update =>
                {
                    Some("upfSupplySetT")
                }
                CommandKind::CreateLogicPort(p)
                    if made(&rec.scope, &p.name, None).as_ref() == Some(&path) =>
                {
                    Some("upfLogicPortT")
                }
                CommandKind::CreateLogicNet { name }
                    if made(&rec.scope, name, None).as_ref() == Some(&path) =>
                {
                    Some("upfLogicNetT")
                }
                CommandKind::CreatePowerSwitch(s) if s.name == path && !s.update => {
                    Some("upfPowerSwitchT")
                }
                CommandKind::CreatePowerStateGroup(g) if g.name.path == path => {
                    Some("upfPowerStateGroupT")
                }
                _ => None,
            };
            let Some(class) = class else { continue };
            let mut props = common(h, &path, &[], at, Some(&rec.scope));
            if class == "upfPowerDomainT"
                && let Some(d) = ds.iter().find(|d| d.name == path)
            {
                domain_props(h, top, d, &mut props);
            }
            return Some(Found {
                class,
                path,
                handle,
                props,
            });
        }
        // An instance of the design: a scope or a leaf cell instance.
        let is_instance = path.is_root()
            || h.view.scope(&path).is_some()
            || path.split_leaf().is_some_and(|(p, l)| {
                h.view.scope(&p).is_some_and(|s| {
                    h.view
                        .objects(s, crate::view::ObjectKind::Instance)
                        .binary_search_by(|n| n.as_ref().cmp(l))
                        .is_ok()
                })
            });
        if is_instance {
            let mut props = common(h, &path, &[], None, None);
            // The name and the parent of a scope whose name has several segments.
            if let Some((parent, name)) = h.view.split_name(&path) {
                for (k, v) in &mut props {
                    match *k {
                        "upf_name" => *v = Prop::Str(name.to_owned()),
                        "upf_parent" => *v = Prop::Str(handle_text(top, &parent, &[])),
                        _ => {}
                    }
                }
            }
            if path.is_root() {
                props.retain(|(k, _)| *k != "upf_parent");
                props[0] = ("upf_name", Prop::Str(top.to_owned()));
            }
            let pds: Vec<String> = ds
                .iter()
                .filter(|d| d.name.split_leaf().is_some_and(|(p, _)| p == path))
                .map(|d| handle_text(top, &d.name, &[]))
                .collect();
            props.push(("upf_power_domains", Prop::List(pds)));
            return Some(Found {
                class: "upfHdlScopeT",
                path,
                handle,
                props,
            });
        }
        return None;
    }
    // A handle: `PD.primary`, `PD.strategy`, `SS.power`.
    if handle.len() != 1 {
        return None;
    }
    let part = &handle[0];
    if let Some(d) = ds.iter().find(|d| d.name == path) {
        let at = cmds
            .iter()
            .find(|r| matches!(&r.kind, CommandKind::CreateDomain(c) if c.name == path));
        let at_pos = at.map(|r| (r.file, r.line));
        let scope = at.map(|r| r.scope.clone());
        if part == "primary" || d.supplies.iter().any(|s| s.handle == *part) {
            return Some(Found {
                class: "upfSupplySetT",
                props: common(h, &path, &handle, at_pos, scope.as_ref()),
                path,
                handle,
            });
        }
        for s in strategies(&h.model) {
            if s.domain == path && s.name.as_flat() == part {
                return Some(Found {
                    class: strategy_class(s.kind),
                    props: common(h, &path, &handle, Some(s.at), scope.as_ref()),
                    path,
                    handle,
                });
            }
        }
        return None;
    }
    for rec in cmds {
        if let CommandKind::CreateSupplySet(s) = &rec.kind
            && s.name.handle.is_empty()
            && s.name.path == path
            && crate::model::Function::parse(part).is_some()
            && s.functions.iter().any(|(f, _)| f.name() == part)
        {
            return Some(Found {
                class: "upfNamedRefT",
                props: common(
                    h,
                    &path,
                    &handle,
                    Some((rec.file, rec.line)),
                    Some(&rec.scope),
                ),
                path,
                handle,
            });
        }
    }
    None
}

/// The properties of a power domain beyond the common ones.
fn domain_props(h: &Host, top: &str, d: &Domain, props: &mut Vec<(&'static str, Prop)>) {
    let hs = |hd: &[String]| handle_text(top, &d.name, hd);
    let mut handles = vec![hs(&["primary".to_owned()])];
    for s in &d.supplies {
        let t = hs(std::slice::from_ref(&s.handle));
        if !handles.contains(&t) {
            handles.push(t);
        }
    }
    props.push(("upf_supply_set_handles", Prop::List(handles)));
    for (key, kind) in [
        ("upf_isolation_strategies", StrategyKind::Isolation),
        ("upf_level_shifter_strategies", StrategyKind::LevelShifter),
        ("upf_retention_strategies", StrategyKind::Retention),
        ("upf_repeater_strategies", StrategyKind::Repeater),
    ] {
        let l: Vec<String> = strategies(&h.model)
            .iter()
            .filter(|s| s.kind == kind && s.domain == d.name)
            .map(|s| hs(&[s.name.as_flat().to_owned()]))
            .collect();
        props.push((key, Prop::List(l)));
    }
    let refs = |l: &Option<Vec<crate::model::Ref>>| -> Vec<String> {
        l.iter()
            .flatten()
            .map(|r| handle_text(top, &r.path, &r.handle))
            .collect()
    };
    props.push(("upf_available_supplies", Prop::List(refs(&d.available))));
    props.push(("upf_boundary_supplies", Prop::List(refs(&d.boundary))));
}

/// The start of phase 5 (11.1.1).
fn phase5(h: &mut Host) {
    h.phase5 = true;
}

const PROPERTIES: Spec = Spec {
    name: "upf_query_object_properties",
    usage: "upf_query_object_properties object_handle [-property property_name]",
    positional: (1, 1),
    opts: &[Opt::value("-property")],
};

/// `upf_query_object_properties` (11.1.2.1).
pub(super) fn upf_query_object_properties(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &PROPERTIES)?;
    let h = host(interp);
    phase5(h);
    let f = lookup(h, args.positional[0].as_str())?;
    if let Some(p) = args.value("-property") {
        let name = p.as_str();
        return if let Some((_, v)) = f.props.iter().find(|(k, _)| *k == name) {
            Ok(v.value())
        } else {
            let have: Vec<&str> = f.props.iter().map(|(k, _)| *k).collect();
            let msg = format!(
                "`{name}` is no property of the {} `{}` in this reader; it has {}",
                f.class,
                args.positional[0].as_str(),
                have.join(", ")
            );
            Err(h.raise(UPF0142, &msg))
        };
    }
    Ok(Value::from(
        f.props
            .iter()
            .map(|(k, v)| Value::from(vec![Value::from(*k), v.value()]))
            .collect::<Vec<_>>(),
    ))
}

const OBJECT_TYPE: Spec = Spec {
    name: "upf_query_object_type",
    usage: "upf_query_object_type object_handle",
    positional: (1, 1),
    opts: &[],
};

/// `upf_query_object_type` (11.1.2.2).
pub(super) fn upf_query_object_type(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &OBJECT_TYPE)?;
    let h = host(interp);
    phase5(h);
    let f = lookup(h, args.positional[0].as_str())?;
    Ok(Value::from(f.class))
}

const IN_CLASS: Spec = Spec {
    name: "upf_object_in_class",
    usage: "upf_object_in_class object_handle -class CLASS_ID",
    positional: (1, 1),
    opts: &[Opt::value("-class")],
};

/// `upf_object_in_class` (11.1.2.3).
pub(super) fn upf_object_in_class(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &IN_CLASS)?;
    let h = host(interp);
    phase5(h);
    let Some(class) = args.value("-class").map(|v| v.as_str().to_owned()) else {
        let msg = "`upf_object_in_class` needs `-class` (11.1.2.3)";
        return Err(h.raise(UPF0035, msg));
    };
    let f = lookup(h, args.positional[0].as_str())?;
    if !CLASSES.contains(&class.as_str()) {
        let msg = format!("`{class}` is no class of the information model (10.6, 11.1.2.3)");
        return Err(h.raise(UPF0143, &msg));
    }
    Ok(Value::from(i64::from(
        membership(f.class).contains(&class.as_str()),
    )))
}

const PATHNAME: Spec = Spec {
    name: "upf_query_object_pathname",
    usage: "upf_query_object_pathname object_handle [-relative_to object_handle]",
    positional: (1, 1),
    opts: &[Opt::value("-relative_to")],
};

/// `upf_query_object_pathname` (11.1.2.4): the pathname of the handle, or, relative to an
/// ancestor, the rest of it; the empty string if the other handle is no ancestor.
pub(super) fn upf_query_object_pathname(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &PATHNAME)?;
    let h = host(interp);
    phase5(h);
    let top = h.view.top_module().to_owned();
    let f = lookup(h, args.positional[0].as_str())?;
    if f.class == "upfPowerModelT" {
        return Ok(Value::from(
            args.positional[0].as_str().split('@').next().unwrap_or(""),
        ));
    }
    let full = handle_text(&top, &f.path, &f.handle);
    let Some(rel) = args.value("-relative_to") else {
        return Ok(Value::from(full.as_str()));
    };
    let g = lookup(h, rel.as_str())?;
    let anc = handle_text(&top, &g.path, &g.handle);
    // The ancestor is a prefix at a divider: `/top/a` of `/top/a/b.c`, or `/top/a.PD` of
    // `/top/a.PD.s`.
    let ok = full.len() > anc.len()
        && full.starts_with(&anc)
        && matches!(full.as_bytes()[anc.len()], b'/' | b'.')
        || (anc == format!("/{top}") && full.starts_with(&anc) && full.len() > anc.len());
    if !ok {
        return Ok(Value::from(""));
    }
    Ok(Value::from(full[anc.len() + 1..].to_owned().as_str()))
}

const QUERY_UPF: Spec = Spec {
    name: "query_upf",
    usage: "query_upf <domain_name | scope> -pattern search_pattern [-object_type <inst | port | supply_port | net | supply_net | supply_set>] [-inst_type <level_shifter | isolation_cell | switch_cell | retention_cell | all>] [-direction <in | out | inout>] [-transitive [<TRUE | FALSE>]] [-regexp | -exact] [-ignore_case] [-non_leaf | -leaf_only]",
    positional: (1, 1),
    opts: &[
        Opt::value("-pattern"),
        Opt::value("-object_type"),
        Opt::value("-inst_type"),
        Opt::value("-direction"),
        Opt::optional_bool("-transitive"),
        Opt::flag("-regexp"),
        Opt::flag("-exact"),
        Opt::flag("-ignore_case"),
        Opt::flag("-non_leaf"),
        Opt::flag("-leaf_only"),
    ],
};

/// The roots of the extent of a domain: its elements and the elements of its subdomains.
fn extent(
    ds: &[Domain],
    name: &HierPath,
    out: &mut Vec<HierPath>,
    ex: &mut Vec<HierPath>,
    depth: usize,
) {
    let Some(d) = ds.iter().find(|d| d.name == *name) else {
        return;
    };
    out.extend(d.elements.iter().flatten().cloned());
    ex.extend(d.exclude.iter().flatten().cloned());
    if depth < 64 {
        for s in d.subdomains.iter().flatten() {
            extent(ds, s, out, ex, depth + 1);
        }
    }
}

/// `query_upf` (11.1.3.2): `find_objects` over the design and the file, with the supply nets
/// and sets of the file, restricted to a domain.
#[allow(clippy::too_many_lines)]
pub(super) fn query_upf(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &QUERY_UPF)?;
    let h = host(interp);
    phase5(h);
    let cmd = QUERY_UPF.name;
    let Some(pattern) = args.value("-pattern").map(|v| v.as_str().to_owned()) else {
        let msg = format!("`{cmd}` needs `-pattern` (11.1.3.2)");
        return Err(h.raise(UPF0035, &msg));
    };
    for (a, b) in [("-regexp", "-exact"), ("-non_leaf", "-leaf_only")] {
        if args.has(a) && args.has(b) {
            let msg = format!("`{cmd}`: `{a}` and `{b}` exclude each other (11.1.3.2)");
            return Err(h.raise(UPF0034, &msg));
        }
    }
    let mut types = Types(0);
    let (mut want_net, mut want_set) = (false, false);
    match args.value("-object_type").map(Value::as_str) {
        None => {
            types = Types::DEFAULT;
            want_net = true;
            want_set = true;
        }
        Some("inst") => types.0 |= Types::INST,
        Some("port") => types.0 |= Types::PORT,
        Some("supply_port") => types.0 |= Types::SUPPLY,
        Some("net") => types.0 |= Types::NET,
        Some("supply_net") => want_net = true,
        Some("supply_set") => want_set = true,
        Some(other) => {
            let msg = format!(
                "`{cmd}`: `{other}` is not an object type of `-object_type`: inst, port, supply_port, net, supply_net or supply_set"
            );
            return Err(bad_value(h, &msg));
        }
    }
    let inst_kinds: Option<&[StrategyKind]> = match args.value("-inst_type").map(Value::as_str) {
        None | Some("all") => None,
        Some("level_shifter") => Some(&[StrategyKind::LevelShifter]),
        Some("isolation_cell") => Some(&[StrategyKind::Isolation]),
        Some("retention_cell") => Some(&[StrategyKind::Retention]),
        Some("switch_cell") => Some(&[]),
        Some(other) => {
            let msg = format!(
                "`{cmd}`: `{other}` is not a value of `-inst_type`: level_shifter, isolation_cell, switch_cell, retention_cell or all"
            );
            return Err(bad_value(h, &msg));
        }
    };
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
    let leaf = if args.has("-non_leaf") {
        Leaf::NonLeaf
    } else if args.has("-leaf_only") {
        Leaf::LeafOnly
    } else {
        Leaf::Any
    };
    let mode = if args.has("-regexp") {
        Mode::Regexp
    } else if args.has("-exact") {
        Mode::Exact
    } else {
        Mode::Glob
    };
    let parts = match h.patterns.get(&pattern, mode, args.has("-ignore_case")) {
        Ok(p) => p,
        Err(why) => {
            let msg = format!("`{cmd}`: the pattern `{pattern}` is not valid: {why}");
            return Err(h.raise(UPF0051, &msg));
        }
    };
    let transitive = args.optional_bool("-transitive") == Some(true);
    // A domain or a scope.
    let first = args.positional[0].as_str().to_owned();
    let ds = domains(&h.model);
    let as_domain = h
        .scope
        .resolve(&first)
        .ok()
        .filter(|p| ds.iter().any(|d| d.name == *p));
    let mut results: Vec<String> = Vec::new();
    let cur = h.scope.current.clone();
    // The scopes to search, each with the prefix of its names.
    let mut starts: Vec<(HierPath, String, bool)> = Vec::new();
    let mut excludes: Vec<HierPath> = Vec::new();
    if let Some(dom) = &as_domain {
        let mut roots = Vec::new();
        extent(&ds, dom, &mut roots, &mut excludes, 0);
        roots.sort();
        roots.dedup();
        for r in roots {
            let rel = h.scope.relative_text(&r);
            starts.push((r, rel, true));
        }
    } else {
        let abs = if first == "." {
            cur.clone()
        } else {
            match h.scope.resolve(&first) {
                Ok(p) => p,
                Err(e) => return Err(name_error(h, &first, &e)),
            }
        };
        if !h.view.at_or_below(&abs, &cur) {
            let msg = format!(
                "`{cmd}`: `{first}` is neither a power domain nor `.` or an instance below the current scope"
            );
            return Err(h.raise(UPF0050, &msg));
        }
        if let Err((code, msg)) = check_scope(h.view.as_ref(), &abs) {
            return Err(h.raise(code, &msg));
        }
        let skip = cur.segments().count();
        let rel = craft_core::hier_name::join(abs.segments().skip(skip));
        starts.push((abs, rel, false));
    }
    if types.0 != 0 {
        for (start, rel, rooted_names) in &starts {
            if h.view.scope(start).is_none() {
                continue;
            }
            let q = Query {
                start: start.clone(),
                start_rel: rel.clone(),
                parts: parts.clone(),
                types,
                direction,
                transitive,
                leaf,
                traverse_macros: false,
            };
            for n in h.search().run(&q) {
                results.push(if *rooted_names { format!("/{n}") } else { n });
            }
        }
    }
    // The supply nets and sets the file made, by the parts of the pattern.
    if want_net || want_set {
        for rec in &h.model.commands {
            let (name, is_net) = match &rec.kind {
                CommandKind::CreateSupplyNet(n) => (
                    craft_core::hier_name::seg(&n.name).ok().map(|l| {
                        n.domain
                            .as_ref()
                            .and_then(|d| d.path.split_leaf().map(|(p, _)| p))
                            .unwrap_or_else(|| rec.scope.clone())
                            .join(l)
                    }),
                    true,
                ),
                CommandKind::CreateSupplySet(s) if !s.update && s.name.handle.is_empty() => {
                    (Some(s.name.path.clone()), false)
                }
                _ => continue,
            };
            let Some(path) = name else { continue };
            if (is_net && !want_net) || (!is_net && !want_set) {
                continue;
            }
            for (start, rel, rooted_names) in &starts {
                if !h.view.at_or_below(&path, start) || path == *start {
                    continue;
                }
                let below: Vec<&str> = path.segments().skip(start.segments().count()).collect();
                let k = parts.len();
                let ok = if transitive {
                    below.len() >= k
                } else {
                    below.len() == k
                } && parts
                    .iter()
                    .zip(&below[below.len() - k.min(below.len())..])
                    .all(|(p, n)| p.is_match(n));
                if ok {
                    let mut name = rel.clone();
                    for s in &below {
                        craft_core::hier_name::push_join(&mut name);
                        name.push_str(s);
                    }
                    results.push(if *rooted_names {
                        format!("/{name}")
                    } else {
                        name
                    });
                }
            }
        }
    }
    if let Some(kinds) = inst_kinds {
        let mut named: BTreeSet<String> = BTreeSet::new();
        for rec in &h.model.commands {
            match &rec.kind {
                CommandKind::CreatePowerSwitch(s) if kinds.is_empty() => {
                    named.extend(s.instances.iter().map(|i| i.as_flat().to_owned()));
                }
                _ => {}
            }
        }
        for s in strategies(&h.model) {
            if kinds.contains(&s.kind) {
                named.extend(
                    s.instances
                        .iter()
                        .filter_map(|i| i.instance.as_ref())
                        .map(|i| i.as_flat().to_owned()),
                );
            }
        }
        let cur_flat = cur.as_flat().to_owned();
        results.retain(|n| {
            let abs = if craft_core::hier_name::starts_with_sep(n) {
                // Rooted in the design top instance.
                h.scope
                    .top_instance
                    .concat_flat(&craft_core::hier_name::join(
                        craft_core::hier_name::split(n).skip(1),
                    ))
            } else if cur_flat.is_empty() {
                n.clone()
            } else {
                craft_core::hier_name::object(&cur_flat, n)
            };
            named.contains(&abs)
        });
    }
    if !excludes.is_empty() {
        results.retain(|n| {
            let abs = h
                .scope
                .top_instance
                .concat_flat(&craft_core::hier_name::join(
                    craft_core::hier_name::split(n).skip_while(|s| s.is_empty()),
                ));
            let path = HierPath::parse(Form::Flat, &abs);
            !excludes.iter().any(|e| {
                let ef = e.as_flat();
                abs == ef
                    || (!ef.is_empty() && path.as_ref().is_ok_and(|p| h.view.at_or_below(p, e)))
            })
        });
    }
    results.sort();
    results.dedup();
    let _ = shown;
    Ok(Value::from(
        results
            .iter()
            .map(|n| Value::from(n.as_str()))
            .collect::<Vec<_>>(),
    ))
}

trait ConcatFlat {
    fn concat_flat(&self, rel: &str) -> String;
}

impl ConcatFlat for HierPath {
    fn concat_flat(&self, rel: &str) -> String {
        let base = self.as_flat();
        if rel.is_empty() {
            base.to_owned()
        } else {
            craft_core::hier_name::object(base, rel)
        }
    }
}
