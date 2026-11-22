//! Power models: `define_power_model` (6.28), the legacy `begin_power_model` and
//! `end_power_model` (6.11, 6.30, D.2.3.4, D.2.3.7), `apply_power_model` (6.9) and
//! `add_parameter` (6.3).
//!
//! A power model is kept as the text of its commands. `apply_power_model` runs the text in the
//! scope of each instance, as `load_upf -scope` runs a file (8.3.1 a): the current scope, the
//! design top instance and the design top module are the instance and its module, and are
//! restored when the commands end, also on an error. The commands run with
//! `Host::states.in_power_model` set, so `-power_expr` is valid there (6.5.5). The legacy form is
//! collected by `run_text` (the commands between the two are not run) and rewritten into the
//! same record.

use std::collections::{BTreeMap, BTreeSet};

use sc_core::hier_name::HierPath;
use sc_tclcore::{Exception, MoltResult, Value};

use crate::cmd::strategy::{choice, need, pairs};
use crate::cmd::supply::{
    bad_value, parse_ref, ref_in, require_set, rewritten, simple_name, words,
};
use crate::cmd::{Opt, Spec, parse};
use crate::codes::{
    UPF0035, UPF0044, UPF0128, UPF0129, UPF0130, UPF0131, UPF0132, UPF0133, UPF0134, UPF0135,
    UPF0136, UPF0137, UPF0138, UPF0145, UPF0146,
};
use crate::interp::{Host, I, host};
use crate::load::{check_scope, name_error};
use crate::model::{ApplyPowerModel, CommandKind, ParamType, Parameter, PowerModelDef};
use crate::scope::Scope;
use crate::view::ObjectKind;

/// A `begin_power_model` that has not ended.
pub(crate) struct Open {
    pub name: String,
    pub for_models: Vec<String>,
    pub body: String,
    /// The index into `Model::files` of the file that began it.
    pub file: u32,
    pub at: crate::interp::Where,
}

/// The parameters of the power model that runs now.
#[derive(Default)]
struct Frame {
    /// The `-parameters` of the apply command.
    overrides: BTreeMap<String, String>,
    /// The parameters `add_parameter` defined.
    defined: BTreeSet<String>,
}

/// What the power model commands made so far.
#[derive(Default)]
pub(crate) struct PowerModelIndex {
    defs: BTreeMap<String, PowerModelDef>,
    /// The instances a power model was applied to.
    pub(crate) applied: BTreeSet<HierPath>,
    /// The legacy model that is open.
    pub(crate) open: Option<Open>,
    /// Whether the top-level command that runs now is the `begin_power_model` itself, so the
    /// commands up to `end_power_model` can be collected from the text of the file.
    pub(crate) direct: bool,
    /// The instances of the design by module, built on the first `apply_power_model` without
    /// `-elements`.
    by_model: Option<BTreeMap<crate::view::Name, Vec<HierPath>>>,
    frame: Option<Frame>,
}

/// The first word of the text of a command.
pub(crate) fn first_word(text: &str) -> &str {
    let t = text.trim_start();
    let end = t
        .find(|c: char| c.is_whitespace() || c == ';')
        .unwrap_or(t.len());
    &t[..end]
}

/// Whether a power model definition is not allowed now.
fn nested(h: &mut Host, cmd: &str) -> Option<Exception> {
    if h.applying.is_some() {
        let msg =
            format!("`{cmd}` inside a power model: a power model has no nested definition (6.28)");
        return Some(h.raise(UPF0129, &msg));
    }
    None
}

const DEFINE_POWER_MODEL: Spec = Spec {
    name: "define_power_model",
    usage: "define_power_model power_model_name [-for model_list] { UPF_commands }",
    positional: (2, 2),
    opts: &[Opt::value("-for")],
};

