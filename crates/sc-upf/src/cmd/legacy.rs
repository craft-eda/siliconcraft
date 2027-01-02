//! Commands of earlier UPF versions, and (in later tasks) the legacy and deprecated commands
//! of Annex D.

use craft_core::hier_name::seg;
use craft_tclcore::{MoltResult, Value};

use crate::cmd::{Opt, Spec, parse, state, supply};
use crate::codes::{
    UPF0002, UPF0033, UPF0035, UPF0038, UPF0041, UPF0070, UPF0071, UPF0075, UPF0079,
};
use crate::interp::{I, host};
use crate::model::{Association, CommandKind, Function, Ref};

/// A command that UPF 1.0, 2.0 or 2.1 had and 1801-2018 does not define.
pub(super) fn earlier_version(interp: &mut I, argv: &[Value]) -> MoltResult {
    let name = argv[0].as_str().to_owned();
    Err(host(interp).raise(
        UPF0002,
        &format!("`{name}` is a command of an earlier UPF version that IEEE Std 1801-2018 does not define"),
    ))
}

const ADD_PORT_STATE: Spec = Spec {
    name: "add_port_state",
    usage: "add_port_state port_name {-state {name <nom | min max | min nom max | off>}}*",
    positional: (1, 1),
    opts: &[Opt::repeated("-state")],
};

/// `add_port_state port_name {-state {name value}}*` (6.4, D.2.3.2): read as
/// `add_supply_state` (D.3), with a note. The port has to be a supply port. It gives the name of
/// the port from the current scope.
pub(super) fn add_port_state(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &ADD_PORT_STATE)?;
    let h = host(interp);
    let cmd = ADD_PORT_STATE.name;
    let port = supply::parse_ref(h, args.positional[0].as_str())?;
    supply::require_port(h, cmd, &port)?;
    let s = supply::states(h, cmd, &port, &args.values("-state"), true)?;
    supply::rewritten(h, cmd, "`add_supply_state`");
    let name = h.scope.name_of(&port.path);
    supply::commit_states(h, s);
    Ok(Value::from(name.as_str()))
}

const SET_DOMAIN_SUPPLY_NET: Spec = Spec {
    name: "set_domain_supply_net",
    usage: "set_domain_supply_net domain_name -primary_power_net supply_net_name -primary_ground_net supply_net_name",
    positional: (1, 1),
    opts: &[
        Opt::value("-primary_power_net"),
        Opt::value("-primary_ground_net"),
    ],
};

/// `set_domain_supply_net domain -primary_power_net p -primary_ground_net g` (6.43, D.2.3.6):
/// read as the pair of commands 6.43 gives, `create_supply_set S -function {power p}
/// -function {ground g}` and `associate_supply_set S -handle domain.primary`, with a note.
/// 6.43 leaves the name `S` to the implementation: it is the last part of the domain name and
/// `_primary_nets`. That the domain exists and has no power or ground function yet is checked
/// when the domains are read.
pub(super) fn set_domain_supply_net(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_DOMAIN_SUPPLY_NET)?;
    let h = host(interp);
    let cmd = SET_DOMAIN_SUPPLY_NET.name;
    let (Some(power), Some(ground)) = (
        args.value("-primary_power_net"),
        args.value("-primary_ground_net"),
    ) else {
        let msg = format!("`{cmd}` needs `-primary_power_net` and `-primary_ground_net` (6.43)");
        return Err(h.raise(UPF0035, &msg));
    };
    let domain = supply::parse_ref(h, args.positional[0].as_str())?;
    if !domain.handle.is_empty() {
        let msg = format!(
            "`{cmd}`: `{}` is not a domain name",
            args.positional[0].as_str()
        );
        return Err(h.raise(UPF0033, &msg));
    }
    super::domain::require_domain(h, cmd, &domain.path)?;
    let power = supply::parse_ref(h, power.as_str())?;
    let ground = supply::parse_ref(h, ground.as_str())?;
    // The name is made of the whole domain path and a `#`, which UPF cannot write in a simple
    // name, so no other command makes it and two domains never share it.
    let set_name = format!(
        "legacy#{}#primary_nets",
        craft_core::hier_name::respell(
            craft_core::hier_name::Form::Flat,
            craft_core::hier_name::Form::Sdc('#'),
            domain.path.as_flat(),
        )
    );
    let Ok(set_leaf) = seg(&set_name) else {
        let msg = format!(
            "`{cmd}`: `{}` is not a domain name",
            args.positional[0].as_str()
        );
        return Err(h.raise(UPF0033, &msg));
    };
    let set = Ref {
        path: h.scope.current.join(set_leaf),
        handle: Vec::new(),
    };
    if h.supply.primary_set.contains(&domain.path) {
        let msg = format!(
            "`{cmd}`: the primary supply set of `{}` has a power or ground association already (6.43)",
            domain.display()
        );
        return Err(h.raise(UPF0041, &msg));
    }
    supply::require(h, cmd, &power)?;
    supply::require(h, cmd, &ground)?;
    supply::make_set(
        h,
        cmd,
        set.clone(),
        false,
        vec![(Function::Power, power), (Function::Ground, ground)],
    )?;
    h.supply.primary_set.insert(domain.path.clone());
    supply::rewritten(
        h,
        cmd,
        "`create_supply_set` and `associate_supply_set -handle`",
    );
    h.record(CommandKind::AssociateSupplySet(Association {
        sets: vec![set],
        handle: Some(Ref {
            path: domain.path,
            handle: vec!["primary".to_owned()],
        }),
    }));
    Ok(Value::from(1))
}

