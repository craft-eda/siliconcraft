//! `set_design_attributes` (6.41) and `set_port_attributes` (6.48).
//!
//! The commands have an immediate effect (8.3.2 a 2): a hard or soft macro mark is seen by the
//! leaf test of the `find_objects` that follows. Which attribute wins for a port is decided by
//! [`crate::resolve()`] (5.7.7); the command only checks and records.

use craft_core::hier_name::HierPath;
use craft_tclcore::{Exception, MoltResult, Value};

use crate::cmd::strategy::{choice, clamp, element_list, items, names, resolve, split_part};
use crate::cmd::supply::{bad_value, parse_ref, require_set, words};
use crate::cmd::{Args, Opt, Spec, parse};
use crate::codes::{UPF0044, UPF0119, UPF0147, UPF0148, UPF0149};
use crate::interp::{Host, I, host};
use crate::model::{
    CommandKind, DesignAttrs, Element, ElementList, Granularity, PortAttrs, PortDir, PortName,
};
use crate::view::ObjectKind;

/// The predefined attributes that can only be specified for a model (Table 5, 5.6). The macro
/// marks `UPF_is_hard_macro` and `UPF_is_soft_macro` are left out: 4.9.2.4.2 and 6.41 mark an
/// instance with them, and the leaf test of `find_objects` follows the instance mark (8.3.2 a).
const MODEL_ONLY: &[&str] = &[
    "UPF_pg_type",
    "UPF_related_power_port",
    "UPF_related_ground_port",
    "UPF_related_bias_ports",
    "UPF_feedthrough",
    "UPF_is_isolated",
    "UPF_is_analog",
    "UPF_switch_cell_type",
    "UPF_clamp_value",
    "UPF_sink_off_clamp_value",
    "UPF_source_off_clamp_value",
    "UPF_unconnected",
];

/// The predefined attributes that can only be specified for instances (Table 5, 5.6).
const INSTANCE_ONLY: &[&str] = &[
    "UPF_literal_supply",
    "UPF_driver_supply",
    "UPF_receiver_supply",
];

/// Table 5: the model-only attributes are not given for instances, the instance-only ones are
/// not given for a model.
fn check_table_5(
    h: &mut Host,
    cmd: &str,
    attributes: &[(String, String)],
    for_instances: bool,
) -> Result<(), Exception> {
    for (name, _) in attributes {
        if for_instances && MODEL_ONLY.contains(&name.as_str()) {
            let msg = format!(
                "`{cmd}`: `{name}` can only be specified for a model, not for instances (Table 5, 5.6)"
            );
            return Err(h.raise(UPF0147, &msg));
        }
        if !for_instances && INSTANCE_ONLY.contains(&name.as_str()) {
            let msg = format!(
                "`{cmd}`: `{name}` can only be specified for instances, not for a model (Table 5, 5.6)"
            );
            return Err(h.raise(UPF0148, &msg));
        }
    }
    Ok(())
}

