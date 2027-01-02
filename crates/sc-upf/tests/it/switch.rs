//! `create_power_switch` (6.22) and `map_power_switch` (6.35) (Task 6b).

use craft_api::diag::Severity;
use craft_core::hier_name::{Form, HierPath};
use sc_upf::CommandKind;
use sc_upf::expr::Expr;
use sc_upf::model::{Direction, Grain, PowerSwitch, SwitchStateKind};

use crate::{View, codes, run_in};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn design() -> View {
    View::new("top", &[("u1", "mod_a")], &[("", "sw_a"), ("", "sw_b")])
        .port("", "en", Some(Direction::In))
        .net("", "ack_net")
}

const PRE: &str = "create_supply_net VDD; create_supply_net VDDG; create_supply_set SS -function {power VDDG} -function {ground VDD};\n";

fn read(text: &str) -> crate::Run {
    run_in(&format!("{PRE}{text}"), &[], design())
}

fn fails(text: &str, code: &str) -> String {
    let run = read(text);
    let d = run.errs();
    let first = d.iter().find(|d| d.severity() == Severity::Error).unwrap();
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

fn switches(run: &crate::Run) -> Vec<PowerSwitch> {
    run.ok()
        .0
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::CreatePowerSwitch(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

const SW: &str = "create_power_switch sw -output_supply_port {outp VDDG} -input_supply_port {inp VDD} -control_port {c en} -ack_port {ack ack_net {c}} -ack_delay {ack 2ns} -on_state {on inp {c}} -off_state {off {!c}} -supply_set SS\n";

#[test]
fn a_power_switch_is_recorded_with_its_ports_and_states() {
    let run = read(SW);
    let s = &switches(&run)[0];
    assert_eq!(s.name, p("sw"));
    assert_eq!(s.grain(), Grain::Coarse);
    assert_eq!(s.grain, None, "the default is not written into the model");
    assert_eq!(s.output.as_ref().unwrap().port, "outp");
    assert_eq!(
        s.output.as_ref().unwrap().net.as_ref().unwrap().path,
        p("VDDG")
    );
    assert_eq!(s.inputs.len(), 1);
    assert_eq!(s.controls[0].port, "c");
    assert_eq!(s.controls[0].net, Some(p("en")));
    assert_eq!(s.acks[0].net, Some(p("ack_net")));
    assert_eq!(s.ack_delays, [("ack".to_owned(), "2ns".to_owned())]);
    assert_eq!(s.supply_set.as_ref().unwrap().path, p("SS"));
    assert_eq!(s.states.len(), 2);
    assert_eq!(s.states[0].kind, SwitchStateKind::On);
    assert_eq!(s.states[0].input.as_deref(), Some("inp"));
    // The names of the expression are rooted in the scope of the switch (6.22).
    let mut names = Vec::new();
    s.states[0]
        .expr
        .names(&mut |n, _, _| names.push(n.target.path.clone()));
    assert_eq!(names, [p("sw/c")]);
    assert!(
        matches!(s.states[1].expr, Expr::Not(_)),
        "{:?}",
        s.states[1].expr
    );
    // The ports exist at once: a state can be added to the supply port of the switch.
    read(&format!("{SW}add_supply_state sw/inp -state {{on 1.0}}\n")).ok();
}

#[test]
fn the_rules_of_6_22_on_the_type() {
    let m = fails(
        "create_power_switch s -input_supply_port {i VDD}\n",
        "UPF0123",
    );
    assert!(
        m.contains("`coarse_grain` switch needs `-output_supply_port`"),
        "{m}"
    );
    let m = fails(
        "create_power_switch s -switch_type fine_grain -input_supply_port {i VDD}\n",
        "UPF0123",
    );
    assert!(m.contains("`fine_grain` switch needs `-instances`"), "{m}");
    // A fine-grain switch with instances and no output is fine.
    let run = read("create_power_switch s -switch_type fine_grain -instances {sw_a sw_b}\n");
    assert_eq!(switches(&run)[0].instances, [p("sw_a"), p("sw_b")]);
    let m = fails(
        "create_power_switch s -output_supply_port {o VDDG} -input_supply_port {i VDD} -on_state {on nosuch {1}}\n",
        "UPF0123",
    );
    assert!(m.contains("input supply port `nosuch`"), "{m}");
    let m = fails(
        "create_power_switch s -output_supply_port {o VDDG} -input_supply_port {i VDD} -control_port {c en} -off_state {a {c}} -off_state {b {!c}}\n",
        "UPF0124",
    );
    assert!(m.contains("2 `-off_state`"), "{m}");
    let m = fails(
        "create_power_switch s -output_supply_port {o VDDG} -input_supply_port {i VDD} -control_port {c en} -on_state {a i {c}} -error_state {a {!c}}\n",
        "UPF0070",
    );
    assert!(m.contains("state `a` is defined twice"), "{m}");
    let m = fails(
        "create_power_switch s -output_supply_port {o VDDG} -input_supply_port {o VDD}\n",
        "UPF0070",
    );
    assert!(m.contains("`o`"), "{m}");
    let m = fails(
        "create_power_switch s -output_supply_port {o nosuch} -input_supply_port {i VDD}\n",
        "UPF0032",
    );
    assert!(m.contains("nosuch"), "{m}");
    let m = fails(
        "create_power_switch s -output_supply_port {o VDDG} -input_supply_port {i VDD} -control_port {c nolog}\n",
        "UPF0044",
    );
    assert!(m.contains("`nolog`"), "{m}");
    let m = fails(
        "create_power_switch s -output_supply_port {o VDDG} -input_supply_port {i VDD} -control_port {c en} -on_state {a i {c &}}\n",
        "UPF0056",
    );
    assert!(m.contains("-on_state"), "{m}");
}

#[test]
fn update_of_a_switch_adds_instances_only() {
    let run = read(&format!(
        "{SW}create_power_switch sw -update -instances {{sw_a}}\ncreate_power_switch sw -update -instances {{sw_b sw_a}}\n"
    ));
    let s = switches(&run);
    assert!(s[1].update);
    assert_eq!(s[1].instances, [p("sw_a")]);
    let m = fails(
        &format!("{SW}create_power_switch sw -update -control_port {{d en}}\n"),
        "UPF0125",
    );
    assert!(
        m.contains("`-control_port`") && m.contains("only `-instances`"),
        "{m}"
    );
    let m = fails(
        "create_power_switch nosuch -update -instances {sw_a}\n",
        "UPF0029",
    );
    assert!(m.contains("/nosuch"), "{m}");
    let m = fails(&format!("{SW}{SW}"), "UPF0030");
    assert!(m.contains("/sw"), "{m}");
}

#[test]
fn map_power_switch_names_switches_and_their_ports() {
    let run = read(&format!(
        "{SW}map_power_switch sw -lib_cells {{HDR1}} -port_map {{{{vin inp}} {{vout outp}} {{ctrl c}} {{ackp ack}}}}\n"
    ));
    let m = run
        .ok()
        .0
        .commands
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::MapPowerSwitch(m) => Some(m.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(m.switches, [p("sw")]);
    assert_eq!(m.lib_cells, ["HDR1"]);
    assert_eq!(
        m.port_map.as_ref().unwrap()[1],
        ("vout".to_owned(), "outp".to_owned())
    );
    // Named association (6.35): no map is `None`.
    let run = read(&format!("{SW}map_power_switch sw -lib_cells {{HDR1}}\n"));
    assert_eq!(codes(run.ok().1), [] as [&str; 0]);
    let m = fails("map_power_switch nosuch -lib_cells {A}\n", "UPF0126");
    assert!(m.contains("`nosuch`"), "{m}");
    let m = fails(
        &format!("{SW}map_power_switch {{}} -lib_cells {{A}}\n"),
        "UPF0033",
    );
    assert!(m.contains("empty"), "{m}");
    let m = fails(
        &format!("{SW}map_power_switch sw -lib_cells {{A}} -port_map {{{{x nosuch}}}}\n"),
        "UPF0127",
    );
    assert!(m.contains("`x nosuch`"), "{m}");
    let m = fails(&format!("{SW}map_power_switch sw\n"), "UPF0112");
    assert!(m.contains("-lib_cells"), "{m}");
}

#[test]
fn an_acknowledge_port_needs_a_supply_set() {
    let m = fails(
        "create_power_switch s -output_supply_port {o VDDG} -input_supply_port {i VDD} -control_port {c en} -ack_port {ack ack_net {c}}\n",
        "UPF0150",
    );
    assert!(m.contains("`/s`") && m.contains("-supply_set"), "{m}");
    // With a supply set the same command is read.
    read(
        "create_power_switch s -output_supply_port {o VDDG} -input_supply_port {i VDD} -control_port {c en} -ack_port {ack ack_net {c}} -supply_set SS\n",
    );
}

#[test]
fn a_name_in_a_switch_expression_is_a_control_port() {
    for (opt, text) in [
        ("-off_state", "{off {nosuch}}"),
        ("-on_state", "{on i {en}}"),
        ("-error_state", "{err {c && other}}"),
    ] {
        let m = fails(
            &format!(
                "create_power_switch s -output_supply_port {{o VDDG}} -input_supply_port {{i VDD}} -control_port {{c en}} {opt} {text}\n"
            ),
            "UPF0151",
        );
        assert!(m.contains("no control port of the switch `/s`"), "{m}");
    }
    let m = fails(
        "create_power_switch s -output_supply_port {o VDDG} -input_supply_port {i VDD} -control_port {c en} -supply_set SS -ack_port {ack ack_net {zz}}\n",
        "UPF0151",
    );
    assert!(m.contains("`/s/zz`") && m.contains("-ack_port"), "{m}");
}

#[test]
fn an_empty_instance_entry_is_an_instance_that_was_optimised_away() {
    let run = read(
        "create_power_switch s -switch_type fine_grain -instances {sw_a {} sw_b {}}\ncreate_power_switch s -update -instances {{}}\n",
    );
    let s = switches(&run);
    assert_eq!(s[0].instances, [p("sw_a"), p("sw_b")]);
    assert_eq!(s[0].removed_instances, 2);
    assert_eq!(s[1].removed_instances, 1);
}