fn make_def(
    h: &mut Host,
    cmd: &str,
    name: &str,
    for_models: Option<&Value>,
    body: String,
) -> Result<PowerModelDef, Exception> {
    let name = simple_name(h, cmd, name)?;
    if h.pmodels.defs.contains_key(&name) {
        let msg = format!("`{cmd}`: the power model `{name}` is defined already (6.28)");
        return Err(h.raise(UPF0128, &msg));
    }
    let for_models = match for_models {
        Some(v) => {
            let l = words(h, cmd, "`-for`", v)?;
            if l.is_empty() || l.iter().any(String::is_empty) {
                let msg = format!("`{cmd}`: `-for` is empty or has an empty model name");
                return Err(bad_value(h, &msg));
            }
            l
        }
        None => Vec::new(),
    };
    Ok(PowerModelDef {
        name,
        for_models,
        body,
    })
}

/// `define_power_model` (6.28).
pub(super) fn define_power_model(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &DEFINE_POWER_MODEL)?;
    let h = host(interp);
    let cmd = DEFINE_POWER_MODEL.name;
    if let Some(e) = nested(h, cmd) {
        return Err(e);
    }
    let body = args.positional[1].as_str().to_owned();
    // A definition among the commands of the body is refused now, not when the model is applied
    // (6.28); one that a procedure or `if` of the body would run is met when it runs.
    for c in crate::split::commands(&body) {
        let first = first_word(&body[c.start..c.end]);
        if first == "define_power_model" || first == "begin_power_model" {
            let msg = format!(
                "`{first}` inside the body of `define_power_model`: a power model has no nested definition (6.28)"
            );
            return Err(h.raise(UPF0129, &msg));
        }
    }
    let def = make_def(
        h,
        cmd,
        args.positional[0].as_str(),
        args.value("-for"),
        body,
    )?;
    h.pmodels.defs.insert(def.name.clone(), def.clone());
    h.record(CommandKind::DefinePowerModel(def));
    Ok(Value::from(1))
}

const BEGIN_POWER_MODEL: Spec = Spec {
    name: "begin_power_model",
    usage: "begin_power_model power_model_name [-for model_list]",
    positional: (1, 1),
    opts: &[Opt::value("-for")],
};

/// `begin_power_model` (6.11, D.2.3.4): opens a model; `run_text` collects the commands of the
/// file up to `end_power_model`.
pub(super) fn begin_power_model(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &BEGIN_POWER_MODEL)?;
    let h = host(interp);
    let cmd = BEGIN_POWER_MODEL.name;
    if let Some(e) = nested(h, cmd) {
        return Err(e);
    }
    if !h.pmodels.direct {
        let msg = "`begin_power_model` is read only as a command of a file, not inside a procedure, loop, `if`, `eval` or `catch`: the power model is the text up to the next `end_power_model` of the file (6.11, 6.30)";
        return Err(h.raise(UPF0146, msg));
    }
    // The name and the `-for` list are checked now; the definition is made at the end.
    let def = make_def(
        h,
        cmd,
        args.positional[0].as_str(),
        args.value("-for"),
        String::new(),
    )?;
    h.pmodels.open = Some(Open {
        name: def.name,
        for_models: def.for_models,
        body: String::new(),
        file: h.cmd.file,
        at: h.cmd,
    });
    Ok(Value::from(1))
}

const END_POWER_MODEL: Spec = Spec {
    name: "end_power_model",
    usage: "end_power_model",
    positional: (0, 0),
    opts: &[],
};

/// `end_power_model` (6.30, D.2.3.7): ends the open model, read as `define_power_model`.
pub(super) fn end_power_model(interp: &mut I, argv: &[Value]) -> MoltResult {
    parse(interp, argv, &END_POWER_MODEL)?;
    let h = host(interp);
    let Some(open) = h.pmodels.open.take() else {
        return Err(h.raise(
            UPF0137,
            "`end_power_model` without an open `begin_power_model` in the file (6.30)",
        ));
    };
    let def = PowerModelDef {
        name: open.name,
        for_models: open.for_models,
        body: open.body,
    };
    h.pmodels.defs.insert(def.name.clone(), def.clone());
    rewritten(h, "begin_power_model", "`define_power_model`");
    h.record(CommandKind::DefinePowerModel(def));
    Ok(Value::from(1))
}