const SET_DESIGN_ATTRIBUTES: Spec = Spec {
    name: "set_design_attributes",
    usage: "set_design_attributes [-models model_list] [-elements element_list] [-exclude_elements exclude_list] [-attribute {name value}]* [-is_soft_macro [<TRUE | FALSE>]] [-is_hard_macro [<TRUE | FALSE>]] [-is_power_aware_model [<TRUE | FALSE>]] [-switch_cell_type <coarse_grain | fine_grain>]",
    positional: (0, 0),
    opts: &[
        Opt::value("-models"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::repeated("-attribute"),
        Opt::optional_bool("-is_soft_macro"),
        Opt::optional_bool("-is_hard_macro"),
        Opt::optional_bool("-is_power_aware_model"),
        Opt::value("-switch_cell_type"),
    ],
};

/// The module of the current scope, for a `.` of `-model` and `-models` (5.8, 6.41).
fn scope_model(h: &Host) -> String {
    match h.view.scope(&h.scope.current) {
        Some(s) => h.view.module_of(s).to_owned(),
        None => h.scope.top_module.clone(),
    }
}

/// The `-attribute {name value}` pairs.
fn attribute_pairs(
    h: &mut Host,
    cmd: &str,
    args: &Args,
) -> Result<Vec<(String, String)>, Exception> {
    let mut out = Vec::new();
    for v in args.values("-attribute") {
        let w = words(h, cmd, "an item of `-attribute`", v)?;
        if w.len() != 2 || w[0].is_empty() {
            let msg = format!(
                "`{cmd}`: the item `{}` of `-attribute` is not a name and a value",
                v.as_str()
            );
            return Err(bad_value(h, &msg));
        }
        out.push((w[0].clone(), w[1].clone()));
    }
    Ok(out)
}

/// A flag with an optional boolean as the text of its attribute value.
fn flag_value(args: &Args, opt: &str) -> Option<String> {
    args.optional_bool(opt)
        .map(|b| if b { "TRUE" } else { "FALSE" }.to_owned())
}

fn wrong(h: &mut Host, cmd: &str, why: &str, clause: &str) -> Exception {
    let msg = format!("`{cmd}`: {why} ({clause})");
    h.raise(UPF0119, &msg)
}

/// The element list of an attribute command: instances, processes and signals; the name of a
/// retention list is none of them.
fn attr_elements(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    v: &Value,
    retention: bool,
) -> Result<Vec<Element>, Exception> {
    let list = element_list(h, cmd, opt, v, retention)?;
    if let Some(e) = list.iter().find(|e| e.class == Granularity::List) {
        let msg = format!(
            "`{cmd}`: `{}` of `{opt}` is a `set_retention_elements` list, not an element of the design",
            crate::cmd::strategy::shown(&e.target.path)
        );
        return Err(h.raise(UPF0044, &msg));
    }
    Ok(list)
}

/// `set_design_attributes` (6.41).
pub(super) fn set_design_attributes(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_DESIGN_ATTRIBUTES)?;
    let h = host(interp);
    let cmd = SET_DESIGN_ATTRIBUTES.name;
    let (models, elements, exclude) = (
        args.value("-models"),
        args.value("-elements"),
        args.value("-exclude_elements"),
    );
    if models.is_none() && elements.is_none() {
        return Err(wrong(h, cmd, "it needs `-models` or `-elements`", "6.41 a"));
    }
    if models.is_some() && elements.is_some() {
        return Err(wrong(
            h,
            cmd,
            "`-models` and `-elements` exclude each other",
            "6.41 b",
        ));
    }
    if exclude.is_some() && elements.is_none() {
        return Err(wrong(
            h,
            cmd,
            "`-exclude_elements` needs `-elements`",
            "6.41 c",
        ));
    }
    let mut attributes = attribute_pairs(h, cmd, &args)?;
    for (opt, name) in [
        ("-is_soft_macro", "UPF_is_soft_macro"),
        ("-is_hard_macro", "UPF_is_hard_macro"),
        ("-is_power_aware_model", "UPF_is_power_aware_model"),
    ] {
        if let Some(v) = flag_value(&args, opt) {
            attributes.push((name.to_owned(), v));
        }
    }
    if let Some(v) = args.value("-switch_cell_type") {
        let t = choice(
            h,
            cmd,
            "-switch_cell_type",
            v.as_str(),
            &[
                ("coarse_grain", "coarse_grain"),
                ("fine_grain", "fine_grain"),
            ],
        )?;
        attributes.push(("UPF_switch_cell_type".to_owned(), t.to_owned()));
    }
    if attributes.is_empty() {
        return Err(wrong(h, cmd, "it gives no attribute", "6.41 d"));
    }
    check_table_5(h, cmd, &attributes, elements.is_some())?;
    let models = match models {
        Some(v) => {
            let mut list = names(h, cmd, "-models", v)?;
            for m in &mut list {
                if m == "." {
                    *m = scope_model(h);
                }
            }
            Some(list)
        }
        None => None,
    };
    let (elements, exclude): (ElementList, ElementList) = match elements {
        Some(v) => (
            Some(attr_elements(h, cmd, "-elements", v, true)?),
            match exclude {
                Some(x) => Some(attr_elements(h, cmd, "-exclude_elements", x, true)?),
                None => None,
            },
        ),
        None => (None, None),
    };
    // The immediate effect on the leaf test (8.3.2 a 2, 4): a macro mark of an element that is
    // a scope, or of every instance of a model. The instance that `-exclude_elements` names is
    // not marked.
    for (name, value) in &attributes {
        let hard = name == "UPF_is_hard_macro";
        if !hard && name != "UPF_is_soft_macro" {
            continue;
        }
        let on = value.eq_ignore_ascii_case("true");
        for m in models.iter().flatten() {
            let set = if hard {
                &mut h.made.macro_models
            } else {
                &mut h.made.soft_macro_models
            };
            if on {
                set.insert(m.clone());
            } else {
                set.remove(m);
            }
        }
        for e in elements.iter().flatten() {
            if exclude
                .iter()
                .flatten()
                .any(|x| x.target.path == e.target.path)
            {
                continue;
            }
            if let Some(s) = h.view.scope(&e.target.path) {
                let set = if hard {
                    &mut h.made.macros
                } else {
                    &mut h.made.soft_macros
                };
                if on {
                    set.insert(s.0);
                } else {
                    set.remove(&s.0);
                }
            }
        }
    }
    h.record(CommandKind::SetDesignAttributes(DesignAttrs {
        models,
        elements,
        exclude,
        attributes,
    }));
    Ok(Value::empty())
}

