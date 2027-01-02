//! `create_power_switch` (6.22) and `map_power_switch` (6.35).
//!
//! A switch is an instance made in the current scope, with supply and logic ports of its own
//! (`sw/inp`). The ports are made at once, so later commands name them. The Boolean expressions
//! are parsed with the names rooted in the scope of the switch, where the ports are.

use std::collections::{BTreeMap, BTreeSet};

use craft_core::hier_name::{HierPath, seg};
use craft_tclcore::{Exception, MoltResult, Value};

use crate::cmd::domain::require_domain;
use crate::cmd::strategy::{choice, names, need};
use crate::cmd::supply::{
    bad_value, is_made, parse_ref, register_port, require, require_set, simple_name, words,
};
use crate::cmd::{Opt, Spec, parse};
use crate::codes::{
    UPF0029, UPF0030, UPF0044, UPF0056, UPF0057, UPF0070, UPF0123, UPF0124, UPF0125, UPF0126,
    UPF0127, UPF0150, UPF0151,
};
use crate::expr::{self, Expr};
use crate::interp::{Host, I, host};
use crate::load::name_error;
use crate::model::{
    CommandKind, Direction, Grain, MapPowerSwitch, PowerSwitch, Ref, SwitchAck, SwitchControl,
    SwitchState, SwitchStateKind, SwitchSupply,
};
use crate::scope::Scope;

/// What the switch commands made so far.
#[derive(Default)]
pub(crate) struct SwitchIndex {
    /// The switches as folded so far, by path.
    switches: BTreeMap<HierPath, PowerSwitch>,
}

const CREATE_POWER_SWITCH: Spec = Spec {
    name: "create_power_switch",
    usage: "create_power_switch switch_name [-switch_type <fine_grain | coarse_grain | both>] [-output_supply_port {port_name [supply_net_name]}] {-input_supply_port {port_name [supply_net_name]}}* {-control_port {port_name [net_name]}}* {-on_state {state_name input_supply_port {boolean_expression}}}* [-off_state {state_name {boolean_expression}}]* [-supply_set supply_set_ref] [-on_partial_state {state_name input_supply_port {boolean_expression}}]* [-ack_port {port_name net_name [boolean_expression]}]* [-ack_delay {port_name delay}]* [-error_state {state_name {boolean_expression}}]* [-domain domain_name] [-instances instance_list] [-update]",
    positional: (1, 1),
    opts: &[
        Opt::value("-switch_type"),
        Opt::value("-output_supply_port"),
        Opt::repeated("-input_supply_port"),
        Opt::repeated("-control_port"),
        Opt::repeated("-on_state"),
        Opt::repeated("-off_state"),
        Opt::value("-supply_set"),
        Opt::repeated("-on_partial_state"),
        Opt::repeated("-ack_port"),
        Opt::repeated("-ack_delay"),
        Opt::repeated("-error_state"),
        Opt::value("-domain"),
        Opt::value("-instances"),
        Opt::flag("-update"),
    ],
};

/// The options that `-update` may not give (6.22).
const NOT_ON_UPDATE: &[&str] = &[
    "-switch_type",
    "-output_supply_port",
    "-input_supply_port",
    "-control_port",
    "-on_state",
    "-off_state",
    "-supply_set",
    "-on_partial_state",
    "-ack_port",
    "-ack_delay",
    "-error_state",
    "-domain",
];