/// The error of a nested definition met by the collector of `run_text`, or `None` if the
/// command text belongs to the body.
#[allow(
    clippy::option_option,
    reason = "None is no text, Some(None) is a read that found no error"
)]
pub(crate) fn collect(h: &mut Host, text: &str) -> Option<Option<Exception>> {
    h.pmodels.open.as_ref()?;
    let first = first_word(text);
    if first == "end_power_model" {
        return None;
    }
    if first == "begin_power_model" || first == "define_power_model" {
        let msg = format!(
            "`{first}` inside `begin_power_model`: a power model has no nested definition (6.28)"
        );
        return Some(Some(h.raise(UPF0129, &msg)));
    }
    if let Some(o) = h.pmodels.open.as_mut() {
        o.body.push_str(text);
        o.body.push('\n');
    }
    Some(None)
}

/// The end of a file with a power model open that this file began (6.30).
pub(crate) fn unended(h: &mut Host, file: u32) -> Option<Exception> {
    let open = h.pmodels.open.as_ref().filter(|o| o.file == file)?;
    let (name, at) = (open.name.clone(), open.at);
    h.pmodels.open = None;
    let msg =
        format!("`begin_power_model {name}` has no `end_power_model` in its file (6.11, 6.30)");
    Some(h.raise_at(at, UPF0138, &msg, None))
}

const ADD_PARAMETER: Spec = Spec {
    name: "add_parameter",
    usage: "add_parameter parameter_name [-type <buildtime | runtime | rate>] -default value [-description string]",
    positional: (1, 1),
    opts: &[
        Opt::value("-type"),
        Opt::value("-default"),
        Opt::value("-description"),
    ],
};

/// `add_parameter` (6.3): a Tcl variable of the power model, or a parameter of a system-level
/// model.
pub(super) fn add_parameter(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &ADD_PARAMETER)?;
    let h = host(interp);
    let cmd = ADD_PARAMETER.name;
    let name = args.positional[0].as_str().to_owned();
    if h.pmodels.frame.is_none() {
        let msg =
            format!("`{cmd} {name}` outside a power model that `apply_power_model` runs (6.3)");
        return Err(h.raise(UPF0134, &msg));
    }
    let Some(default) = args.value("-default").map(|v| v.as_str().to_owned()) else {
        let msg = format!("`{cmd} {name}` needs `-default` (6.3 b)");
        return Err(h.raise(UPF0035, &msg));
    };
    let param_type = match args.value("-type") {
        None => None,
        Some(v) => Some(choice(
            h,
            cmd,
            "-type",
            v.as_str(),
            &[
                ("buildtime", ParamType::Buildtime),
                ("runtime", ParamType::Runtime),
                ("rate", ParamType::Rate),
            ],
        )?),
    };
    let Some(frame) = h.pmodels.frame.as_mut() else {
        return Ok(Value::from(1));
    };
    if !frame.defined.insert(name.clone()) {
        let msg = format!(
            "`{cmd}`: the parameter `{name}` is defined in the power model already (6.3 a)"
        );
        return Err(h.raise(UPF0135, &msg));
    }
    let value = frame
        .overrides
        .get(&name)
        .cloned()
        .unwrap_or_else(|| default.clone());
    if param_type.is_none()
        && let Err(e) = interp.set_scalar(&name, Value::from(value.as_str()))
    {
        let msg = format!(
            "`{cmd}`: `{name}` is no variable name: {}",
            e.value().as_str()
        );
        return Err(bad_value(host(interp), &msg));
    }
    host(interp).record(CommandKind::AddParameter(Parameter {
        name,
        param_type,
        default,
        description: args.value("-description").map(|v| v.as_str().to_owned()),
    }));
    Ok(Value::from(1))
}