const CREATE_PST: Spec = Spec {
    name: "create_pst",
    usage: "create_pst table_name -supplies supply_list",
    positional: (1, 1),
    opts: &[Opt::value("-supplies")],
};

/// `create_pst table_name -supplies {nets}` (6.23, D.2.3.5), kept as a table of its own with a
/// note: Table D.1 replaces it with a power state group and `-supply_expr`, which 6.5.6 e and f do
/// not allow, so no current form holds it. Each supply has to be a supply port or net.
pub(super) fn create_pst(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &CREATE_PST)?;
    let h = host(interp);
    let cmd = CREATE_PST.name;
    let Some(list) = args.value("-supplies") else {
        let msg = format!("`{cmd}` needs `-supplies` (6.23)");
        return Err(h.raise(UPF0035, &msg));
    };
    let texts = supply::words(h, cmd, "`-supplies`", list)?;
    let mut supplies = Vec::new();
    for t in &texts {
        let r = supply::parse_ref(h, t)?;
        supply::require(h, cmd, &r)?;
        supplies.push(r);
    }
    let path = state::new_group(h, cmd, args.positional[0].as_str())?;
    legacy_pst(h, cmd);
    let name = h.scope.name_of(&path);
    state::add_pst(h, path, supplies);
    Ok(Value::from(name.as_str()))
}

/// The note of a legacy PST command.
fn legacy_pst(h: &mut crate::interp::Host, cmd: &str) {
    h.note(
        UPF0079,
        &format!(
            "`{cmd}` is a legacy command of IEEE Std 1801-2018 (Annex D); no current form can hold a power state table (6.5.6 e, f), so the table is kept as written"
        ),
    );
}

const ADD_PST_STATE: Spec = Spec {
    name: "add_pst_state",
    usage: "add_pst_state state_name -pst table_name -state supply_states",
    positional: (1, 1),
    opts: &[Opt::value("-pst"), Opt::value("-state")],
};

/// `add_pst_state state -pst table -state {s1 s2 ...}` (6.6, D.2.3.3): a row of the table that
/// `create_pst` made, kept as written with a note. A `*` (don't care) is a supply with no state.
/// A row that can hold together with an earlier one is allowed and gets a note. The state names
/// are simple names.
pub(super) fn add_pst_state(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &ADD_PST_STATE)?;
    let h = host(interp);
    let cmd = ADD_PST_STATE.name;
    let (Some(pst), Some(list)) = (args.value("-pst"), args.value("-state")) else {
        let msg = format!("`{cmd}` needs `-pst` and `-state` (6.6)");
        return Err(h.raise(UPF0035, &msg));
    };
    let name = supply::simple_name(h, cmd, args.positional[0].as_str())?;
    let path = match h.scope.resolve(pst.as_str()) {
        Ok(p) => p,
        Err(e) => return Err(crate::load::name_error(h, pst.as_str(), &e)),
    };
    let Some(table) = h.states.psts.get(&path) else {
        let msg = format!(
            "`{cmd}`: `{}` is no PST that an earlier `create_pst` made",
            pst.as_str()
        );
        return Err(h.raise(UPF0071, &msg));
    };
    let supplies = table.supplies.len();
    if table.states.contains(&name) {
        let msg = format!(
            "`{cmd}`: the state `{name}` is defined twice for the PST `{}` (6.6)",
            pst.as_str()
        );
        return Err(h.raise(UPF0070, &msg));
    }
    let values = supply::words(h, cmd, "`-state`", list)?;
    if values.len() != supplies {
        let msg = format!(
            "`{cmd}`: `-state` has {} state names for a PST with {supplies} supplies (6.6)",
            values.len(),
        );
        return Err(supply::bad_value(h, &msg));
    }
    let mut row: Vec<Option<String>> = Vec::new();
    for v in &values {
        if v == "*" {
            row.push(None);
            continue;
        }
        supply::simple_name(h, cmd, v)?;
        row.push(Some(v.clone()));
    }
    let overlap = h
        .states
        .psts
        .get(&path)
        .and_then(|t| state::first_overlap(t, &row))
        .map(str::to_owned);
    if let Some(t) = h.states.psts.get_mut(&path) {
        t.states.insert(name.clone());
        t.rows.push((name.clone(), row));
    }
    legacy_pst(h, cmd);
    if let Some(other) = overlap {
        h.note(
            UPF0075,
            &format!(
                "`{cmd}`: the state `{name}` of the PST `{}` can hold together with the earlier state `{other}`, because of a `*` (6.23)",
                pst.as_str()
            ),
        );
    }
    Ok(Value::from(1))
}