const SET_PORT_ATTRIBUTES: Spec = Spec {
    name: "set_port_attributes",
    usage: "set_port_attributes [-model name] [-elements element_list] [-exclude_elements element_exclude_list] [-ports port_list] [-exclude_ports port_exclude_list] [-applies_to <inputs | outputs | inouts | {<inputs | outputs | inouts>*}>] [-attribute {name value}]* [-clamp_value value] [-sink_off_clamp value] [-source_off_clamp value] [-driver_supply supply_set_ref] [-receiver_supply supply_set_ref] [-literal_supply supply_set_ref] [-pg_type pg_type_value] [-related_power_port supply_port_name] [-related_ground_port supply_port_name] [-related_bias_ports supply_port_name_list] [-feedthrough feedthrough_port_name] [-unconnected] [-is_analog] [-is_isolated]",
    positional: (0, 0),
    opts: &[
        Opt::value("-model"),
        Opt::value("-elements"),
        Opt::value("-exclude_elements"),
        Opt::value("-ports"),
        Opt::value("-exclude_ports"),
        Opt::value("-applies_to"),
        Opt::repeated("-attribute"),
        Opt::value("-clamp_value"),
        Opt::value("-sink_off_clamp"),
        Opt::value("-source_off_clamp"),
        Opt::value("-driver_supply"),
        Opt::value("-receiver_supply"),
        Opt::value("-literal_supply"),
        Opt::value("-pg_type"),
        Opt::value("-related_power_port"),
        Opt::value("-related_ground_port"),
        Opt::value("-related_bias_ports"),
        Opt::value("-feedthrough"),
        Opt::flag("-unconnected"),
        Opt::flag("-is_analog"),
        Opt::flag("-is_isolated"),
    ],
};

/// A port the design or the file has at `path`: a port of a scope, a supply port the file
/// made, or a pin of a leaf cell instance.
fn port_exists(h: &Host, path: &HierPath) -> bool {
    let Some((parent, leaf)) = path.split_leaf() else {
        return false;
    };
    let ov = h.overlay();
    ov.port(&parent, leaf).is_some()
        || super::supply::made_port(h, path)
        || (ov.instance_exists(&parent) && h.view.scope(&parent).is_none() && !parent.is_root())
        || h.view.scope(&parent).is_some_and(|s| {
            h.view
                .objects(s, ObjectKind::Port)
                .binary_search_by(|n| n.as_ref().cmp(leaf))
                .is_ok()
        })
}