const APPLY_POWER_MODEL: Spec = Spec {
    name: "apply_power_model",
    usage: "apply_power_model power_model_name [-elements instance_name_list] [-supply_map {{instance_scope_supply_set current_scope_supply_set}*}] [-port_map {{instance_scope_logic_port current_scope_logic_net}*}] [-parameters {{power_model_parameter design_object}*}]",
    positional: (1, 1),
    opts: &[
        Opt::value("-elements"),
        Opt::value("-supply_map"),
        Opt::value("-port_map"),
        Opt::value("-parameters"),
    ],
};

/// The module of the instance at `abs`, a scope or a leaf cell instance.
fn module_at(h: &mut Host, text: &str, abs: &HierPath) -> Result<String, Exception> {
    if abs.is_root() {
        return Ok(h.view.module_of(crate::view::ScopeId(0)).to_owned());
    }
    match check_scope(h.view.as_ref(), abs) {
        Ok(m) => Ok(m),
        Err((code, msg)) => {
            // A leaf cell instance is no scope, but a power model applies to a macro (6.28).
            let Some((parent, leaf)) = abs.split_leaf() else {
                return Err(h.raise(code, &msg));
            };
            if let Some(s) = h.view.scope(&parent)
                && let Ok(i) = h
                    .view
                    .objects(s, ObjectKind::Instance)
                    .binary_search_by(|n| n.as_ref().cmp(leaf))
                && let Some(m) = h.view.instance_modules(s).get(i)
            {
                return Ok(m.to_string());
            }
            let _ = text;
            Err(h.raise(code, &msg))
        }
    }
}

/// The instances of the models `models` below `from`, sorted by path; it does not look below an
/// instance it found. The table of the instances by model is built once per read (linear in the
/// design, in parallel); a call then costs two binary searches per model and the size of the
/// answer, never a walk of the subtree.
fn instances_of(h: &mut Host, from: &HierPath, models: &[&str]) -> Vec<HierPath> {
    if h.view.scope(from).is_none() {
        return Vec::new();
    }
    if h.pmodels.by_model.is_none() {
        let t = crate::find::instances_by_model(h.view.as_ref(), h.threads);
        h.pmodels.by_model = Some(t);
    }
    let Some(table) = h.pmodels.by_model.as_ref() else {
        return Vec::new();
    };
    let mut found: Vec<&HierPath> = Vec::new();
    for m in models {
        let Some(list) = table.get(*m) else { continue };
        // The paths below `from` follow `from` in the order of the paths, in one run.
        let start = list.partition_point(|p| p <= from);
        found.extend(
            list[start..]
                .iter()
                .take_while(|p| crate::find::is_below(p, from)),
        );
    }
    found.sort();
    found.dedup();
    let mut out: Vec<HierPath> = Vec::new();
    for p in found {
        if out.last().is_some_and(|k| crate::find::is_below(p, k)) {
            continue;
        }
        out.push(p.clone());
    }
    out
}

/// Runs `body` in the scope of `abs` for the model `name`; the scope, the model name and the
/// parameter frame are restored at the end.
fn run_body(
    interp: &mut I,
    name: &str,
    abs: &HierPath,
    module: &str,
    body: &str,
    overrides: &BTreeMap<String, String>,
) -> Result<BTreeSet<String>, Exception> {
    let h = host(interp);
    let saved_scope = std::mem::replace(
        &mut h.scope,
        Scope {
            current: abs.clone(),
            top_instance: abs.clone(),
            top_module: module.to_owned(),
        },
    );
    let saved_applying = h.applying.replace(name.to_owned());
    let saved_in = std::mem::replace(&mut h.states.in_power_model, true);
    let saved_frame = h.pmodels.frame.replace(Frame {
        overrides: overrides.clone(),
        defined: BTreeSet::new(),
    });
    // The body has a variable frame of its own, as a procedure has (6.28): it sees none of the
    // variables of the caller, and the caller sees none of its own.
    interp.push_scope();
    let r = interp.eval_value(&Value::from(body));
    interp.pop_scope();
    let h = host(interp);
    let frame = std::mem::replace(&mut h.pmodels.frame, saved_frame);
    h.states.in_power_model = saved_in;
    h.applying = saved_applying;
    h.scope = saved_scope;
    r?;
    Ok(frame.map(|f| f.defined).unwrap_or_default())
}

