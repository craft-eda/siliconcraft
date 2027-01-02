//! The supply commands (Task 3): ports, nets, sets, states, connections, equivalences,
//! correlations, variations, `-update` (5.10) and the legacy rewrites (Annex D).

use craft_api::diag::{Diagnostic, Severity};
use craft_core::hier_name::{Form, HierPath};
use sc_upf::CommandKind;
use sc_upf::model::{
    Association, Connection, Correlation, Direction, Equivalence, Function, Members, NetState,
    Real, Ref, Resolve, SetConnection, StateValue, SupplyNet, SupplyPort, SupplySet, SupplyState,
    SupplyStates, Variation,
};

use crate::{View, codes, run_in};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn r(path: &str, handle: &[&str]) -> Ref {
    Ref {
        path: p(path),
        handle: handle.iter().map(|h| (*h).to_owned()).collect(),
    }
}

fn v(x: f64) -> Real {
    Real::new(x).unwrap()
}

fn design() -> View {
    View::new(
        "top",
        &[("u1", "mod_a"), ("u2", "mod_a")],
        &[("", "leaf1"), ("u1", "cell")],
    )
}

/// The domains the supply tests name with `-domain`, made on the first line.
const DOMAINS: &str = "create_power_domain PD -elements {} -supply {mine} -supply {retention_supply}; create_power_domain PD1 -elements {}; create_power_domain PD2 -elements {}; create_power_domain A -elements {}; create_power_domain B -elements {}; set_scope u1; create_power_domain PD -elements {}; create_power_domain PD2 -elements {}; set_scope /; set_scope u2; create_power_domain PD -elements {}; set_scope /; ";

fn read(text: &str) -> crate::Run {
    run_in(&format!("{DOMAINS}{text}"), &[], design())
}

/// The kinds of the commands that are not scope changes.
fn kinds(run: &crate::Run) -> Vec<CommandKind> {
    let (m, _) = run.ok();
    m.commands
        .iter()
        .map(|c| c.kind.clone())
        .filter(|k| {
            !matches!(
                k,
                CommandKind::SetScope { .. } | CommandKind::CreateDomain(_)
            )
        })
        .collect()
}

fn notes(run: &crate::Run) -> Vec<Diagnostic> {
    run.ok().1.to_vec()
}

