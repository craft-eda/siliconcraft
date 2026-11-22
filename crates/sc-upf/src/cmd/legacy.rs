//! Commands of earlier UPF versions, and (in later tasks) the legacy and deprecated commands
//! of Annex D.

use sc_core::hier_name::seg;
use sc_tclcore::{MoltResult, Value};

use crate::cmd::{Opt, Spec, parse, supply};
use crate::codes::{UPF0002, UPF0033, UPF0035, UPF0041};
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
        domain.path.as_flat().replace('/', "#")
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
