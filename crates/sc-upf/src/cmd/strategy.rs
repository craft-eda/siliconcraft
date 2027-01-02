//! The strategy commands `set_isolation` (6.45), `set_level_shifter` (6.46), `set_repeater`
//! (6.49) and `set_retention` (6.50), `set_retention_elements` (6.51),
//! `set_partial_on_translation` (6.47), `name_format` (6.38) and the mappings
//! `map_repeater_cell` (6.36), `map_retention_cell` (6.37) and `use_interface_cell` (6.59).
//!
//! A strategy is kept as a candidate, never resolved per port: its options as written, each
//! element with its granularity class (5.7.4.2, 5.7.3). The connectivity step applies the
//! filters and the precedence. A command checks what it can check against the design and the
//! earlier commands, folds itself into the strategy it refines (5.10) on a copy, then records.
//! What only the whole file can decide (a retention strategy without any save, restore or
//! retention condition, a `-save_signal` without its `-restore_signal`) is checked when the
//! files have ended ([`check_strategies`]), because an `-update` can still add it.

use std::collections::{BTreeMap, BTreeSet};

use craft_core::hier_name::{HierPath, seg};
use craft_tclcore::{Exception, MoltResult, Value};

use crate::cmd::domain::{domain_has_handle, is_domain, require_domain};
use crate::cmd::supply::{bad_value, made_set, make_set, parse_ref, require, simple_name, words};
use crate::cmd::{Args, Opt, Spec, parse};
use crate::codes::{
    UPF0027, UPF0029, UPF0030, UPF0031, UPF0044, UPF0100, UPF0101, UPF0102, UPF0103, UPF0104,
    UPF0105, UPF0107, UPF0108, UPF0109, UPF0110, UPF0111, UPF0112, UPF0113, UPF0118,
};
use crate::expr::Expr;
use crate::find::Overlay;
use crate::interp::{Host, I, Where, host};
use crate::load::name_error;
use crate::model::{
    AppliesTo, Boundary, Clamp, CommandKind, Detail, Element, ElementList, Endpoint, Function,
    Granularity, Implemented, Isolation, LevelShifter, Location, MapRepeater, MapRetention,
    NameFormat, PartialOn, PortMap, Problem, Purpose, Real, Ref, Repeater, RetParam, Retention,
    RetentionFilter, RetentionList, Rule, Sense, Strategy, StrategyCmd, StrategyKind, Target,
    Trigger, UseInterfaceCell, strategies,
};
use crate::view::ObjectKind;

/// What the strategy commands made so far; the checks of the commands read it.
#[derive(Default)]
pub(crate) struct StrategyIndex {
    /// The strategies as folded so far, by kind, path of the name and path of the domain.
    strategies: BTreeMap<(StrategyKind, HierPath, HierPath), Strategy>,
    /// The paths of the `set_retention_elements` lists.
    lists: BTreeSet<HierPath>,
    /// The value of `set_partial_on_translation`, once given.
    partial_on: Option<PartialOn>,
    /// The `name_format` affixes given since the last reset.
    affixes: BTreeSet<&'static str>,
    /// The nets of the supply sets that legacy options made.
    legacy_nets: BTreeMap<Ref, Vec<(Function, Ref)>>,
}

// ---- values ------------------------------------------------------------------------------------

/// The value of `text` in `table`, ignoring the case, or [`crate::codes::UPF0033`].
pub(super) fn choice<T: Copy>(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    text: &str,
    table: &[(&str, T)],
) -> Result<T, Exception> {
    for (n, v) in table {
        if text.eq_ignore_ascii_case(n) {
            return Ok(*v);
        }
    }
    let names: Vec<&str> = table.iter().map(|(n, _)| *n).collect();
    let msg = format!(
        "`{cmd}`: `{text}` is not a value of `{opt}` ({})",
        names.join(", ")
    );
    Err(bad_value(h, &msg))
}

/// A clamp value. `any` only where `any_ok` (the filters), `known` only where `known_ok` (the
/// deprecated `-update_any`).
pub(super) fn clamp(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    text: &str,
    any_ok: bool,
    known_ok: bool,
) -> Result<Clamp, Exception> {
    Ok(match text {
        "0" => Clamp::Zero,
        "1" => Clamp::One,
        t if t.eq_ignore_ascii_case("z") => Clamp::Z,
        t if t.eq_ignore_ascii_case("latch") => Clamp::Latch,
        t if t.eq_ignore_ascii_case("any") && any_ok => Clamp::Any,
        t if t.eq_ignore_ascii_case("known") && known_ok => Clamp::Known,
        "" => {
            let msg = format!("`{cmd}`: `{opt}` has an empty value");
            return Err(bad_value(h, &msg));
        }
        t if t.eq_ignore_ascii_case("any") || t.eq_ignore_ascii_case("known") => {
            let msg = format!("`{cmd}`: `{t}` is not a value of `{opt}`");
            return Err(bad_value(h, &msg));
        }
        t => Clamp::Value(t.to_owned()),
    })
}

/// A finite real.
pub(super) fn real(h: &mut Host, cmd: &str, opt: &str, text: &str) -> Result<Real, Exception> {
    if let Some(r) = text.trim().parse::<f64>().ok().and_then(Real::new) {
        Ok(r)
    } else {
        let msg = format!("`{cmd}`: `{text}` is not a number for `{opt}`");
        Err(bad_value(h, &msg))
    }
}

/// An expression of an option, parsed with the names rooted in the current scope.
pub(super) fn expr(h: &mut Host, cmd: &str, opt: &str, text: &str) -> Result<Expr, Exception> {
    if text.trim().is_empty() {
        let msg = format!("`{cmd}`: `{opt}` has an empty expression");
        return Err(bad_value(h, &msg));
    }
    super::state::parse_expr(h, cmd, opt, text)
}

/// The items of a Tcl list value.
pub(super) fn items(
    h: &mut Host,
    cmd: &str,
    what: &str,
    v: &Value,
) -> Result<Vec<Value>, Exception> {
    match v.as_list() {
        Ok(l) => Ok(l.iter().cloned().collect()),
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

/// The words of an option value that has to be a list of names.
pub(super) fn names(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    v: &Value,
) -> Result<Vec<String>, Exception> {
    words(h, cmd, &format!("`{opt}`"), v)
}

/// A list of pairs `{{a b} ...}`, each pair of the lengths in `len`.
pub(super) fn pairs(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    v: &Value,
    len: std::ops::RangeInclusive<usize>,
) -> Result<Vec<Vec<String>>, Exception> {
    let mut out = Vec::new();
    for item in items(h, cmd, &format!("`{opt}`"), v)? {
        let w = words(h, cmd, &format!("an item of `{opt}`"), &item)?;
        if !len.contains(&w.len()) {
            let msg = format!(
                "`{cmd}`: the item `{}` of `{opt}` has {} words, not {}",
                item.as_str(),
                w.len(),
                if len.start() == len.end() {
                    len.start().to_string()
                } else {
                    format!("{} or {}", len.start(), len.end())
                }
            );
            return Err(bad_value(h, &msg));
        }
        out.push(w);
    }
    Ok(out)
}

/// `-lib_cells` and the like: a list of cell names.
pub(super) fn cell_names(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    v: &Value,
) -> Result<Vec<String>, Exception> {
    let l = names(h, cmd, opt, v)?;
    if l.is_empty() || l.iter().any(String::is_empty) {
        let msg = format!("`{cmd}`: `{opt}` is empty or has an empty name");
        return Err(bad_value(h, &msg));
    }
    Ok(l)
}

/// `high`, `low`, `posedge` or `negedge`.
pub(super) fn trigger(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    text: &str,
) -> Result<Trigger, Exception> {
    choice(
        h,
        cmd,
        opt,
        text,
        &[
            ("high", Trigger::High),
            ("low", Trigger::Low),
            ("posedge", Trigger::Posedge),
            ("negedge", Trigger::Negedge),
        ],
    )
}

/// A required option.
pub(super) fn need<'a>(
    h: &mut Host,
    cmd: &str,
    args: &'a Args,
    opt: &str,
) -> Result<&'a Value, Exception> {
    if let Some(v) = args.value(opt) {
        Ok(v)
    } else {
        let msg = format!("`{cmd}` needs `{opt}`");
        Err(h.raise(UPF0112, &msg))
    }
}