/// The ports of `-ports` or `-exclude_ports`: simple names with `-model`, else rooted names of
/// instance ports.
fn port_names(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    v: &Value,
    model: bool,
) -> Result<Vec<PortName>, Exception> {
    let list = names(h, cmd, opt, v)?;
    let mut out = Vec::new();
    for t in list {
        let (base, part) = split_part(&t);
        if model {
            if base.is_empty() || craft_core::hier_name::has_sep(base) {
                let msg = format!(
                    "`{cmd}`: `{t}` of `{opt}` is not a simple name of a port; with `-model` only simple names are allowed (6.48)"
                );
                return Err(bad_value(h, &msg));
            }
            out.push(PortName {
                instance: None,
                port: base.to_owned(),
                part,
            });
            continue;
        }
        let path = resolve(h, base)?;
        if !port_exists(h, &path) {
            let msg = format!(
                "`{cmd}`: `{t}` (`{}`) of `{opt}` is no port of the design",
                crate::cmd::strategy::shown(&path)
            );
            return Err(h.raise(UPF0044, &msg));
        }
        let Some((parent, leaf)) = path.split_leaf() else {
            let msg = format!("`{cmd}`: `{t}` of `{opt}` is no port name");
            return Err(bad_value(h, &msg));
        };
        out.push(PortName {
            instance: Some(parent),
            port: leaf.to_owned(),
            part,
        });
    }
    Ok(out)
}

/// A supply set reference as the text of an attribute value.
fn supply_value(h: &mut Host, cmd: &str, v: &Value) -> Result<String, Exception> {
    let r = parse_ref(h, v.as_str())?;
    require_set(h, cmd, &r)?;
    Ok(r.display())
}