/// `apply_power_model` (6.9).
#[allow(clippy::too_many_lines)]
pub(super) fn apply_power_model(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &APPLY_POWER_MODEL)?;
    let h = host(interp);
    let cmd = APPLY_POWER_MODEL.name;
    let model = args.positional[0].as_str().to_owned();
    let Some(def) = h.pmodels.defs.get(&model).cloned() else {
        let msg =
            format!("`{cmd}`: `{model}` is no power model that an earlier command defined (6.9)");
        return Err(h.raise(UPF0130, &msg));
    };
    let models = def.models();
    let supply_map = match args.value("-supply_map") {
        Some(v) => pairs(h, cmd, "-supply_map", v, 2..=2)?,
        None => Vec::new(),
    };
    let port_map = match args.value("-port_map") {
        Some(v) => pairs(h, cmd, "-port_map", v, 2..=2)?,
        None => Vec::new(),
    };
    let parameters = match args.value("-parameters") {
        Some(v) => pairs(h, cmd, "-parameters", v, 2..=2)?,
        None => Vec::new(),
    };
    // The instances.
    let mut targets: Vec<(HierPath, String)> = Vec::new();
    if let Some(v) = args.value("-elements") {
        let list = words(h, cmd, "`-elements`", v)?;
        for t in list {
            let abs = match h.scope.resolve(&t) {
                Ok(p) => p,
                Err(e) => return Err(name_error(h, &t, &e)),
            };
            let module = module_at(h, &t, &abs)?;
            if !models.contains(&module.as_str()) {
                let msg = format!(
                    "`{cmd}`: the instance `{t}` is of `{module}`, not of {} (6.9)",
                    models.join(", ")
                );
                return Err(h.raise(UPF0132, &msg));
            }
            targets.push((abs, module));
        }
    } else {
        let from = h.scope.current.clone();
        for abs in instances_of(h, &from, &models) {
            let module = module_at(h, "", &abs)?;
            targets.push((abs, module));
        }
        if targets.is_empty() {
            h.note(
                UPF0145,
                &format!(
                    "`{cmd} {model}` has no `-elements` and the design has no instance of {} below the current scope",
                    models.join(", ")
                ),
            );
        }
    }
    for (abs, _) in &targets {
        if h.pmodels.applied.contains(abs) || h.scoped.contains(abs) {
            let msg = format!(
                "`{cmd}`: `/{}` has a power model or a file of `load_upf -scope` already (6.9)",
                abs.as_flat()
            );
            return Err(h.raise(UPF0131, &msg));
        }
    }
    let mut seen = BTreeSet::new();
    for (abs, _) in &targets {
        if !seen.insert(abs.clone()) {
            let msg = format!("`{cmd}`: `/{}` is named twice (6.9)", abs.as_flat());
            return Err(h.raise(UPF0131, &msg));
        }
    }
    let overrides: BTreeMap<String, String> = parameters
        .iter()
        .map(|p| (p[0].clone(), p[1].clone()))
        .collect();
    let current = h.scope.clone();
    let mut applied = Vec::new();
    for (abs, module) in &targets {
        host(interp).pmodels.applied.insert(abs.clone());
        let defined = run_body(interp, &model, abs, module, &def.body, &overrides)?;
        let h = host(interp);
        for p in &parameters {
            if !defined.contains(&p[0]) {
                let msg = format!(
                    "`{cmd}`: `-parameters` names `{}`, which `{model}` does not define with `add_parameter` (6.9)",
                    p[0]
                );
                return Err(h.raise(UPF0133, &msg));
            }
        }
        // The maps imply `associate_supply_set` and `connect_*` commands (6.9): both sides
        // have to be there.
        let inst = Scope {
            current: abs.clone(),
            top_instance: abs.clone(),
            top_module: module.clone(),
        };
        for p in &supply_map {
            let inner = ref_in(&inst, &p[0]);
            let outer = parse_ref_in(h, &current, &p[1]);
            let (Ok(inner), Ok(outer)) = (inner, outer) else {
                let msg = format!(
                    "`{cmd}`: the pair `{} {}` of `-supply_map` is not a pair of names (6.9)",
                    p[0], p[1]
                );
                return Err(h.raise(UPF0136, &msg));
            };
            if !inner.handle.is_empty() || h.domains_has(&inner.path) {
                crate::cmd::domain::check_handle(h, cmd, &inner)?;
            }
            require_set(h, cmd, &outer)?;
        }
        for p in &port_map {
            check_port_pair(h, cmd, &inst, &current, p)?;
        }
        applied.push(abs.clone());
    }
    let h = host(interp);
    h.record(CommandKind::ApplyPowerModel(ApplyPowerModel {
        model,
        instances: applied,
        elements_given: args.has("-elements"),
        supply_map: supply_map
            .into_iter()
            .map(|p| (p[0].clone(), p[1].clone()))
            .collect(),
        port_map: port_map
            .into_iter()
            .map(|p| (p[0].clone(), p[1].clone()))
            .collect(),
        parameters: parameters
            .into_iter()
            .map(|p| (p[0].clone(), p[1].clone()))
            .collect(),
    }));
    let _ = need;
    let _ = parse_ref;
    Ok(Value::from(1))
}