// ---- names -------------------------------------------------------------------------------------

pub(super) fn shown(path: &HierPath) -> String {
    format!("/{}", path.as_flat())
}

/// `a[3]` is the name `a` and the select `[3]`; an escaped `\[` belongs to the name.
pub(super) fn split_part(text: &str) -> (&str, Option<String>) {
    if text.ends_with(']')
        && let Some(i) = text.rfind('[')
        && i > 0
        && !text[..i].ends_with('\\')
    {
        return (&text[..i], Some(text[i..].to_owned()));
    }
    (text, None)
}

/// The path of a name (`.` is the current scope).
pub(super) fn resolve(h: &mut Host, text: &str) -> Result<HierPath, Exception> {
    if text == "." {
        return Ok(h.scope.current.clone());
    }
    match h.scope.resolve(text) {
        Ok(p) => Ok(p),
        Err(e) => Err(name_error(h, text, &e)),
    }
}

fn process_exists(view: &dyn crate::view::DesignView, parent: &HierPath, leaf: &str) -> bool {
    view.scope(parent).is_some_and(|s| {
        view.objects(s, ObjectKind::Process)
            .binary_search_by(|n| n.as_ref().cmp(leaf))
            .is_ok()
    })
}

/// The class of the name `path`, or `None` if it is nothing a strategy can name. A pin of a
/// leaf cell instance is not checked: the design view has no pin lists.
fn classify(
    ov: &Overlay<'_>,
    path: &HierPath,
    has_part: bool,
    retention: bool,
) -> Option<Granularity> {
    if !has_part && ov.instance_exists(path) {
        return Some(Granularity::Instance);
    }
    let (parent, leaf) = path.split_leaf()?;
    let whole = if has_part {
        Granularity::Part
    } else {
        Granularity::Whole
    };
    if ov.port(&parent, leaf).is_some() {
        return Some(whole);
    }
    if retention {
        if ov.net(&parent, leaf) {
            return Some(whole);
        }
        if !has_part && process_exists(ov.view, &parent, leaf) {
            return Some(Granularity::Process);
        }
    }
    if ov.instance_exists(&parent) && ov.view.scope(&parent).is_none() {
        return Some(whole);
    }
    None
}

/// An element of `-elements` or `-exclude_elements`: an instance or a port (or pin), and for
/// retention also a process, a signal or the name of a `set_retention_elements` list.
pub(super) fn element(
    h: &mut Host,
    cmd: &str,
    text: &str,
    retention: bool,
) -> Result<Element, Exception> {
    let (base, part) = split_part(text);
    let path = resolve(h, base)?;
    let class = classify(&h.overlay(), &path, part.is_some(), retention);
    let class = match class {
        Some(c) => c,
        None if retention
            && part.is_none()
            && !craft_core::hier_name::has_sep(text)
            && h.strategy.lists.contains(&path) =>
        {
            Granularity::List
        }
        None => {
            return Err(if retention {
                let msg = format!(
                    "`{cmd}`: `{text}` (`{}`) is no instance, signal, process or elements list of the design or the file",
                    shown(&path)
                );
                h.raise(UPF0108, &msg)
            } else {
                let msg = format!(
                    "`{cmd}`: `{text}` (`{}`) is no instance or port of the design",
                    shown(&path)
                );
                h.raise(UPF0044, &msg)
            });
        }
    };
    let hierarchical = class == Granularity::Instance && h.view.scope(&path).is_some();
    Ok(Element {
        target: Target { path, part },
        class,
        hierarchical,
    })
}

pub(super) fn element_list(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    v: &Value,
    retention: bool,
) -> Result<Vec<Element>, Exception> {
    let list = names(h, cmd, opt, v)?;
    list.iter().map(|w| element(h, cmd, w, retention)).collect()
}

pub(super) fn opt_elements(
    h: &mut Host,
    cmd: &str,
    args: &Args,
    opt: &str,
    retention: bool,
) -> Result<ElementList, Exception> {
    let Some(v) = args.value(opt) else {
        return Ok(None);
    };
    let list = element_list(h, cmd, opt, v, retention)?;
    // 5.9.1 g): the exclude list holds rooted names of the design, not lists of the file.
    if opt == "-exclude_elements"
        && let Some(e) = list.iter().find(|e| e.class == Granularity::List)
    {
        let msg = format!(
            "`{cmd}`: `{}` of `-exclude_elements` is a `set_retention_elements` list; the exclude list takes rooted names (5.9.1 g)",
            shown(&e.target.path)
        );
        return Err(h.raise(UPF0118, &msg));
    }
    Ok(Some(list))
}

/// A logic signal: a logic net or a port, rooted in the current scope, with a select.
fn signal(h: &mut Host, cmd: &str, text: &str) -> Result<Target, Exception> {
    let (base, part) = split_part(text);
    let path = resolve(h, base)?;
    let ok = path.split_leaf().is_some_and(|(parent, leaf)| {
        let ov = h.overlay();
        ov.net(&parent, leaf)
            || ov.port(&parent, leaf).is_some()
            || (ov.instance_exists(&parent) && ov.view.scope(&parent).is_none())
    });
    if !ok {
        let msg = format!(
            "`{cmd}`: `{text}` (`{}`) is no logic net or port",
            shown(&path)
        );
        return Err(h.raise(UPF0044, &msg));
    }
    Ok(Target { path, part })
}

/// A name that is not checked against the design: the port or signal of an `-instance` pair.
fn loose_target(h: &mut Host, text: &str) -> Result<Target, Exception> {
    let (base, part) = split_part(text);
    Ok(Target {
        path: resolve(h, base)?,
        part,
    })
}

/// The domain of `-domain`: made earlier.
fn domain(h: &mut Host, cmd: &str, args: &Args) -> Result<HierPath, Exception> {
    let v = need(h, cmd, args, "-domain")?;
    let path = resolve(h, v.as_str())?;
    require_domain(h, cmd, &path)?;
    Ok(path)
}