/// `set_port_attributes` (6.48).
#[allow(clippy::too_many_lines)]
pub(super) fn set_port_attributes(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_PORT_ATTRIBUTES)?;
    let h = host(interp);
    let cmd = SET_PORT_ATTRIBUTES.name;
    let (model, elements, ex_el, ports, ex_ports) = (
        args.value("-model"),
        args.value("-elements"),
        args.value("-exclude_elements"),
        args.value("-ports"),
        args.value("-exclude_ports"),
    );
    if model.is_none() && elements.is_none() && ports.is_none() {
        return Err(wrong(
            h,
            cmd,
            "it needs `-model`, `-elements` or `-ports`",
            "6.48 a",
        ));
    }
    if model.is_some() && (elements.is_some() || ex_el.is_some()) {
        return Err(wrong(
            h,
            cmd,
            "`-model` excludes `-elements` and `-exclude_elements`",
            "6.48",
        ));
    }
    if ex_el.is_some() && elements.is_none() {
        return Err(wrong(
            h,
            cmd,
            "`-exclude_elements` needs `-elements`",
            "6.48 b 2",
        ));
    }
    let mut attributes = attribute_pairs(h, cmd, &args)?;
    for (opt, name) in [
        ("-clamp_value", "UPF_clamp_value"),
        ("-sink_off_clamp", "UPF_sink_off_clamp_value"),
        ("-source_off_clamp", "UPF_source_off_clamp_value"),
    ] {
        if let Some(v) = args.value(opt) {
            clamp(h, cmd, opt, v.as_str(), true, false)?;
            attributes.push((name.to_owned(), v.as_str().to_owned()));
        }
    }
    for (opt, name) in [
        ("-driver_supply", "UPF_driver_supply"),
        ("-receiver_supply", "UPF_receiver_supply"),
        ("-literal_supply", "UPF_literal_supply"),
    ] {
        if let Some(v) = args.value(opt) {
            let text = supply_value(h, cmd, v)?;
            attributes.push((name.to_owned(), text));
        }
    }
    for (opt, name) in [
        ("-pg_type", "UPF_pg_type"),
        ("-related_power_port", "UPF_related_power_port"),
        ("-related_ground_port", "UPF_related_ground_port"),
        ("-feedthrough", "UPF_feedthrough"),
    ] {
        if let Some(v) = args.value(opt) {
            if v.as_str().is_empty() {
                let msg = format!("`{cmd}`: `{opt}` has an empty value");
                return Err(bad_value(h, &msg));
            }
            attributes.push((name.to_owned(), v.as_str().to_owned()));
        }
    }
    if let Some(v) = args.value("-related_bias_ports") {
        let l = names(h, cmd, "-related_bias_ports", v)?;
        attributes.push(("UPF_related_bias_ports".to_owned(), l.join(" ")));
    }
    for (opt, name) in [
        ("-unconnected", "UPF_unconnected"),
        ("-is_analog", "UPF_is_analog"),
        ("-is_isolated", "UPF_is_isolated"),
    ] {
        if args.has(opt) {
            attributes.push((name.to_owned(), "TRUE".to_owned()));
        }
    }
    if attributes.is_empty() {
        return Err(wrong(h, cmd, "it gives no attribute", "6.48"));
    }
    check_table_5(h, cmd, &attributes, model.is_none())?;
    // `UPF_driver_supply` and `UPF_receiver_supply` come with `-elements {.}` or with `-ports`
    // of simple names only (Table 5).
    if attributes
        .iter()
        .any(|(n, _)| n == "UPF_driver_supply" || n == "UPF_receiver_supply")
    {
        let name = attributes
            .iter()
            .find(|(n, _)| n == "UPF_driver_supply" || n == "UPF_receiver_supply")
            .map_or("", |(n, _)| n.as_str())
            .to_owned();
        let mut bad: Option<String> = None;
        if let Some(v) = elements {
            for w in words(h, cmd, "`-elements`", v)? {
                if w != "." && bad.is_none() {
                    bad = Some(format!("`{w}` of `-elements`"));
                }
            }
        }
        if let Some(v) = ports {
            for w in words(h, cmd, "`-ports`", v)? {
                if craft_core::hier_name::has_sep(&w) && bad.is_none() {
                    bad = Some(format!("`{w}` of `-ports`"));
                }
            }
        }
        if let Some(b) = bad {
            let msg = format!(
                "`{cmd}`: `{name}` is specified with `-elements {{.}}` or with `-ports` of simple names, not with {b} (Table 5, 5.6)"
            );
            return Err(h.raise(UPF0149, &msg));
        }
    }
    let applies_to = match args.value("-applies_to") {
        None => None,
        Some(v) => {
            let mut out = Vec::new();
            for w in items(h, cmd, "`-applies_to`", v)? {
                // `inputs` or a list of directions.
                for d in words(h, cmd, "`-applies_to`", &w)? {
                    let d = choice(
                        h,
                        cmd,
                        "-applies_to",
                        &d,
                        &[
                            ("inputs", PortDir::Inputs),
                            ("outputs", PortDir::Outputs),
                            ("inouts", PortDir::Inouts),
                        ],
                    )?;
                    if !out.contains(&d) {
                        out.push(d);
                    }
                }
            }
            if out.is_empty() {
                let msg = format!("`{cmd}`: `-applies_to` is empty");
                return Err(bad_value(h, &msg));
            }
            Some(out)
        }
    };
    let model_name = model.map(|m| {
        if m.as_str() == "." {
            scope_model(h)
        } else {
            m.as_str().to_owned()
        }
    });
    let has_model = model_name.is_some();
    let elements = match elements {
        Some(v) => Some(instances(h, cmd, "-elements", v)?),
        None => None,
    };
    let exclude_elements = match ex_el {
        Some(v) => Some(instances(h, cmd, "-exclude_elements", v)?),
        None => None,
    };
    let ports = match ports {
        Some(v) => Some(port_names(h, cmd, "-ports", v, has_model)?),
        None => None,
    };
    let exclude_ports = match ex_ports {
        Some(v) => Some(port_names(h, cmd, "-exclude_ports", v, has_model)?),
        None => None,
    };
    h.record(CommandKind::SetPortAttributes(PortAttrs {
        model: model_name,
        elements,
        exclude_elements,
        ports,
        exclude_ports,
        applies_to,
        attributes,
    }));
    Ok(Value::empty())
}

/// The instances of `-elements` of `set_port_attributes`: instances of the design.
fn instances(h: &mut Host, cmd: &str, opt: &str, v: &Value) -> Result<Vec<Element>, Exception> {
    let list = attr_elements(h, cmd, opt, v, false)?;
    if let Some(e) = list.iter().find(|e| e.class != Granularity::Instance) {
        let msg = format!(
            "`{cmd}`: `{}` of `{opt}` is no instance of the design",
            crate::cmd::strategy::shown(&e.target.path)
        );
        return Err(h.raise(UPF0044, &msg));
    }
    Ok(list)
}