fn parse_ref_in(
    _h: &mut Host,
    scope: &Scope,
    text: &str,
) -> Result<crate::model::Ref, crate::scope::NameError> {
    ref_in(scope, text)
}

/// The kinds of object a name can be in a port map.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Side {
    Supply,
    Logic,
}

/// A pair of `-port_map`: the port of the instance scope and the net of the current scope. Both
/// are supply or both are logic (6.9).
fn check_port_pair(
    h: &mut Host,
    cmd: &str,
    inst: &Scope,
    current: &Scope,
    pair: &[String],
) -> Result<(), Exception> {
    let side_of = |h: &Host, scope: &Scope, text: &str, net: bool| -> Option<Side> {
        let r = ref_in(scope, text).ok()?;
        if crate::cmd::supply::made_kind(h, &r.path).is_some() {
            return Some(Side::Supply);
        }
        let (parent, leaf) = r.path.split_leaf()?;
        let ov = h.overlay();
        let logic = ov.port(&parent, leaf).is_some() || (net && ov.net(&parent, leaf));
        let design_supply = crate::cmd::supply::design_has(
            h.view.as_ref(),
            &r.path,
            &[ObjectKind::Port, ObjectKind::Net],
        );
        if logic || design_supply {
            Some(Side::Logic)
        } else {
            None
        }
    };
    let outer = side_of(h, current, &pair[1], true);
    let Some(outer) = outer else {
        let msg = format!(
            "`{cmd}`: `{}` of the pair `{} {}` of `-port_map` is no net or port of the current scope",
            pair[1], pair[0], pair[1]
        );
        return Err(h.raise(UPF0044, &msg));
    };
    if let Some(inner) = side_of(h, inst, &pair[0], false)
        && inner != outer
    {
        let msg = format!(
            "`{cmd}`: the pair `{} {}` of `-port_map` joins a {} port with a {} net (6.9)",
            pair[0],
            pair[1],
            if inner == Side::Supply {
                "supply"
            } else {
                "logic"
            },
            if outer == Side::Supply {
                "supply"
            } else {
                "logic"
            },
        );
        return Err(h.raise(UPF0136, &msg));
    }
    Ok(())
}

impl Host {
    /// Whether the file made the domain at `path`.
    pub(crate) fn domains_has(&self, path: &HierPath) -> bool {
        crate::cmd::domain::is_domain(self, path)
    }
}