/// The supply names a strategy of `kind` has in its own scope (5.3.3.2).
fn strategy_supplies(kind: StrategyKind) -> &'static [&'static str] {
    match kind {
        StrategyKind::Isolation => &["isolation_supply"],
        StrategyKind::LevelShifter => &["input_supply", "output_supply", "internal_supply"],
        StrategyKind::Retention => &["retention_supply", "primary_supply"],
        StrategyKind::Repeater => &["repeater_supply"],
    }
}

/// Checks that `r` names a supply set: one the file made, or a handle of a domain the file
/// made (`primary`, a handle of `-supply`, or `<strategy>.<name>` of a strategy of that domain,
/// 5.3.3.3). A handle of a name that is no domain and no supply object is checked by the
/// command that defines it, as for the supply commands. Anything else is [`UPF0109`].
fn check_supply(h: &mut Host, cmd: &str, r: &Ref) -> Result<(), Exception> {
    let ok = if is_domain(h, &r.path) && !r.handle.is_empty() {
        match r.handle.as_slice() {
            [one] => one == "primary" || domain_has_handle(h, &r.path, one),
            [strategy, name] => h.strategy.strategies.keys().any(|(k, n, d)| {
                *d == r.path
                    && n.as_flat() == strategy
                    && strategy_supplies(*k).contains(&name.as_str())
            }),
            _ => false,
        }
    } else if let Some(is_set) = made_set(h, &r.path) {
        r.handle.is_empty() && is_set
    } else {
        !r.handle.is_empty() && !is_domain(h, &r.path)
    };
    if ok {
        return Ok(());
    }
    let msg = format!(
        "`{cmd}`: `{}` is no supply set made earlier and no supply set handle of a domain or strategy",
        r.display()
    );
    Err(h.raise(UPF0109, &msg))
}

/// A supply set (or handle) made earlier.
fn supply_ref(h: &mut Host, cmd: &str, text: &str) -> Result<Ref, Exception> {
    let r = parse_ref(h, text)?;
    check_supply(h, cmd, &r)?;
    Ok(r)
}

/// A power domain (its primary supply) or a supply set.
fn endpoint(h: &mut Host, cmd: &str, text: &str) -> Result<Endpoint, Exception> {
    let r = parse_ref(h, text)?;
    if r.handle.is_empty() && is_domain(h, &r.path) {
        return Ok(Endpoint::Domain(r.path));
    }
    check_supply(h, cmd, &r)?;
    Ok(Endpoint::Supply(r))
}

/// The pairs of `-instance`. The instance has to be in the design; the empty string is an
/// instance that was optimized away and stays a pair of its own (8.3.4).
fn instance_pairs(
    h: &mut Host,
    cmd: &str,
    v: &Value,
    retention: bool,
) -> Result<Vec<Implemented>, Exception> {
    let lens = if retention { 1..=2 } else { 2..=2 };
    let mut out = Vec::new();
    for w in pairs(h, cmd, "-instance", v, lens)? {
        let instance = if w[0].is_empty() {
            None
        } else {
            let path = resolve(h, &w[0])?;
            if !h.overlay().instance_exists(&path) {
                let msg = format!(
                    "`{cmd}`: `{}` of `-instance` (`{}`) is not an instance of the design",
                    w[0],
                    shown(&path)
                );
                return Err(h.raise(UPF0044, &msg));
            }
            Some(path)
        };
        let target = match w.get(1) {
            Some(t) => Some(loose_target(h, t)?),
            None => None,
        };
        out.push(Implemented { instance, target });
    }
    Ok(out)
}

fn simple_path(h: &mut Host, cmd: &str, text: &str) -> Result<(String, HierPath), Exception> {
    let leaf = simple_name(h, cmd, text)?;
    if let Ok(path) = seg(&leaf).map(|s| h.scope.current.join(s)) {
        Ok((leaf, path))
    } else {
        let msg = format!("`{cmd}`: `{text}` is not a simple name");
        Err(h.raise(UPF0027, &msg))
    }
}

/// The name of a strategy: a simple name, unique within its domain (5.3.3.3), so the path of
/// the name has no scope part and a command from another scope finds the same strategy.
fn strategy_name(h: &mut Host, cmd: &str, text: &str) -> Result<(String, HierPath), Exception> {
    let leaf = simple_name(h, cmd, text)?;
    if let Ok(path) = seg(&leaf).map(|s| HierPath::root().join(s)) {
        Ok((leaf, path))
    } else {
        let msg = format!("`{cmd}`: `{text}` is not a simple name");
        Err(h.raise(UPF0027, &msg))
    }
}

// ---- the four strategies -----------------------------------------------------------------------

/// A set made of the two nets of a legacy option pair (D.2.3.8, D.2.3.9), made when the
/// command has checked out.
struct Legacy {
    set: Ref,
    functions: Vec<(Function, Ref)>,
    note: String,
}

/// The legacy pair `-<what>_power_net` and `-<what>_ground_net`: both or none.
#[allow(clippy::too_many_arguments, reason = "the pieces of one strategy")]
fn legacy_nets(
    h: &mut Host,
    cmd: &str,
    args: &Args,
    what: &str,
    domain: &HierPath,
    name: &str,
    other_given: bool,
    replacement: &str,
) -> Result<Option<Legacy>, Exception> {
    let (po, go) = (format!("-{what}_power_net"), format!("-{what}_ground_net"));
    let (p, g) = (args.value(&po), args.value(&go));
    if p.is_none() && g.is_none() {
        return Ok(None);
    }
    if other_given {
        let msg = format!(
            "`{cmd}`: `{po}` and `{go}` are read as `{replacement}`, which the command gives too"
        );
        return Err(h.raise(UPF0110, &msg));
    }
    // Each net may be given alone (6.45, 6.50): the set then has that function only.
    let mut functions = Vec::new();
    for (f, v) in [(Function::Power, p), (Function::Ground, g)] {
        if let Some(v) = v {
            let net = parse_ref(h, v.as_str())?;
            require(h, cmd, &net)?;
            functions.push((f, net));
        }
    }
    // The `#` cannot be written in a simple name of UPF, so no other command makes this name.
    let set_name = format!(
        "legacy#{}#{name}#{what}_nets",
        craft_core::hier_name::respell(
            craft_core::hier_name::Form::Flat,
            craft_core::hier_name::Form::Sdc('#'),
            domain.as_flat(),
        )
    );
    let Ok(leaf) = seg(&set_name) else {
        let msg = format!("`{cmd}`: `{name}` is not a simple name");
        return Err(h.raise(UPF0027, &msg));
    };
    Ok(Some(Legacy {
        set: Ref {
            path: h.scope.current.join(leaf),
            handle: Vec::new(),
        },
        functions,
        note: format!(
            "`{po}` and `{go}` of `{cmd}` are legacy options (Annex D); they are read as `{replacement}` with a supply set of the net or nets"
        ),
    }))
}