const DESCRIBE_STATE_TRANSITION: Spec = Spec {
    name: "describe_state_transition",
    usage: "describe_state_transition transition_name -object object_name [-from from_list -to to_list] [-paired {{from_state to_state}*}] [-legal | -illegal]",
    positional: (1, 1),
    opts: &[
        Opt::value("-object"),
        Opt::value("-from"),
        Opt::value("-to"),
        Opt::value("-paired"),
        Opt::flag("-legal"),
        Opt::flag("-illegal"),
    ],
};

/// `describe_state_transition name -object o ...` (6.29, D.2.2.2, deprecated): read as
/// `add_state_transition o -transition {name ...}` (D.3), with `-update` when the object has a
/// transition command already, and a note. The object has the kind its name gives.
pub(super) fn describe_state_transition(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &DESCRIBE_STATE_TRANSITION)?;
    let h = host(interp);
    let cmd = DESCRIBE_STATE_TRANSITION.name;
    let Some(obj) = args.value("-object") else {
        let msg = format!("`{cmd}` needs `-object` (D.2.2.2)");
        return Err(h.raise(UPF0035, &msg));
    };
    let name = supply::simple_name(h, cmd, args.positional[0].as_str())?;
    let object = supply::parse_ref(h, obj.as_str())?;
    let kind = state::classify(h, cmd, &object, None)?;
    let mut opts: Vec<(&'static str, Option<String>)> = Vec::new();
    for o in ["-from", "-to", "-paired"] {
        if let Some(v) = args.value(o) {
            opts.push((o, Some(v.as_str().to_owned())));
        }
    }
    for o in ["-legal", "-illegal"] {
        if args.has(o) {
            opts.push((o, None));
        }
    }
    let t = state::transition(h, cmd, &name, &opts)?;
    let update = state::has_transitions(h, &object);
    state::apply_transitions(h, cmd, kind, &object, update, vec![t], false, true)?;
    h.note(
        UPF0038,
        &format!("`{cmd}` is a deprecated command of IEEE Std 1801-2018 (Annex D); it is read as `add_state_transition`"),
    );
    Ok(Value::empty())
}

const LOAD_UPF_PROTECTED: Spec = Spec {
    name: "load_upf_protected",
    usage: "load_upf_protected upf_file_name [-hide_globals] [-scope instance_name_list] [-params param_list]",
    positional: (1, 1),
    opts: &[
        Opt::flag("-hide_globals"),
        Opt::value("-scope"),
        Opt::value("-params"),
    ],
};

/// `load_upf_protected` (6.34, D.2.2.3): read as `load_upf` (Table D.1) with `-params` as
/// `-parameters`, with a note.
pub(super) fn load_upf_protected(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &LOAD_UPF_PROTECTED)?;
    supply::rewritten(host(interp), "load_upf_protected", "`load_upf`");
    let mut out: Vec<Value> = vec![Value::from("load_upf"), args.positional[0].clone()];
    if args.has("-hide_globals") {
        out.push(Value::from("-hide_globals"));
    }
    if let Some(v) = args.value("-scope") {
        out.push(Value::from("-scope"));
        out.push(v.clone());
    }
    if let Some(v) = args.value("-params") {
        out.push(Value::from("-parameters"));
        out.push(v.clone());
    }
    crate::load::cmd_load_upf(interp, &out)
}