/// The message of the one error the read fails with, after its code.
fn fails(text: &str, code: &str) -> String {
    let run = read(text);
    let d = run.errs();
    let first = d
        .iter()
        .find(|d| d.severity() == Severity::Error)
        .expect("an error");
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

#[test]
fn create_supply_port_records_its_options() {
    let run = read(
        "create_supply_port VDD -direction inout\ncreate_supply_port VSS\n\
         set_scope u1\ncreate_supply_port P -domain PD -direction out\n",
    );
    let k = kinds(&run);
    assert_eq!(
        k[0],
        CommandKind::CreateSupplyPort(SupplyPort {
            name: "VDD".into(),
            domain: None,
            direction: Some(Direction::Inout),
        })
    );
    let CommandKind::CreateSupplyPort(vss) = &k[1] else {
        panic!("{k:?}")
    };
    assert_eq!(vss.direction, None);
    assert_eq!(vss.direction(), Direction::In, "the default of 6.25");
    assert_eq!(
        k[2],
        CommandKind::CreateSupplyPort(SupplyPort {
            name: "P".into(),
            domain: Some(r("u1/PD", &[])),
            direction: Some(Direction::Out),
        })
    );
    let (m, _) = run.ok();
    assert_eq!(m.commands.last().unwrap().scope, p("u1"));
}

#[test]
fn a_supply_port_needs_a_simple_name_and_a_good_direction() {
    let m = fails("create_supply_port a/b\n", "UPF0027");
    assert!(m.contains("`a/b` is not a simple name"), "{m}");
    let m = fails("create_supply_port a.b\n", "UPF0027");
    assert!(m.contains("`a.b`"), "{m}");
    let m = fails("create_supply_port a -direction sideways\n", "UPF0033");
    assert!(m.contains("`sideways`"), "{m}");
}

#[test]
fn a_supply_object_name_is_used_once_per_scope() {
    let m = fails("create_supply_port a\ncreate_supply_port a\n", "UPF0028");
    assert!(m.contains("`/a` is already"), "{m}");
    let m = fails("create_supply_net a\ncreate_supply_net a\n", "UPF0028");
    assert!(m.contains("`/a` is already"), "{m}");
    // A port and a net may share a name, once each, in either order (10.3.2.2.3).
    for text in [
        "create_supply_port a\ncreate_supply_net a\n",
        "create_supply_net a\ncreate_supply_port a\n",
    ] {
        assert_eq!(kinds(&read(text)).len(), 2, "{text}");
        let m = fails(&format!("{text}create_supply_port a\n"), "UPF0028");
        assert!(m.contains("`/a` is already"), "{m}");
        let m = fails(&format!("{text}create_supply_net a\n"), "UPF0028");
        assert!(m.contains("`/a` is already"), "{m}");
        let m = fails(&format!("{text}create_supply_set a -update\n"), "UPF0028");
        assert!(m.contains("already a supply port or net"), "{m}");
    }
    // The net of that name takes a connection.
    read("create_supply_port VDD\ncreate_supply_net VDD\nconnect_supply_net VDD -ports VDD\n").ok();
    // Another scope is another name.
    let run = read("create_supply_port a\nset_scope u1\ncreate_supply_net a\n");
    assert_eq!(kinds(&run).len(), 2);
}

#[test]
fn create_supply_net_records_its_options() {
    let run = read(
        "create_supply_net n1 -resolve one_hot\ncreate_supply_net n2 -domain PD -resolve my_fn\n\
         create_supply_net n3\n",
    );
    let k = kinds(&run);
    assert_eq!(
        k[0],
        CommandKind::CreateSupplyNet(SupplyNet {
            name: "n1".into(),
            domain: None,
            reuse: false,
            resolve: Some(Resolve::OneHot),
        })
    );
    let CommandKind::CreateSupplyNet(n2) = &k[1] else {
        panic!("{k:?}")
    };
    assert_eq!(n2.resolve, Some(Resolve::Function("my_fn".into())));
    assert_eq!(n2.domain, Some(r("PD", &[])));
    let CommandKind::CreateSupplyNet(n3) = &k[2] else {
        panic!("{k:?}")
    };
    assert_eq!(n3.resolve(), Resolve::Unresolved, "the default of 6.24");
}

#[test]
fn reuse_follows_6_24() {
    let ok = read(
        "create_supply_net n -domain A -resolve one_hot\ncreate_supply_net n -domain B -reuse -resolve one_hot\n",
    );
    let CommandKind::CreateSupplyNet(second) = &kinds(&ok)[1] else {
        panic!()
    };
    assert!(second.reuse);
    let m = fails("create_supply_net n -reuse\n", "UPF0035");
    assert!(m.contains("`-reuse` needs `-domain`"), "{m}");
    let m = fails("create_supply_net n -domain B -reuse\n", "UPF0043");
    assert!(m.contains("`-reuse` needs a supply net `n`"), "{m}");
    let m = fails(
        "create_supply_net n -domain A -resolve one_hot\ncreate_supply_net n -domain B -reuse -resolve parallel\n",
        "UPF0031",
    );
    assert!(
        m.contains("`-resolve parallel` conflicts with `-resolve one_hot`"),
        "{m}"
    );
    let m = fails(
        "create_supply_net n -domain A\ncreate_supply_net n -domain A -reuse\n",
        "UPF0043",
    );
    assert!(m.contains("a net of this domain already"), "{m}");
    let m = fails(
        "create_supply_net n -domain A\ncreate_supply_net n -domain B -reuse\ncreate_supply_net n -domain B -reuse\n",
        "UPF0043",
    );
    assert!(m.contains("a net of this domain already"), "{m}");
    // The creating command left `-resolve` at its default.
    let m = fails(
        "create_supply_net n -domain A\ncreate_supply_net n -domain B -reuse -resolve one_hot\n",
        "UPF0031",
    );
    assert!(m.contains("conflicts with `-resolve unresolved`"), "{m}");
}

#[test]
fn create_supply_set_records_its_functions() {
    let run = read(
        "create_supply_net vdd\ncreate_supply_net vss\n\
         create_supply_set SS -function {power vdd} -function {ground vss}\n",
    );
    assert_eq!(
        kinds(&run)[2],
        CommandKind::CreateSupplySet(SupplySet {
            name: r("SS", &[]),
            update: false,
            functions: vec![
                (Function::Power, r("vdd", &[])),
                (Function::Ground, r("vss", &[]))
            ],
        })
    );
}

#[test]
fn a_supply_set_function_is_checked() {
    let m = fails(
        "create_supply_net v\ncreate_supply_set S -function {sky v}\n",
        "UPF0033",
    );
    assert!(m.contains("`sky` is not a supply function"), "{m}");
    let m = fails("create_supply_set S -function {power nosuch}\n", "UPF0032");
    assert!(m.contains("`/nosuch`"), "{m}");
    let m = fails("create_supply_set S -function power\n", "UPF0033");
    assert!(m.contains("is not `{func_name net_name}`"), "{m}");
    let m = fails(
        "create_supply_net a\ncreate_supply_net b\ncreate_supply_set S -function {power a} -function {power b}\n",
        "UPF0031",
    );
    assert!(m.contains("`power` is bound to `/a` and to `/b`"), "{m}");
}

#[test]
fn a_supply_set_is_refined_with_update() {
    let run = read(
        "create_supply_net a\ncreate_supply_net b\ncreate_supply_net w\n\
         create_supply_set S -function {power a}\n\
         create_supply_set S -update -function {ground b} -function {nwell w}\n\
         create_supply_set S -update -function {power a}\n",
    );
    let k = kinds(&run);
    assert_eq!(
        k[4],
        CommandKind::CreateSupplySet(SupplySet {
            name: r("S", &[]),
            update: true,
            functions: vec![
                (Function::Ground, r("b", &[])),
                (Function::Nwell, r("w", &[]))
            ],
        })
    );
    // The same function on the same net again is no conflict.
    assert_eq!(k.len(), 6);
}

#[test]
fn update_follows_5_10() {
    let m = fails("create_supply_set S -update\n", "UPF0029");
    assert!(
        m.contains("`-update` for `/S`") && m.contains("(5.10)"),
        "{m}"
    );
    let m = fails("create_supply_set S\ncreate_supply_set S\n", "UPF0030");
    assert!(m.contains("needs `-update`"), "{m}");
    let m = fails(
        "create_supply_net a\ncreate_supply_net b\ncreate_supply_set S -function {power a}\n\
         create_supply_set S -update -function {power b}\n",
        "UPF0031",
    );
    assert!(
        m.contains("has the function `power` on `/a`; `/b` conflicts"),
        "{m}"
    );
    // A set and a port share one name space.
    let m = fails(
        "create_supply_port S\ncreate_supply_set S -update\n",
        "UPF0028",
    );
    assert!(m.contains("already a supply port or net"), "{m}");
}

#[test]
fn a_supply_set_handle_is_refined_with_update() {
    let run = read(
        "create_supply_net bias\ncreate_supply_set PD1.primary -update -function {nwell bias}\n",
    );
    assert_eq!(
        kinds(&run)[1],
        CommandKind::CreateSupplySet(SupplySet {
            name: r("PD1", &["primary"]),
            update: true,
            functions: vec![(Function::Nwell, r("bias", &[]))],
        })
    );
    let m = fails("create_supply_set PD1.primary\n", "UPF0030");
    assert!(m.contains("supply set handle"), "{m}");
}

#[test]
fn names_are_relative_to_the_scope_and_rooted_after_a_slash() {
    let run = read(
        "set_scope u1\ncreate_supply_net n\nset_scope /\ncreate_supply_set S -function {power u1/n}\n\
         create_supply_set T -function {power /u1/n}\n",
    );
    let k = kinds(&run);
    let CommandKind::CreateSupplySet(s) = &k[1] else {
        panic!("{k:?}")
    };
    assert_eq!(s.functions, vec![(Function::Power, r("u1/n", &[]))]);
    let CommandKind::CreateSupplySet(t) = &k[2] else {
        panic!("{k:?}")
    };
    assert_eq!(t.functions, s.functions);
}

#[test]
fn associate_supply_set_records_sets_and_handle() {
    let run = read(
        "create_supply_set A\ncreate_supply_set B\n\
         associate_supply_set {A B PD1.primary}\n\
         associate_supply_set A -handle U1/PD1.my_iso.isolation_supply\\[1\\]\n",
    );
    let k = kinds(&run);
    assert_eq!(
        k[2],
        CommandKind::AssociateSupplySet(Association {
            sets: vec![r("A", &[]), r("B", &[]), r("PD1", &["primary"])],
            handle: None,
        })
    );
    assert_eq!(
        k[3],
        CommandKind::AssociateSupplySet(Association {
            sets: vec![r("A", &[])],
            handle: Some(r("U1/PD1", &["my_iso", "isolation_supply[1]"])),
        })
    );
}

#[test]
fn associate_supply_set_is_checked() {
    let m = fails("create_supply_set A\nassociate_supply_set A\n", "UPF0035");
    assert!(m.contains("two or more supply sets"), "{m}");
    let m = fails(
        "create_supply_set A\nassociate_supply_set {A nosuch}\n",
        "UPF0032",
    );
    assert!(m.contains("`/nosuch` is not a supply set"), "{m}");
    let m = fails(
        "create_supply_set A\ncreate_supply_set B\nassociate_supply_set {A B} -handle PD.iso.isolation_supply\n",
        "UPF0039",
    );
    assert!(m.contains("takes one supply set, not 2"), "{m}");
    let m = fails(
        "create_supply_set A\nassociate_supply_set A -handle PD\n",
        "UPF0033",
    );
    assert!(m.contains("not a supply set handle"), "{m}");
    // A user set handle takes several.
    let ok = read(
        "create_supply_set A\ncreate_supply_set B\nassociate_supply_set {A B} -handle PD.mine\n",
    );
    assert_eq!(kinds(&ok).len(), 3);
}

#[test]
fn connect_supply_net_records_ports_and_pins() {
    let run = read(
        "create_supply_net VDD\ncreate_supply_port top_p\n\
         connect_supply_net VDD -ports {top_p u1/cell/VDD_PIN}\n",
    );
    assert_eq!(
        kinds(&run)[2],
        CommandKind::ConnectSupplyNet(Connection {
            net: r("VDD", &[]),
            ports: vec![p("top_p"), p("u1/cell/VDD_PIN")],
            pg_types: vec![],
            elements: None,
            cells: None,
            domain: None,
            vct: None,
        })
    );
    let m = fails(
        "create_supply_net VDD\nconnect_supply_net VDD -ports {u1/nosuch/VDD}\n",
        "UPF0032",
    );
    assert!(m.contains("the port `/u1/nosuch/VDD`"), "{m}");
}

#[test]
fn connect_supply_net_by_pg_type() {
    let run = read(
        "create_supply_net VDD\n\
         connect_supply_net VDD -pg_type {primary_power backup_power} -pg_type nwell -cells {INV BUF} -domain PD -elements {u1 u1/cell} -vct SV_TIED\n",
    );
    assert_eq!(
        kinds(&run)[1],
        CommandKind::ConnectSupplyNet(Connection {
            net: r("VDD", &[]),
            ports: vec![],
            pg_types: vec![
                "primary_power".into(),
                "backup_power".into(),
                "nwell".into()
            ],
            elements: Some(vec![p("u1"), p("u1/cell")]),
            cells: Some(vec!["INV".into(), "BUF".into()]),
            domain: Some(r("PD", &[])),
            vct: Some("SV_TIED".into()),
        })
    );
}

#[test]
fn connect_supply_net_follows_6_14() {
    let m = fails("connect_supply_net VDD -ports {a}\n", "UPF0032");
    assert!(m.contains("`/VDD` is not a supply object"), "{m}");
    let pre = "create_supply_net VDD\ncreate_supply_port a\n";
    let m = fails(
        &format!("{pre}connect_supply_net VDD -ports a -cells X\n"),
        "UPF0034",
    );
    assert!(m.contains("`-ports` excludes `-cells`"), "{m}");
    let m = fails(
        &format!("{pre}connect_supply_net VDD -cells X\n"),
        "UPF0035",
    );
    assert!(m.contains("needs `-ports` or `-pg_type`"), "{m}");
    let m = fails(
        &format!("{pre}connect_supply_net VDD -pg_type nwell\n"),
        "UPF0035",
    );
    assert!(m.contains("`-pg_type` needs one or more of"), "{m}");
    let m = fails(
        &format!("{pre}connect_supply_net VDD -pg_type nwell -elements {{nosuch}}\n"),
        "UPF0032",
    );
    assert!(m.contains("the instance `/nosuch`"), "{m}");
    let m = fails(
        &format!("{pre}connect_supply_net VDD -pg_type {{}} -cells X\n"),
        "UPF0033",
    );
    assert!(m.contains("has no pg_type"), "{m}");
}

#[test]
fn connect_supply_set_records_its_options() {
    let run = read(
        "create_supply_set S\n\
         connect_supply_set S -connect {power {primary_power backup_power}} -connect {ground primary_ground} -elements {u1} -exclude_elements {} -transitive\n\
         connect_supply_set S -transitive FALSE\nconnect_supply_set S\n",
    );
    let k = kinds(&run);
    assert_eq!(
        k[1],
        CommandKind::ConnectSupplySet(SetConnection {
            set: r("S", &[]),
            connect: vec![
                (
                    Function::Power,
                    vec!["primary_power".into(), "backup_power".into()]
                ),
                (Function::Ground, vec!["primary_ground".into()]),
            ],
            elements: Some(vec![p("u1")]),
            exclude_elements: Some(vec![]),
            transitive: Some(true),
        })
    );
    let CommandKind::ConnectSupplySet(second) = &k[2] else {
        panic!()
    };
    assert_eq!(second.transitive, Some(false));
    assert_eq!(second.elements, None, "absent is not empty");
    let CommandKind::ConnectSupplySet(third) = &k[3] else {
        panic!()
    };
    assert_eq!(third.transitive, None);
    assert!(third.transitive(), "the default of 6.15 is TRUE");
}

#[test]
fn connect_supply_set_is_checked() {
    let m = fails(
        "create_supply_set S\nconnect_supply_set S -connect {sky x}\n",
        "UPF0033",
    );
    assert!(m.contains("`sky` is not a supply function"), "{m}");
    let m = fails(
        "create_supply_set S\nconnect_supply_set S -connect {power}\n",
        "UPF0033",
    );
    assert!(m.contains("is not `{supply_function pg_type_list}`"), "{m}");
    let m = fails("connect_supply_set Nope\n", "UPF0032");
    assert!(m.contains("`/Nope` is not a supply set"), "{m}");
}

#[test]
fn set_equivalent_records_nets_and_sets() {
    let run = read(
        "set_equivalent -nets {VSS SS1.ground SS2.ground}\n\
         set_equivalent -function_only -interchangeable FALSE -sets {A B}\n\
         set_equivalent -function_only -nets {a b}\n",
    );
    let k = kinds(&run);
    assert_eq!(
        k[0],
        CommandKind::SetEquivalent(Equivalence {
            members: Members::Nets,
            names: vec![r("VSS", &[]), r("SS1", &["ground"]), r("SS2", &["ground"])],
            function_only: false,
            interchangeable: None,
        })
    );
    let CommandKind::SetEquivalent(e) = &k[0] else {
        panic!()
    };
    assert!(
        e.interchangeable(),
        "electrical equivalence is interchangeable"
    );
    let CommandKind::SetEquivalent(e) = &k[1] else {
        panic!()
    };
    assert_eq!(e.members, Members::Sets);
    assert!(e.function_only && e.interchangeable == Some(false));
    assert!(
        !e.interchangeable(),
        "functional and non-interchangeable (6.44)"
    );
    let CommandKind::SetEquivalent(e) = &k[2] else {
        panic!()
    };
    assert!(
        e.interchangeable(),
        "functional, interchangeable by default"
    );
}

#[test]
fn set_equivalent_is_checked() {
    let m = fails("set_equivalent -nets {a b} -sets {c d}\n", "UPF0034");
    assert!(m.contains("`-nets` and `-sets` exclude each other"), "{m}");
    let m = fails("set_equivalent -function_only\n", "UPF0035");
    assert!(m.contains("needs `-nets` or `-sets`"), "{m}");
    let m = fails("set_equivalent -nets {a}\n", "UPF0033");
    assert!(m.contains("two or more supplies equivalent, not 1"), "{m}");
    // `-interchangeable` alone has no meaning: a note, the option is kept.
    let run = read("set_equivalent -interchangeable -nets {a b}\n");
    let n = notes(&run);
    assert_eq!(codes(&n), ["UPF0040"]);
    assert_eq!(n[0].severity(), Severity::Note);
    let CommandKind::SetEquivalent(e) = &kinds(&run)[0] else {
        panic!()
    };
    assert_eq!(e.interchangeable, Some(true));
}

#[test]
fn set_correlated_records_groups() {
    let run =
        read("set_correlated -nets {{VDD1 VDD2} {VDD3 VDD4}}\nset_correlated -sets {{SS1 SS2}}\n");
    let k = kinds(&run);
    assert_eq!(
        k[0],
        CommandKind::SetCorrelated(Correlation {
            members: Members::Nets,
            groups: vec![
                vec![r("VDD1", &[]), r("VDD2", &[])],
                vec![r("VDD3", &[]), r("VDD4", &[])]
            ],
        })
    );
    let CommandKind::SetCorrelated(c) = &k[1] else {
        panic!()
    };
    assert_eq!(c.members, Members::Sets);
}

#[test]
fn set_correlated_is_checked() {
    let m = fails("set_correlated -nets {VDD1 VDD2}\n", "UPF0033");
    assert!(
        m.contains("the sublist `VDD1` has fewer than two names"),
        "{m}"
    );
    let m = fails("set_correlated -nets {{a b}} -sets {{c d}}\n", "UPF0034");
    assert!(m.contains("exclude each other"), "{m}");
    let m = fails("set_correlated\n", "UPF0035");
    assert!(m.contains("needs `-nets` or `-sets`"), "{m}");
}

#[test]
fn set_variation_records_the_range() {
    let run = read(
        "set_variation -supply {vdd1 vdd2} -range {0.95 1.05}\nset_variation -supply vdd1 -range {0.95 1.05}\n",
    );
    assert_eq!(
        kinds(&run)[0],
        CommandKind::SetVariation(Variation {
            supplies: vec![r("vdd1", &[]), r("vdd2", &[])],
            low: v(0.95),
            high: v(1.05),
        })
    );
}

#[test]
fn set_variation_is_checked() {
    let m = fails("set_variation -supply a\n", "UPF0035");
    assert!(m.contains("needs `-supply` and `-range`"), "{m}");
    let m = fails("set_variation -supply a -range {1.1 0.9}\n", "UPF0033");
    assert!(
        m.contains("low factor `1.1` is above the high factor `0.9`"),
        "{m}"
    );
    let m = fails("set_variation -supply a -range {x 1}\n", "UPF0033");
    assert!(m.contains("`x` is not a voltage"), "{m}");
    let m = fails("set_variation -supply a -range {0.9}\n", "UPF0033");
    assert!(m.contains("is not `{low_factor high_factor}`"), "{m}");
    let m = fails(
        "set_variation -supply {a b} -range {0.9 1.1}\nset_variation -supply b -range {0.8 1.1}\n",
        "UPF0037",
    );
    assert!(
        m.contains("`/b` has the variation {0.9 1.1} already"),
        "{m}"
    );
}

#[test]
fn add_supply_state_records_its_states() {
    let run = read(
        "create_supply_net n\ncreate_supply_set S\n\
         add_supply_state n -state {active 0.9} -state {part {PARTIAL_ON 0.7}} -state {off_state off}\n\
         add_supply_state S.power -state {on {FULL_ON 1}}\n",
    );
    let k = kinds(&run);
    assert_eq!(
        k[2],
        CommandKind::AddSupplyState(SupplyStates {
            object: r("n", &[]),
            states: vec![
                SupplyState {
                    name: "active".into(),
                    value: StateValue::On {
                        net_state: None,
                        nom: Some(v(0.9)),
                        min: None,
                        max: None
                    },
                },
                SupplyState {
                    name: "part".into(),
                    value: StateValue::On {
                        net_state: Some(NetState::PartialOn),
                        nom: Some(v(0.7)),
                        min: None,
                        max: None
                    },
                },
                SupplyState {
                    name: "off_state".into(),
                    value: StateValue::Off
                },
            ],
        })
    );
    let CommandKind::AddSupplyState(s) = &k[2] else {
        panic!()
    };
    assert_eq!(
        s.states[0].value.net_state(),
        Some(NetState::FullOn),
        "the default of 6.8"
    );
    assert_eq!(s.states[2].value.net_state(), None);
    let CommandKind::AddSupplyState(s) = &k[3] else {
        panic!()
    };
    assert_eq!(s.object, r("S", &["power"]));
}

#[test]
fn add_supply_state_is_checked() {
    let m = fails("add_supply_state nosuch -state {a 1}\n", "UPF0032");
    assert!(m.contains("`/nosuch`"), "{m}");
    let pre = "create_supply_net n\n";
    let m = fails(
        &format!("{pre}add_supply_state n -state {{a 0.8 0.9}}\n"),
        "UPF0033",
    );
    assert!(m.contains("not `{name value}`"), "{m}");
    let m = fails(
        &format!("{pre}add_supply_state n -state {{a {{0.8 0.9}}}}\n"),
        "UPF0033",
    );
    assert!(m.contains("the state value `0.8 0.9`"), "{m}");
    let m = fails(
        &format!("{pre}add_supply_state n -state {{a {{HALF_ON 0.9}}}}\n"),
        "UPF0033",
    );
    assert!(
        m.contains("`HALF_ON` is not a voltage") || m.contains("the state value"),
        "{m}"
    );
    let m = fails(
        &format!("{pre}add_supply_state n -state {{a 0.9}} -state {{a 1.0}}\n"),
        "UPF0036",
    );
    assert!(m.contains("the state `a` of `/n` has another value"), "{m}");
    let m = fails(
        &format!("{pre}add_supply_state n -state {{a 0.9}}\nadd_supply_state n -state {{a off}}\n"),
        "UPF0036",
    );
    assert!(m.contains("`a`"), "{m}");
    // The same value again is no conflict.
    let ok = read(&format!(
        "{pre}add_supply_state n -state {{a 0.9}}\nadd_supply_state n -state {{a 0.9}}\n"
    ));
    assert_eq!(kinds(&ok).len(), 3);
}

#[test]
fn add_port_state_is_rewritten_to_add_supply_state() {
    let legacy = read(
        "create_supply_port VN1\nadd_port_state VN1 -state {active_state 0.90} -state {off_state off}\n",
    );
    let current = read(
        "create_supply_port VN1\nadd_supply_state VN1 -state {active_state 0.90} -state {off_state off}\n",
    );
    // The record is the one of the current form.
    assert_eq!(kinds(&legacy), kinds(&current));
    let n = notes(&legacy);
    assert_eq!(codes(&n), ["UPF0038"]);
    assert_eq!(n[0].severity(), Severity::Note);
    assert!(
        n[0].message.contains("`add_port_state`") && n[0].message.contains("`add_supply_state`"),
        "{}",
        n[0].message
    );
    assert_eq!(notes(&current), [] as [craft_api::diag::Diagnostic; 0]);
}

#[test]
fn add_port_state_takes_the_legacy_forms_and_needs_a_port() {
    let run = read(
        "create_supply_port P\nadd_port_state P -state {a {0.8 1.0}} -state {b {0.8 0.9 1.0}}\n",
    );
    let CommandKind::AddSupplyState(s) = &kinds(&run)[1] else {
        panic!()
    };
    assert_eq!(
        s.states[0].value,
        StateValue::On {
            net_state: None,
            nom: None,
            min: Some(v(0.8)),
            max: Some(v(1.0))
        }
    );
    assert_eq!(
        s.states[1].value,
        StateValue::On {
            net_state: None,
            nom: Some(v(0.9)),
            min: Some(v(0.8)),
            max: Some(v(1.0))
        }
    );
    // `add_supply_state` does not take the forms.
    let m = fails(
        "create_supply_port P\nadd_supply_state P -state {a {0.8 1.0}}\n",
        "UPF0033",
    );
    assert!(m.contains("the state value `0.8 1.0`"), "{m}");
    // 6.4: the port has to be there, and to be a port.
    let m = fails("add_port_state nosuch -state {a 1}\n", "UPF0032");
    assert!(m.contains("not a supply port"), "{m}");
    let m = fails(
        "create_supply_net n\nadd_port_state n -state {a 1}\n",
        "UPF0032",
    );
    assert!(m.contains("`/n` is not a supply port"), "{m}");
    // The command gives the name of the port.
    let ok = read(
        "set_scope u1\ncreate_supply_port P\nif {[add_port_state P -state {a 1}] ne \"/u1/P\"} { error bad }\n",
    );
    assert_eq!(codes(&notes(&ok)), ["UPF0038"]);
}

#[test]
fn set_domain_supply_net_is_rewritten() {
    let run = read(
        "create_supply_net PG1\ncreate_supply_net PG0\n\
         if {[set_domain_supply_net PD1 -primary_power_net PG1 -primary_ground_net PG0] != 1} { error bad }\n",
    );
    let k = kinds(&run);
    assert_eq!(
        k[2],
        CommandKind::CreateSupplySet(SupplySet {
            name: r("legacy#PD1#primary_nets", &[]),
            update: false,
            functions: vec![
                (Function::Power, r("PG1", &[])),
                (Function::Ground, r("PG0", &[]))
            ],
        })
    );
    assert_eq!(
        k[3],
        CommandKind::AssociateSupplySet(Association {
            sets: vec![r("legacy#PD1#primary_nets", &[])],
            handle: Some(r("PD1", &["primary"])),
        })
    );
    let n = notes(&run);
    assert_eq!(codes(&n), ["UPF0038"]);
    assert!(
        n[0].message.contains("`set_domain_supply_net`")
            && n[0].message.contains("associate_supply_set -handle"),
        "{}",
        n[0].message
    );
}

#[test]
fn set_domain_supply_net_is_checked() {
    let m = fails(
        "create_supply_net a\nset_domain_supply_net PD -primary_power_net a\n",
        "UPF0035",
    );
    assert!(
        m.contains("needs `-primary_power_net` and `-primary_ground_net`"),
        "{m}"
    );
    let m = fails(
        "create_supply_net a\nset_domain_supply_net PD -primary_power_net a -primary_ground_net nosuch\n",
        "UPF0032",
    );
    assert!(m.contains("`/nosuch`"), "{m}");
    // A second command for one domain is the error of 6.43.
    let m = fails(
        "create_supply_net a\ncreate_supply_net b\n\
         set_domain_supply_net PD -primary_power_net a -primary_ground_net b\n\
         set_domain_supply_net PD -primary_power_net a -primary_ground_net b\n",
        "UPF0041",
    );
    assert!(m.contains("the primary supply set of `/PD`"), "{m}");
    // Two domains of one name in two scopes, and a set of the user, do not collide.
    let run = read(
        "create_supply_net a\ncreate_supply_net b\ncreate_supply_set PD_primary_nets\n\
         set_domain_supply_net u1/PD -primary_power_net a -primary_ground_net b\n\
         set_domain_supply_net u2/PD -primary_power_net a -primary_ground_net b\n",
    );
    assert_eq!(kinds(&run).len(), 7);
}

#[test]
fn a_domain_decides_the_scope_of_a_port_or_net() {
    // The same name in the scope of two domains is two objects, and not one of the current scope.
    let run = read(
        "create_supply_net n -domain u1/PD\ncreate_supply_net n -domain u2/PD\ncreate_supply_net n\n",
    );
    assert_eq!(kinds(&run).len(), 3);
    // A port of the name of a net in the same scope is allowed (10.3.2.2.3), a second one is not.
    read("create_supply_net n -domain u1/PD\ncreate_supply_port n -domain u1/PD2\n").ok();
    let m = fails(
        "create_supply_port n -domain u1/PD\ncreate_supply_port n -domain u1/PD2\n",
        "UPF0028",
    );
    assert!(m.contains("`/u1/n` is already"), "{m}");
}

#[test]
fn only_nets_and_ports_are_nets() {
    let pre = "create_supply_set SS\n";
    let m = fails(
        &format!("{pre}add_supply_state SS -state {{a 1}}\n"),
        "UPF0032",
    );
    assert!(m.contains("`/SS`"), "{m}");
    let m = fails(
        &format!("{pre}create_supply_set T -function {{power SS}}\n"),
        "UPF0032",
    );
    assert!(m.contains("`/SS`"), "{m}");
    let m = fails(
        &format!("{pre}create_supply_set T -function {{power u1}}\n"),
        "UPF0032",
    );
    assert!(m.contains("`/u1`"), "{m}");
    let m = fails(
        "create_supply_net n\nadd_port_state u1 -state {a 1}\n",
        "UPF0032",
    );
    assert!(m.contains("`/u1` is not a supply port"), "{m}");
    let m = fails(
        "create_supply_port p\ncreate_supply_net n\nconnect_supply_net n -pg_type x -elements {p}\n",
        "UPF0032",
    );
    assert!(m.contains("the instance `/p`"), "{m}");
    // A function of a set is a net.
    let ok = read(&format!(
        "{pre}create_supply_net n\nadd_supply_state SS.power -state {{a 1}}\n"
    ));
    assert_eq!(kinds(&ok).len(), 3);
}

#[test]
fn a_net_of_a_domain_is_no_function_of_a_set() {
    let m = fails(
        "create_supply_net n -domain PD\ncreate_supply_set S -function {power n}\n",
        "UPF0042",
    );
    assert!(m.contains("`/n` was made with `-domain`"), "{m}");
}

#[test]
fn a_user_handle_named_like_a_strategy_handle_takes_several_sets() {
    let ok = read(
        "create_supply_set A\ncreate_supply_set B\nassociate_supply_set {A B} -handle PD.retention_supply\n",
    );
    assert_eq!(kinds(&ok).len(), 3);
}

#[test]
fn the_legacy_port_state_follows_d_2_3_2() {
    let m = fails(
        "create_supply_port P\nadd_port_state P -state {a {FULL_ON 0.9}}\n",
        "UPF0033",
    );
    assert!(m.contains("`FULL_ON` is not a voltage"), "{m}");
    let m = fails(
        "create_supply_port P\nadd_port_state P -state {a {1.0 0.9}}\n",
        "UPF0033",
    );
    assert!(m.contains("min <= nom <= max"), "{m}");
}

#[test]
fn an_option_that_is_repeated_where_it_may_not_be_is_still_an_error() {
    let m = fails(
        "create_supply_port a -direction in -direction out\n",
        "UPF0012",
    );
    assert!(m.contains("`-direction` twice"), "{m}");
}