const SET_ISOLATION: Spec = Spec {
    name: "set_isolation",
    usage: "set_isolation strategy_name -domain domain_name [-elements element_list] [-exclude_elements exclude_list] [-source <source_domain_name | source_supply_ref>] [-sink <sink_domain_name | sink_supply_ref>] [-diff_supply_only [<TRUE | FALSE>]] [-use_functional_equivalence [<TRUE | FALSE>]] [-applies_to <inputs | outputs | both>] [-applies_to_boundary <lower | upper | both>] [-applies_to_clamp value] [-applies_to_sink_off_clamp value] [-applies_to_source_off_clamp value] [-no_isolation] [-force_isolation] [-location <self | other | parent | fanout>] [-clamp_value value_or_list] [-isolation_signal signal_list [-isolation_sense <high | low | {<high | low>*}>]] [-isolation_supply supply_set_list] [-name_prefix pattern] [-name_suffix pattern] [-instance {{instance_name port_name}*}] [-update [-isolation_power_net net_name] [-isolation_ground_net net_name] [-use_equivalence [<TRUE | FALSE>]]",
    positional: (1, 1),
    opts: &[
        Opt::value("-domain"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::value("-source"),
        Opt::value("-sink"),
        Opt::optional_bool("-diff_supply_only"),
        Opt::optional_bool("-use_functional_equivalence"),
        Opt::value("-applies_to"),
        Opt::value("-applies_to_boundary"),
        Opt::value("-applies_to_clamp"),
        Opt::value("-applies_to_sink_off_clamp"),
        Opt::value("-applies_to_source_off_clamp"),
        Opt::flag("-no_isolation"),
        Opt::flag("-force_isolation"),
        Opt::value("-location"),
        Opt::value("-clamp_value"),
        Opt::value("-isolation_signal"),
        Opt::value("-isolation_sense"),
        Opt::value("-isolation_supply"),
        Opt::value("-name_prefix"),
        Opt::value("-name_suffix"),
        Opt::value("-instance"),
        Opt::flag("-update"),
        Opt::value("-isolation_power_net"),
        Opt::value("-isolation_ground_net"),
        Opt::optional_bool("-use_equivalence"),
    ],
};

const SET_LEVEL_SHIFTER: Spec = Spec {
    name: "set_level_shifter",
    usage: "set_level_shifter strategy_name -domain domain_name [-elements element_list] [-exclude_elements exclude_list] [-source <source_domain_name | source_supply_ref>] [-sink <sink_domain_name | sink_supply_ref>] [-use_functional_equivalence [<TRUE | FALSE>]] [-applies_to <inputs | outputs | both>] [-applies_to_boundary <lower | upper | both>] [-rule <low_to_high | high_to_low | both>] [-threshold value] [-no_shift] [-force_shift] [-location <self | other | parent | fanout>] [-input_supply supply_set_ref] [-output_supply supply_set_ref] [-internal_supply supply_set_ref] [-name_prefix pattern] [-name_suffix pattern] [-instance {{instance_name port_name}*}] [-update] [-use_equivalence [<TRUE | FALSE>]]",
    positional: (1, 1),
    opts: &[
        Opt::value("-domain"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::value("-source"),
        Opt::value("-sink"),
        Opt::optional_bool("-use_functional_equivalence"),
        Opt::value("-applies_to"),
        Opt::value("-applies_to_boundary"),
        Opt::value("-rule"),
        Opt::value("-threshold"),
        Opt::flag("-no_shift"),
        Opt::flag("-force_shift"),
        Opt::value("-location"),
        Opt::value("-input_supply"),
        Opt::value("-output_supply"),
        Opt::value("-internal_supply"),
        Opt::value("-name_prefix"),
        Opt::value("-name_suffix"),
        Opt::value("-instance"),
        Opt::flag("-update"),
        Opt::optional_bool("-use_equivalence"),
    ],
};

const SET_REPEATER: Spec = Spec {
    name: "set_repeater",
    usage: "set_repeater strategy_name -domain domain_name [-elements element_list] [-exclude_elements exclude_list] [-source <source_domain_name | source_supply_ref>] [-sink <sink_domain_name | sink_supply_ref>] [-use_functional_equivalence [<TRUE | FALSE>]] [-applies_to <inputs | outputs | both>] [-applies_to_boundary <lower | upper | both>] [-repeater_supply supply_set_ref] [-name_prefix string] [-name_suffix string] [-instance {{instance_name port_name}*}] [-update] [-use_equivalence [<TRUE | FALSE>]]",
    positional: (1, 1),
    opts: &[
        Opt::value("-domain"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::value("-source"),
        Opt::value("-sink"),
        Opt::optional_bool("-use_functional_equivalence"),
        Opt::value("-applies_to"),
        Opt::value("-applies_to_boundary"),
        Opt::value("-repeater_supply"),
        Opt::value("-name_prefix"),
        Opt::value("-name_suffix"),
        Opt::value("-instance"),
        Opt::flag("-update"),
        Opt::optional_bool("-use_equivalence"),
    ],
};

const SET_RETENTION: Spec = Spec {
    name: "set_retention",
    usage: "set_retention retention_name -domain domain_name [-elements element_list] [-exclude_elements exclude_list] [-retention_supply ret_supply_set] [-no_retention] [-save_signal {logic_net <high | low | posedge | negedge>} -restore_signal {logic_net <high | low | posedge | negedge>}] [-save_condition {boolean_expression}] [-restore_condition {boolean_expression}] [-retention_condition {boolean_expression}] [-use_retention_as_primary] [-parameters {<RET_SUP_COR | NO_RET_SUP_COR | SAV_RES_COR | NO_SAV_RES_COR> *}] [-instance {{instance_name [signal_name]}*}] [-update] [-retention_power_net net_name] [-retention_ground_net net_name]",
    positional: (1, 1),
    opts: &[
        Opt::value("-domain"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::value("-retention_supply"),
        Opt::flag("-no_retention"),
        Opt::value("-save_signal"),
        Opt::value("-restore_signal"),
        Opt::value("-save_condition"),
        Opt::value("-restore_condition"),
        Opt::value("-retention_condition"),
        Opt::flag("-use_retention_as_primary"),
        Opt::value("-parameters"),
        Opt::value("-instance"),
        Opt::flag("-update"),
        Opt::value("-retention_power_net"),
        Opt::value("-retention_ground_net"),
    ],
};

#[allow(
    clippy::many_single_char_names,
    reason = "host, value, names and signal of one option"
)]
fn signal_with_trigger(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    v: &Value,
) -> Result<(Target, Trigger), Exception> {
    let w = names(h, cmd, opt, v)?;
    let [net, level] = w.as_slice() else {
        let msg = format!(
            "`{cmd}`: `{opt} {}` is not `{{logic_net <high | low | posedge | negedge>}}`",
            v.as_str()
        );
        return Err(bad_value(h, &msg));
    };
    let t = signal(h, cmd, net)?;
    let l = trigger(h, cmd, opt, level)?;
    Ok((t, l))
}

/// The options of the kind, and the legacy set.
fn detail(
    h: &mut Host,
    cmd: &str,
    args: &Args,
    kind: StrategyKind,
    domain: &HierPath,
    name: &str,
) -> Result<(Detail, Option<Legacy>), Exception> {
    let mut legacy = None;
    let d = match kind {
        StrategyKind::Isolation => {
            let mut i = Isolation {
                no_isolation: args.has("-no_isolation"),
                force_isolation: args.has("-force_isolation"),
                ..Isolation::default()
            };
            if let Some(v) = args.value("-clamp_value") {
                let mut l = Vec::new();
                for w in names(h, cmd, "-clamp_value", v)? {
                    l.push(clamp(h, cmd, "-clamp_value", &w, false, false)?);
                }
                i.clamp_value = Some(l);
            }
            if let Some(v) = args.value("-isolation_signal") {
                let mut l = Vec::new();
                for w in names(h, cmd, "-isolation_signal", v)? {
                    l.push(signal(h, cmd, &w)?);
                }
                i.isolation_signal = Some(l);
            }
            if let Some(v) = args.value("-isolation_sense") {
                let mut l = Vec::new();
                for w in names(h, cmd, "-isolation_sense", v)? {
                    l.push(choice(
                        h,
                        cmd,
                        "-isolation_sense",
                        &w,
                        &[("high", Sense::High), ("low", Sense::Low)],
                    )?);
                }
                i.isolation_sense = Some(l);
            }
            if let Some(v) = args.value("-isolation_supply") {
                let mut l = Vec::new();
                for w in names(h, cmd, "-isolation_supply", v)? {
                    l.push(supply_ref(h, cmd, &w)?);
                }
                i.isolation_supply = Some(l);
            }
            legacy = legacy_nets(
                h,
                cmd,
                args,
                "isolation",
                domain,
                name,
                i.isolation_supply.is_some(),
                "-isolation_supply",
            )?;
            if let Some(l) = &legacy {
                i.isolation_supply = Some(vec![l.set.clone()]);
            }
            Detail::Isolation(i)
        }
        StrategyKind::LevelShifter => {
            let mut l = LevelShifter {
                no_shift: args.has("-no_shift"),
                force_shift: args.has("-force_shift"),
                ..LevelShifter::default()
            };
            if let Some(v) = args.value("-rule") {
                l.rule = Some(choice(
                    h,
                    cmd,
                    "-rule",
                    v.as_str(),
                    &[
                        ("low_to_high", Rule::LowToHigh),
                        ("high_to_low", Rule::HighToLow),
                        ("both", Rule::Both),
                    ],
                )?);
            }
            if let Some(v) = args.value("-threshold") {
                l.threshold = Some(real(h, cmd, "-threshold", v.as_str())?);
            }
            for (opt, slot) in [
                ("-input_supply", &mut l.input_supply),
                ("-output_supply", &mut l.output_supply),
                ("-internal_supply", &mut l.internal_supply),
            ] {
                if let Some(v) = args.value(opt) {
                    *slot = Some(supply_ref(h, cmd, v.as_str())?);
                }
            }
            Detail::LevelShifter(l)
        }
        StrategyKind::Repeater => {
            let mut r = Repeater::default();
            if let Some(v) = args.value("-repeater_supply") {
                r.repeater_supply = Some(supply_ref(h, cmd, v.as_str())?);
            }
            Detail::Repeater(r)
        }
        StrategyKind::Retention => {
            let mut r = Retention {
                no_retention: args.has("-no_retention"),
                use_retention_as_primary: args.has("-use_retention_as_primary"),
                ..Retention::default()
            };
            if let Some(v) = args.value("-retention_supply") {
                r.retention_supply = Some(supply_ref(h, cmd, v.as_str())?);
            }
            if let Some(v) = args.value("-save_signal") {
                r.save_signal = Some(signal_with_trigger(h, cmd, "-save_signal", v)?);
            }
            if let Some(v) = args.value("-restore_signal") {
                r.restore_signal = Some(signal_with_trigger(h, cmd, "-restore_signal", v)?);
            }
            for (opt, slot) in [
                ("-save_condition", &mut r.save_condition),
                ("-restore_condition", &mut r.restore_condition),
                ("-retention_condition", &mut r.retention_condition),
            ] {
                if let Some(v) = args.value(opt) {
                    *slot = Some(expr(h, cmd, opt, v.as_str())?);
                }
            }
            if let Some(v) = args.value("-parameters") {
                let mut l = Vec::new();
                for w in names(h, cmd, "-parameters", v)? {
                    l.push(choice(
                        h,
                        cmd,
                        "-parameters",
                        &w,
                        &[
                            ("RET_SUP_COR", RetParam::RetSupCor),
                            ("NO_RET_SUP_COR", RetParam::NoRetSupCor),
                            ("SAV_RES_COR", RetParam::SavResCor),
                            ("NO_SAV_RES_COR", RetParam::NoSavResCor),
                        ],
                    )?);
                }
                r.parameters = Some(l);
            }
            legacy = legacy_nets(
                h,
                cmd,
                args,
                "retention",
                domain,
                name,
                r.retention_supply.is_some(),
                "-retention_supply",
            )?;
            if let Some(l) = &legacy {
                r.retention_supply = Some(l.set.clone());
            }
            Detail::Retention(r)
        }
    };
    Ok((d, legacy))
}

/// Checks and records one strategy command.
fn run(interp: &mut I, argv: &[Value], spec: &Spec, kind: StrategyKind) -> MoltResult {
    let args = parse(interp, argv, spec)?;
    let h = host(interp);
    let cmd = spec.name;
    let retention = kind == StrategyKind::Retention;
    let (leaf, name) = strategy_name(h, cmd, args.positional[0].as_str())?;
    let domain = domain(h, cmd, &args)?;
    let update = args.has("-update");
    let mut notes: Vec<String> = Vec::new();

    let elements = opt_elements(h, cmd, &args, "-elements", retention)?;
    let exclude = opt_elements(h, cmd, &args, "-exclude_elements", retention)?;
    let mut s = Strategy {
        kind,
        name: name.clone(),
        domain: domain.clone(),
        at: (h.cmd.file, h.cmd.line),
        elements,
        exclude,
        source: None,
        sink: None,
        diff_supply_only: args.optional_bool("-diff_supply_only"),
        use_functional_equivalence: args.optional_bool("-use_functional_equivalence"),
        applies_to: None,
        applies_to_boundary: None,
        applies_to_clamp: None,
        applies_to_sink_off_clamp: None,
        applies_to_source_off_clamp: None,
        location: None,
        name_prefix: args.value("-name_prefix").map(|v| v.as_str().to_owned()),
        name_suffix: args.value("-name_suffix").map(|v| v.as_str().to_owned()),
        instances: Vec::new(),
        detail: Detail::Repeater(Repeater::default()),
    };
    for (opt, slot) in [("-source", 0), ("-sink", 1)] {
        if let Some(v) = args.value(opt) {
            let e = endpoint(h, cmd, v.as_str())?;
            if slot == 0 {
                s.source = Some(e);
            } else {
                s.sink = Some(e);
            }
        }
    }
    if args.has("-use_equivalence") {
        if args.has("-use_functional_equivalence") {
            let msg = format!(
                "`{cmd}` has `-use_equivalence`, the old name of `-use_functional_equivalence`, and `-use_functional_equivalence` (D.2.2)"
            );
            return Err(h.raise(UPF0110, &msg));
        }
        s.use_functional_equivalence = args.optional_bool("-use_equivalence");
        notes.push(format!(
            "`-use_equivalence` of `{cmd}` is a deprecated option (Annex D); it is read as `-use_functional_equivalence`"
        ));
    }
    if let Some(v) = args.value("-applies_to") {
        s.applies_to = Some(choice(
            h,
            cmd,
            "-applies_to",
            v.as_str(),
            &[
                ("inputs", AppliesTo::Inputs),
                ("outputs", AppliesTo::Outputs),
                ("both", AppliesTo::Both),
            ],
        )?);
    }
    if let Some(v) = args.value("-applies_to_boundary") {
        s.applies_to_boundary = Some(choice(
            h,
            cmd,
            "-applies_to_boundary",
            v.as_str(),
            &[
                ("lower", Boundary::Lower),
                ("upper", Boundary::Upper),
                ("both", Boundary::Both),
            ],
        )?);
    }
    for (opt, slot) in [
        ("-applies_to_clamp", 0),
        ("-applies_to_sink_off_clamp", 1),
        ("-applies_to_source_off_clamp", 2),
    ] {
        if let Some(v) = args.value(opt) {
            let c = Some(clamp(h, cmd, opt, v.as_str(), true, false)?);
            match slot {
                0 => s.applies_to_clamp = c,
                1 => s.applies_to_sink_off_clamp = c,
                _ => s.applies_to_source_off_clamp = c,
            }
        }
    }
    if let Some(v) = args.value("-location") {
        s.location = Some(choice(
            h,
            cmd,
            "-location",
            v.as_str(),
            &[
                ("self", Location::SelfDomain),
                ("other", Location::Other),
                ("parent", Location::Parent),
                ("fanout", Location::Fanout),
            ],
        )?);
    }
    if let Some(v) = args.value("-instance") {
        s.instances = instance_pairs(h, cmd, v, retention)?;
    }
    let (d, legacy) = detail(h, cmd, &args, kind, &domain, &leaf)?;
    s.detail = d;
    if let Some(l) = &legacy {
        notes.push(l.note.clone());
    }

    // Fold into the strategy this command refines (5.10), on a copy.
    let key = (kind, name.clone(), domain.clone());
    let prior = h.strategy.strategies.get(&key).cloned();
    let label = format!(
        "`{}` `{}` of `{}`",
        kind.command(),
        shown(&name),
        shown(&domain)
    );
    let merged = match (prior, update) {
        (None, true) => {
            let msg = format!(
                "`{cmd}`: `-update` for {label}, which no earlier command made in this scope (5.10)"
            );
            return Err(h.raise(UPF0029, &msg));
        }
        (Some(_), false) => {
            let msg = format!(
                "`{cmd}`: {label} is made already; a later command for it needs `-update` (5.10)"
            );
            return Err(h.raise(UPF0030, &msg));
        }
        (None, false) => s.clone(),
        (Some(mut p), true) => {
            if let Err(what) = p.merge(&s) {
                let msg = format!(
                    "`{cmd}`: `{what}` of {label} conflicts with the value of an earlier command (5.10)"
                );
                return Err(h.raise(UPF0031, &msg));
            }
            p
        }
    };
    match merged.problem() {
        Some(Problem::Exclusive(m)) => return Err(h.raise(UPF0111, &m)),
        Some(Problem::Lengths(m)) => return Err(h.raise(UPF0101, &m)),
        None => {}
    }
    if let Some(l) = legacy {
        // An update may repeat the same nets; other nets conflict with the first (5.10).
        match h.strategy.legacy_nets.get(&l.set) {
            Some(prior) if *prior == l.functions => {}
            Some(_) => {
                let msg = format!(
                    "`{cmd}`: the legacy nets of {label} conflict with the nets of an earlier command (5.10)"
                );
                return Err(h.raise(UPF0031, &msg));
            }
            None => {
                h.strategy
                    .legacy_nets
                    .insert(l.set.clone(), l.functions.clone());
                make_set(h, cmd, l.set, false, l.functions)?;
            }
        }
    }
    for n in &notes {
        h.note(UPF0100, n);
    }
    h.strategy.strategies.insert(key, merged);
    h.record(CommandKind::SetStrategy(StrategyCmd {
        update,
        strategy: s,
    }));
    Ok(Value::empty())
}

/// `set_isolation` (6.45).
pub(super) fn set_isolation(interp: &mut I, argv: &[Value]) -> MoltResult {
    run(interp, argv, &SET_ISOLATION, StrategyKind::Isolation)
}

/// `set_level_shifter` (6.46).
pub(super) fn set_level_shifter(interp: &mut I, argv: &[Value]) -> MoltResult {
    run(interp, argv, &SET_LEVEL_SHIFTER, StrategyKind::LevelShifter)
}

/// `set_repeater` (6.49).
pub(super) fn set_repeater(interp: &mut I, argv: &[Value]) -> MoltResult {
    run(interp, argv, &SET_REPEATER, StrategyKind::Repeater)
}

/// `set_retention` (6.50).
pub(super) fn set_retention(interp: &mut I, argv: &[Value]) -> MoltResult {
    run(interp, argv, &SET_RETENTION, StrategyKind::Retention)
}

/// The checks that need every command (an `-update` can still add what a strategy lacks), in
/// the order of the strategies.
pub(crate) fn check_strategies(h: &mut Host) {
    for s in strategies(&h.model) {
        for (opt, why) in s.incomplete() {
            let code = if opt == "-parameters" {
                UPF0113
            } else {
                UPF0112
            };
            let msg = format!(
                "`{}` `{}` of `{}`: `{opt}`: {why}",
                s.kind.command(),
                shown(&s.name),
                shown(&s.domain)
            );
            h.report_at(
                Where {
                    file: s.at.0,
                    line: s.at.1,
                    start: 0,
                    end: 0,
                },
                code,
                &msg,
            );
        }
    }
}

// ---- set_retention_elements --------------------------------------------------------------------

const SET_RETENTION_ELEMENTS: Spec = Spec {
    name: "set_retention_elements",
    usage: "set_retention_elements retention_list_name -elements element_list [-applies_to <required | optional | not_required | not_optional>] [-exclude_elements exclude_list] [-retention_purpose <required | optional>] [-transitive [<TRUE | FALSE>]]",
    positional: (1, 1),
    opts: &[
        Opt::value("-elements"),
        Opt::value("-applies_to"),
        Opt::value("-exclude_elements"),
        Opt::value("-retention_purpose"),
        Opt::optional_bool("-transitive"),
    ],
};

/// `set_retention_elements` (6.51): a named list of elements whose state is kept together.
pub(super) fn set_retention_elements(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_RETENTION_ELEMENTS)?;
    let h = host(interp);
    let cmd = SET_RETENTION_ELEMENTS.name;
    let (_, name) = simple_path(h, cmd, args.positional[0].as_str())?;
    let v = need(h, cmd, &args, "-elements")?;
    let elements = element_list(h, cmd, "-elements", v, true)?;
    let exclude = opt_elements(h, cmd, &args, "-exclude_elements", true)?;
    let applies_to = match args.value("-applies_to") {
        Some(v) => Some(choice(
            h,
            cmd,
            "-applies_to",
            v.as_str(),
            &[
                ("required", RetentionFilter::Required),
                ("optional", RetentionFilter::Optional),
                ("not_required", RetentionFilter::NotRequired),
                ("not_optional", RetentionFilter::NotOptional),
            ],
        )?),
        None => None,
    };
    let purpose = match args.value("-retention_purpose") {
        Some(v) => Some(choice(
            h,
            cmd,
            "-retention_purpose",
            v.as_str(),
            &[
                ("required", Purpose::Required),
                ("optional", Purpose::Optional),
            ],
        )?),
        None => None,
    };
    if h.strategy.lists.contains(&name) {
        let msg = format!(
            "`{cmd}`: the elements list `{}` is made already in this scope (6.51)",
            shown(&name)
        );
        return Err(h.raise(UPF0102, &msg));
    }
    h.strategy.lists.insert(name.clone());
    h.record(CommandKind::SetRetentionElements(RetentionList {
        name,
        elements,
        applies_to,
        exclude,
        purpose,
        transitive: args.optional_bool("-transitive"),
    }));
    Ok(Value::empty())
}

// ---- set_partial_on_translation, name_format ----------------------------------------------------

const SET_PARTIAL_ON_TRANSLATION: Spec = Spec {
    name: "set_partial_on_translation",
    usage: "set_partial_on_translation <OFF | FULL_ON>",
    positional: (1, 1),
    opts: &[],
};

/// `set_partial_on_translation` (6.47): gives the setting.
pub(super) fn set_partial_on_translation(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_PARTIAL_ON_TRANSLATION)?;
    let h = host(interp);
    let cmd = SET_PARTIAL_ON_TRANSLATION.name;
    let v = choice(
        h,
        cmd,
        "the translation",
        args.positional[0].as_str(),
        &[("OFF", PartialOn::Off), ("FULL_ON", PartialOn::FullOn)],
    )?;
    if let Some(prior) = h.strategy.partial_on
        && prior != v
    {
        let msg = format!(
            "`{cmd}`: `{}` after `{}` in the same UPF description (6.47)",
            args.positional[0].as_str(),
            if prior == PartialOn::Off {
                "OFF"
            } else {
                "FULL_ON"
            }
        );
        return Err(h.raise(UPF0103, &msg));
    }
    h.strategy.partial_on = Some(v);
    h.record(CommandKind::SetPartialOnTranslation(v));
    Ok(Value::from(if v == PartialOn::Off {
        "OFF"
    } else {
        "FULL_ON"
    }))
}