/// An expression of the switch, its names rooted in the scope of the switch.
fn switch_expr(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    text: &str,
    switch: &HierPath,
    controls: &[SwitchControl],
) -> Result<Expr, Exception> {
    let sc = Scope {
        current: switch.clone(),
        top_instance: h.scope.top_instance.clone(),
        top_module: h.scope.top_module.clone(),
    };
    match expr::parse(text, &|n| crate::cmd::supply::ref_in(&sc, n)) {
        Ok(e) => {
            // Any name in an expression is a control port of the switch (6.22).
            let mut bad: Option<String> = None;
            e.names(&mut |n, _, _| {
                let ok = n.target.handle.is_empty()
                    && controls
                        .iter()
                        .any(|c| seg(&c.port).is_ok_and(|l| switch.join(l) == n.target.path));
                if !ok && bad.is_none() {
                    bad = Some(n.target.display());
                }
            });
            if let Some(n) = bad {
                let msg = format!(
                    "`{cmd}`: `{n}` in `{opt} {{{text}}}` is no control port of the switch `/{}` (6.22)",
                    switch.as_flat()
                );
                return Err(h.raise(UPF0151, &msg));
            }
            Ok(e)
        }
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

/// A logic net or port the design or the file has, named by `text`.
fn logic_object(h: &mut Host, cmd: &str, text: &str) -> Result<HierPath, Exception> {
    let path = match h.scope.resolve(text) {
        Ok(p) => p,
        Err(e) => return Err(name_error(h, text, &e)),
    };
    let ok = path.split_leaf().is_some_and(|(parent, leaf)| {
        let ov = h.overlay();
        ov.net(&parent, leaf) || ov.port(&parent, leaf).is_some()
    });
    if !ok {
        let msg = format!("`{cmd}`: `{text}` is no logic net or port in the design or the file");
        return Err(h.raise(UPF0044, &msg));
    }
    Ok(path)
}

/// `{port [net]}` of a supply or control port.
fn port_item(
    h: &mut Host,
    cmd: &str,
    opt: &str,
    item: &Value,
) -> Result<(String, Option<String>), Exception> {
    let w = words(h, cmd, &format!("an item of `{opt}`"), item)?;
    if w.is_empty() || w.len() > 2 {
        let msg = format!(
            "`{cmd}`: the item `{}` of `{opt}` has {} words, not 1 or 2",
            item.as_str(),
            w.len()
        );
        return Err(bad_value(h, &msg));
    }
    let port = simple_name(h, cmd, &w[0])?;
    Ok((port, w.get(1).filter(|n| !n.is_empty()).cloned()))
}

/// The instances of `-instances`: instances of the design, rooted.
/// An empty entry is an instance that was optimised away (6.22): it is counted, not looked up.
fn instance_list(h: &mut Host, cmd: &str, v: &Value) -> Result<(Vec<HierPath>, usize), Exception> {
    let list = names(h, cmd, "-instances", v)?;
    let mut out = Vec::new();
    let mut removed = 0;
    for t in list {
        if t.is_empty() {
            removed += 1;
            continue;
        }
        let p = match h.scope.resolve(&t) {
            Ok(p) => p,
            Err(e) => return Err(name_error(h, &t, &e)),
        };
        if !h.overlay().instance_exists(&p) || p.is_root() {
            let msg = format!("`{cmd}`: `{t}` is no instance of the design");
            return Err(h.raise(UPF0044, &msg));
        }
        if !out.contains(&p) {
            out.push(p);
        }
    }
    Ok((out, removed))
}

/// `create_power_switch` (6.22).
#[allow(clippy::too_many_lines)]
pub(super) fn create_power_switch(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_POWER_SWITCH)?;
    let h = host(interp);
    let cmd = CREATE_POWER_SWITCH.name;
    let name = simple_name(h, cmd, args.positional[0].as_str())?;
    let Ok(leaf) = seg(&name) else {
        let msg = format!("`{cmd}`: `{name}` is not a simple name");
        return Err(h.raise(crate::codes::UPF0027, &msg));
    };
    let domain = match args.value("-domain") {
        Some(d) => {
            let r = parse_ref(h, d.as_str())?;
            require_domain(h, cmd, &r.path)?;
            Some(r.path)
        }
        None => None,
    };
    // With `-domain`, the switch is made in the scope of the domain (6.22).
    let scope = domain
        .as_ref()
        .and_then(|d| d.split_leaf().map(|(p, _)| p))
        .unwrap_or_else(|| h.scope.current.clone());
    let path = scope.join(leaf);
    let (instances, removed) = match args.value("-instances") {
        Some(v) => instance_list(h, cmd, v)?,
        None => (Vec::new(), 0),
    };
    if args.has("-update") {
        let Some(old) = h.switches.switches.get(&path) else {
            let msg = format!(
                "`{cmd}`: `-update` for `/{}`, which no earlier command made (5.10)",
                path.as_flat()
            );
            return Err(h.raise(UPF0029, &msg));
        };
        for o in NOT_ON_UPDATE {
            if args.has(o) {
                let msg = format!(
                    "`{cmd}`: `-update` for `/{}` gives `{o}`; only `-instances` can be added (6.22)",
                    path.as_flat()
                );
                return Err(h.raise(UPF0125, &msg));
            }
        }
        let mut next = old.clone();
        next.removed_instances += removed;
        for i in instances.clone() {
            if !next.instances.contains(&i) {
                next.instances.push(i);
            }
        }
        h.switches.switches.insert(path.clone(), next);
        h.record(CommandKind::CreatePowerSwitch(PowerSwitch {
            name: path,
            update: true,
            grain: None,
            output: None,
            inputs: Vec::new(),
            controls: Vec::new(),
            states: Vec::new(),
            supply_set: None,
            acks: Vec::new(),
            ack_delays: Vec::new(),
            domain: None,
            instances,
            removed_instances: removed,
        }));
        return Ok(Value::empty());
    }
    if h.switches.switches.contains_key(&path) || is_made(h, &path) {
        let msg = format!(
            "`{cmd}`: `/{}` is made already; a later command for a switch needs `-update` (5.10)",
            path.as_flat()
        );
        return Err(h.raise(UPF0030, &msg));
    }
    let grain = match args.value("-switch_type") {
        None => None,
        Some(v) => Some(choice(
            h,
            cmd,
            "-switch_type",
            v.as_str(),
            &[
                ("coarse_grain", Grain::Coarse),
                ("fine_grain", Grain::Fine),
                ("both", Grain::Both),
            ],
        )?),
    };
    let kind = grain.unwrap_or(Grain::DEFAULT);
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut claim = |h: &mut Host, what: &str, n: &str| -> Result<(), Exception> {
        if used.insert(n.to_owned()) {
            Ok(())
        } else {
            let msg = format!("`{cmd}`: the name `{n}` of {what} is a port of the switch already");
            Err(h.raise(UPF0070, &msg))
        }
    };
    let supply_net = |h: &mut Host, n: Option<String>| -> Result<Option<Ref>, Exception> {
        match n {
            Some(t) => {
                let r = parse_ref(h, &t)?;
                require(h, cmd, &r)?;
                Ok(Some(r))
            }
            None => Ok(None),
        }
    };
    let output = match args.value("-output_supply_port") {
        Some(v) => {
            let (port, net) = port_item(h, cmd, "-output_supply_port", v)?;
            claim(h, "`-output_supply_port`", &port)?;
            Some(SwitchSupply {
                net: supply_net(h, net)?,
                port,
            })
        }
        None => None,
    };
    let mut inputs = Vec::new();
    for v in args.values("-input_supply_port") {
        let (port, net) = port_item(h, cmd, "-input_supply_port", v)?;
        claim(h, "`-input_supply_port`", &port)?;
        inputs.push(SwitchSupply {
            net: supply_net(h, net)?,
            port,
        });
    }
    let mut controls = Vec::new();
    for v in args.values("-control_port") {
        let (port, net) = port_item(h, cmd, "-control_port", v)?;
        claim(h, "`-control_port`", &port)?;
        let net = match net {
            Some(t) => Some(logic_object(h, cmd, &t)?),
            None => None,
        };
        controls.push(SwitchControl { port, net });
    }
    let mut acks = Vec::new();
    for v in args.values("-ack_port") {
        let w = words(h, cmd, "an item of `-ack_port`", v)?;
        if !(2..=3).contains(&w.len()) {
            let msg = format!(
                "`{cmd}`: the item `{}` of `-ack_port` has {} words, not 2 or 3",
                v.as_str(),
                w.len()
            );
            return Err(bad_value(h, &msg));
        }
        let port = simple_name(h, cmd, &w[0])?;
        claim(h, "`-ack_port`", &port)?;
        let net = if w[1].is_empty() {
            None
        } else {
            Some(logic_object(h, cmd, &w[1])?)
        };
        let expr = match w.get(2) {
            Some(t) => Some(switch_expr(h, cmd, "-ack_port", t, &path, &controls)?),
            None => None,
        };
        acks.push(SwitchAck { port, net, expr });
    }
    let mut ack_delays = Vec::new();
    for v in args.values("-ack_delay") {
        let w = words(h, cmd, "an item of `-ack_delay`", v)?;
        if w.len() != 2 {
            let msg = format!(
                "`{cmd}`: the item `{}` of `-ack_delay` has {} words, not 2",
                v.as_str(),
                w.len()
            );
            return Err(bad_value(h, &msg));
        }
        if !acks.iter().any(|a| a.port == w[0]) {
            let msg = format!(
                "`{cmd}`: `-ack_delay` names `{}`, which is no `-ack_port` of the switch",
                w[0]
            );
            return Err(bad_value(h, &msg));
        }
        ack_delays.push((w[0].clone(), w[1].clone()));
    }
    // The states: the names are one name space of the switch (6.22).
    let mut states: Vec<SwitchState> = Vec::new();
    let table: [(&str, SwitchStateKind, bool); 4] = [
        ("-on_state", SwitchStateKind::On, true),
        ("-on_partial_state", SwitchStateKind::OnPartial, true),
        ("-off_state", SwitchStateKind::Off, false),
        ("-error_state", SwitchStateKind::Error, false),
    ];
    let mut off_count = 0;
    for (opt, skind, has_input) in table {
        for v in args.values(opt) {
            let w = words(h, cmd, &format!("an item of `{opt}`"), v)?;
            let want = if has_input { 3 } else { 2 };
            if w.len() != want {
                let msg = format!(
                    "`{cmd}`: the item `{}` of `{opt}` has {} words, not {want}",
                    v.as_str(),
                    w.len()
                );
                return Err(bad_value(h, &msg));
            }
            let sname = simple_name(h, cmd, &w[0])?;
            if states.iter().any(|s| s.name == sname) {
                let msg = format!("`{cmd}`: the state `{sname}` is defined twice in the switch");
                return Err(h.raise(UPF0070, &msg));
            }
            if skind == SwitchStateKind::Off {
                off_count += 1;
            }
            let input = if has_input {
                if !inputs.iter().any(|i| i.port == w[1]) {
                    let msg = format!(
                        "`{cmd}`: the state `{sname}` of `{opt}` names the input supply port `{}`, which the switch does not have",
                        w[1]
                    );
                    return Err(h.raise(UPF0123, &msg));
                }
                Some(w[1].clone())
            } else {
                None
            };
            let text = &w[want - 1];
            if text.trim().is_empty() {
                let msg =
                    format!("`{cmd}`: the state `{sname}` of `{opt}` has an empty expression");
                return Err(bad_value(h, &msg));
            }
            let expr = switch_expr(h, cmd, opt, text, &path, &controls)?;
            states.push(SwitchState {
                name: sname,
                kind: skind,
                input,
                expr,
            });
        }
    }
    if off_count > 1 {
        let msg = format!(
            "`{cmd}`: `/{}` has {off_count} `-off_state` options; a switch has a single off state (6.22)",
            path.as_flat()
        );
        return Err(h.raise(UPF0124, &msg));
    }
    let supply_set = match args.value("-supply_set") {
        Some(v) => {
            let r = parse_ref(h, v.as_str())?;
            require_set(h, cmd, &r)?;
            Some(r)
        }
        None => None,
    };
    // The rules of 6.22 on the type.
    if matches!(kind, Grain::Coarse | Grain::Both) && output.is_none() {
        let msg = format!(
            "`{cmd}`: a `{}` switch needs `-output_supply_port` (6.22)",
            kind.name()
        );
        return Err(h.raise(UPF0123, &msg));
    }
    if kind == Grain::Fine && instances.is_empty() {
        let msg = format!("`{cmd}`: a `fine_grain` switch needs `-instances` (6.22)");
        return Err(h.raise(UPF0123, &msg));
    }
    if kind != Grain::Fine && inputs.is_empty() {
        let msg = format!(
            "`{cmd}`: a `{}` switch needs an `-input_supply_port` (6.22)",
            kind.name()
        );
        return Err(h.raise(UPF0123, &msg));
    }
    if !acks.is_empty() && supply_set.is_none() {
        let msg = format!(
            "`{cmd}`: `/{}` has `-ack_port` and no `-supply_set`; without a supply set no acknowledge port can be specified (6.22)",
            path.as_flat()
        );
        return Err(h.raise(UPF0150, &msg));
    }
    // All checks passed: make the ports and record.
    for s in output.iter().chain(inputs.iter()) {
        let dir = if output.as_ref().is_some_and(|o| o.port == s.port) {
            Direction::Out
        } else {
            Direction::In
        };
        register_port(h, path.join(seg(&s.port).unwrap_or(leaf)), &s.port, dir);
    }
    {
        let ports = &mut h.made.scope_mut(&path).ports;
        for c in &controls {
            ports.insert(c.port.clone(), Direction::In);
        }
        for a in &acks {
            ports.insert(a.port.clone(), Direction::Out);
        }
    }
    let sw = PowerSwitch {
        name: path.clone(),
        update: false,
        grain,
        output,
        inputs,
        controls,
        states,
        supply_set,
        acks,
        ack_delays,
        domain,
        instances,
        removed_instances: removed,
    };
    h.switches.switches.insert(path, sw.clone());
    h.record(CommandKind::CreatePowerSwitch(sw));
    Ok(Value::empty())
}

const MAP_POWER_SWITCH: Spec = Spec {
    name: "map_power_switch",
    usage: "map_power_switch switch_name_list -lib_cells lib_cell_list [-port_map {{mapped_model_port switch_port_or_supply_net_ref}*}]",
    positional: (1, 1),
    opts: &[Opt::value("-lib_cells"), Opt::value("-port_map")],
};

/// `map_power_switch` (6.35).
pub(super) fn map_power_switch(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &MAP_POWER_SWITCH)?;
    let h = host(interp);
    let cmd = MAP_POWER_SWITCH.name;
    let list = names(h, cmd, "the switch list", &args.positional[0])?;
    if list.is_empty() {
        let msg = format!("`{cmd}`: the switch list is empty (6.35)");
        return Err(bad_value(h, &msg));
    }
    let lib = need(h, cmd, &args, "-lib_cells")?;
    let lib_cells = crate::cmd::strategy::cell_names(h, cmd, "-lib_cells", lib)?;
    let mut switches = Vec::new();
    for n in &list {
        let p = match h.scope.resolve(n) {
            Ok(p) => p,
            Err(e) => return Err(name_error(h, n, &e)),
        };
        if !h.switches.switches.contains_key(&p) {
            let msg = format!(
                "`{cmd}`: `{n}` (`/{}`) is no switch that an earlier `create_power_switch` made",
                p.as_flat()
            );
            return Err(h.raise(UPF0126, &msg));
        }
        switches.push(p);
    }
    let port_map = match args.value("-port_map") {
        None => None,
        Some(v) => {
            let pairs = crate::cmd::strategy::pairs(h, cmd, "-port_map", v, 2..=2)?;
            let mut out = Vec::new();
            for p in pairs {
                let (model_port, target) = (p[0].clone(), p[1].clone());
                // The switch side is a port of every switch listed, or a supply net of the
                // switch's supply set (kept as written, checked when the set is resolved).
                let known = |sw: &PowerSwitch| {
                    sw.inputs.iter().any(|s| s.port == target)
                        || sw.output.as_ref().is_some_and(|s| s.port == target)
                        || sw.controls.iter().any(|c| c.port == target)
                        || sw.acks.iter().any(|a| a.port == target)
                        || (target.contains('.') && sw.supply_set.is_some())
                };
                for s in &switches {
                    let ok = h.switches.switches.get(s).is_some_and(known);
                    if !ok {
                        let msg = format!(
                            "`{cmd}`: the pair `{model_port} {target}` names no port of the switch `/{}` (6.35)",
                            s.as_flat()
                        );
                        return Err(h.raise(UPF0127, &msg));
                    }
                }
                out.push((model_port, target));
            }
            Some(out)
        }
    };
    h.record(CommandKind::MapPowerSwitch(MapPowerSwitch {
        switches,
        lib_cells,
        port_map,
    }));
    Ok(Value::empty())
}