const NAME_FORMAT: Spec = Spec {
    name: "name_format",
    usage: "name_format [-isolation_prefix pattern] [-isolation_suffix pattern] [-level_shift_prefix pattern] [-level_shift_suffix pattern] [-implicit_supply_suffix string] [-implicit_logic_prefix string] [-implicit_logic_suffix string]",
    positional: (0, 0),
    opts: &[
        Opt::value("-isolation_prefix"),
        Opt::value("-isolation_suffix"),
        Opt::value("-level_shift_prefix"),
        Opt::value("-level_shift_suffix"),
        Opt::value("-implicit_supply_suffix"),
        Opt::value("-implicit_logic_prefix"),
        Opt::value("-implicit_logic_suffix"),
    ],
};

/// `name_format` (6.38). No option resets the formats to their defaults; an affix that is
/// given again without a reset is an error.
pub(super) fn name_format(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &NAME_FORMAT)?;
    let h = host(interp);
    let cmd = NAME_FORMAT.name;
    let mut f = NameFormat::default();
    let mut given: Vec<&'static str> = Vec::new();
    for o in NAME_FORMAT.opts {
        let Some(v) = args.value(o.name) else {
            continue;
        };
        if h.strategy.affixes.contains(o.name) {
            let msg = format!(
                "`{cmd}`: `{}` is given again; an affix is given once until `name_format` without options resets the formats (6.38)",
                o.name
            );
            return Err(h.raise(UPF0105, &msg));
        }
        given.push(o.name);
        let text = Some(v.as_str().to_owned());
        match o.name {
            "-isolation_prefix" => f.isolation_prefix = text,
            "-isolation_suffix" => f.isolation_suffix = text,
            "-level_shift_prefix" => f.level_shift_prefix = text,
            "-level_shift_suffix" => f.level_shift_suffix = text,
            "-implicit_supply_suffix" => f.implicit_supply_suffix = text,
            "-implicit_logic_prefix" => f.implicit_logic_prefix = text,
            _ => f.implicit_logic_suffix = text,
        }
    }
    if given.is_empty() {
        h.strategy.affixes.clear();
    } else {
        h.strategy.affixes.extend(given);
    }
    h.record(CommandKind::NameFormat(f));
    Ok(Value::empty())
}

// ---- the mappings ------------------------------------------------------------------------------

/// The strategy of one of `kinds` named `text` in `domain`, or [`UPF0107`]. The name of a
/// strategy is unique in its domain (5.3.3.3), whatever the scope of the command.
fn find_strategy(
    h: &mut Host,
    cmd: &str,
    kinds: &[StrategyKind],
    text: &str,
    domain: &HierPath,
) -> Result<(StrategyKind, HierPath), Exception> {
    if let Ok(leaf) = seg(text) {
        let name = HierPath::root().join(leaf);
        for k in kinds {
            if h.strategy
                .strategies
                .contains_key(&(*k, name.clone(), domain.clone()))
            {
                return Ok((*k, name));
            }
        }
    }
    let what: Vec<&str> = kinds.iter().map(|k| k.command()).collect();
    let msg = format!(
        "`{cmd}`: `{text}` is no strategy of {} for the domain `{}`",
        what.join(" or "),
        shown(domain)
    );
    Err(h.raise(UPF0107, &msg))
}

fn port_map(h: &mut Host, cmd: &str, v: &Value) -> Result<Vec<PortMap>, Exception> {
    Ok(pairs(h, cmd, "-port_map", v, 2..=2)?
        .into_iter()
        .map(|mut w| {
            let net_ref = w.pop().unwrap_or_default();
            PortMap {
                port: w.pop().unwrap_or_default(),
                net_ref,
            }
        })
        .collect())
}

const MAP_REPEATER_CELL: Spec = Spec {
    name: "map_repeater_cell",
    usage: "map_repeater_cell repeater_strategy_name -domain domain_name [-elements element_list] [-exclude_elements exclude_list] [-lib_cells lib_cell_list]",
    positional: (1, 1),
    opts: &[
        Opt::value("-domain"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::value("-lib_cells"),
    ],
};

/// `map_repeater_cell` (6.36).
pub(super) fn map_repeater_cell(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &MAP_REPEATER_CELL)?;
    let h = host(interp);
    let cmd = MAP_REPEATER_CELL.name;
    let domain = domain(h, cmd, &args)?;
    let (_, strategy) = find_strategy(
        h,
        cmd,
        &[StrategyKind::Repeater],
        args.positional[0].as_str(),
        &domain,
    )?;
    let elements = opt_elements(h, cmd, &args, "-elements", false)?;
    if elements.as_ref().is_some_and(Vec::is_empty) {
        let msg = format!("`{cmd}`: `-elements` is an empty list (6.36)");
        return Err(bad_value(h, &msg));
    }
    let exclude = opt_elements(h, cmd, &args, "-exclude_elements", false)?;
    let lib_cells = match args.value("-lib_cells") {
        Some(v) => Some(cell_names(h, cmd, "-lib_cells", v)?),
        None => None,
    };
    h.record(CommandKind::MapRepeaterCell(MapRepeater {
        strategy,
        domain,
        elements,
        exclude,
        lib_cells,
    }));
    Ok(Value::empty())
}

const MAP_RETENTION_CELL: Spec = Spec {
    name: "map_retention_cell",
    usage: "map_retention_cell retention_name_list -domain domain_name [-elements element_list] [-exclude_elements exclude_list] [-lib_cells lib_cell_list] [-lib_cell_type lib_cell_type] [-lib_model_name name -port_map {{port_name net_ref} *}]",
    positional: (1, 1),
    opts: &[
        Opt::value("-domain"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::value("-lib_cells"),
        Opt::value("-lib_cell_type"),
        Opt::value("-lib_model_name"),
        Opt::value("-port_map"),
    ],
};

/// `map_retention_cell` (6.37).
pub(super) fn map_retention_cell(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &MAP_RETENTION_CELL)?;
    let h = host(interp);
    let cmd = MAP_RETENTION_CELL.name;
    let domain = domain(h, cmd, &args)?;
    let list = words(h, cmd, "the retention strategy list", &args.positional[0])?;
    if list.is_empty() {
        let msg = format!("`{cmd}`: the list of retention strategies is empty (6.37)");
        return Err(bad_value(h, &msg));
    }
    let mut strategies = Vec::new();
    for n in &list {
        strategies.push(find_strategy(h, cmd, &[StrategyKind::Retention], n, &domain)?.1);
    }
    if !(args.has("-lib_cells") || args.has("-lib_cell_type") || args.has("-lib_model_name")) {
        let msg = format!(
            "`{cmd}` needs one of `-lib_cells`, `-lib_cell_type` and `-lib_model_name` (6.37, Table 8)"
        );
        return Err(h.raise(UPF0112, &msg));
    }
    if args.has("-lib_model_name") != args.has("-port_map") {
        let (have, miss) = if args.has("-port_map") {
            ("-port_map", "-lib_model_name")
        } else {
            ("-lib_model_name", "-port_map")
        };
        let msg = format!("`{cmd}`: `{have}` needs `{miss}` (6.37)");
        return Err(h.raise(UPF0112, &msg));
    }
    let elements = opt_elements(h, cmd, &args, "-elements", true)?;
    let exclude = opt_elements(h, cmd, &args, "-exclude_elements", true)?;
    let lib_cells = match args.value("-lib_cells") {
        Some(v) => Some(cell_names(h, cmd, "-lib_cells", v)?),
        None => None,
    };
    let port_map = match args.value("-port_map") {
        Some(v) => Some(port_map(h, cmd, v)?),
        None => None,
    };
    h.record(CommandKind::MapRetentionCell(MapRetention {
        strategies,
        domain,
        elements,
        exclude,
        lib_cells,
        lib_cell_type: args.value("-lib_cell_type").map(|v| v.as_str().to_owned()),
        lib_model_name: args.value("-lib_model_name").map(|v| v.as_str().to_owned()),
        port_map,
    }));
    Ok(Value::empty())
}

const USE_INTERFACE_CELL: Spec = Spec {
    name: "use_interface_cell",
    usage: "use_interface_cell interface_implementation_name -strategy list_of_isolation_level_shifter_strategies -domain domain_name -lib_cells lib_cell_list [-port_map {{port net_ref} *}] [-elements element_list] [-exclude_elements exclude_list] [-applies_to_clamp <0 | 1 | any | Z | latch | value>] [-update_any <0 | 1 | known | Z | latch | value>] [-force_function] [-inverter_supply_set list]",
    positional: (1, 1),
    opts: &[
        Opt::value("-strategy"),
        Opt::value("-domain"),
        Opt::value("-lib_cells"),
        Opt::value("-port_map"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::value("-applies_to_clamp"),
        Opt::value("-update_any"),
        Opt::flag("-force_function"),
        Opt::value("-inverter_supply_set"),
    ],
};

/// `use_interface_cell` (6.59). `-update_any` is deprecated and Annex D gives no replacement:
/// it is kept as written, with a note.
pub(super) fn use_interface_cell(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &USE_INTERFACE_CELL)?;
    let h = host(interp);
    let cmd = USE_INTERFACE_CELL.name;
    let name = simple_name(h, cmd, args.positional[0].as_str())?;
    let sv = need(h, cmd, &args, "-strategy")?;
    let domain = domain(h, cmd, &args)?;
    let lv = need(h, cmd, &args, "-lib_cells")?;
    let lib_cells = cell_names(h, cmd, "-lib_cells", lv)?;
    let list = names(h, cmd, "-strategy", sv)?;
    if list.is_empty() {
        let msg = format!("`{cmd}`: `-strategy` is an empty list (6.59)");
        return Err(bad_value(h, &msg));
    }
    let (mut iso, mut ls) = (0, 0);
    let mut strategies = Vec::new();
    for n in &list {
        let (k, p) = find_strategy(
            h,
            cmd,
            &[StrategyKind::Isolation, StrategyKind::LevelShifter],
            n,
            &domain,
        )?;
        if k == StrategyKind::Isolation {
            iso += 1;
        } else {
            ls += 1;
        }
        strategies.push(p);
    }
    if iso > 1 || ls > 1 {
        let msg = format!(
            "`{cmd}`: `-strategy` has more than one {} strategy; one isolation and one level-shifter strategy at most (6.59)",
            if iso > 1 {
                "isolation"
            } else {
                "level-shifter"
            }
        );
        return Err(bad_value(h, &msg));
    }
    let port_map = match args.value("-port_map") {
        Some(v) => Some(port_map(h, cmd, v)?),
        None => None,
    };
    let elements = opt_elements(h, cmd, &args, "-elements", false)?;
    let exclude = opt_elements(h, cmd, &args, "-exclude_elements", false)?;
    let applies_to_clamp = match args.value("-applies_to_clamp") {
        Some(v) => Some(clamp(h, cmd, "-applies_to_clamp", v.as_str(), true, false)?),
        None => None,
    };
    let update_any = match args.value("-update_any") {
        Some(v) => Some(clamp(h, cmd, "-update_any", v.as_str(), false, true)?),
        None => None,
    };
    let inverter_supply_set = match args.value("-inverter_supply_set") {
        Some(v) => {
            let mut l = Vec::new();
            for w in names(h, cmd, "-inverter_supply_set", v)? {
                l.push(supply_ref(h, cmd, &w)?);
            }
            Some(l)
        }
        None => None,
    };
    if update_any.is_some() {
        h.note(
            UPF0104,
            &format!(
                "`-update_any` of `{cmd}` is a deprecated option (6.59) and Annex D gives no replacement; it is kept as written"
            ),
        );
    }
    h.record(CommandKind::UseInterfaceCell(UseInterfaceCell {
        name,
        strategies,
        domain,
        lib_cells,
        port_map,
        elements,
        exclude,
        applies_to_clamp,
        update_any,
        force_function: args.has("-force_function"),
        inverter_supply_set,
    }));
    Ok(Value::empty())
}
