//! The queries of 11.1 and the commands of the simulation and checker classes (Task 6b).
//! A check is a Tcl `if` that raises an error when the answer differs, so a read that
//! succeeds has the answers; the failing cases name the error.

use craft_api::diag::Severity;
use sc_upf::CommandKind;
use sc_upf::model::Direction;

use crate::{View, codes, run_in};

fn design() -> View {
    View::new(
        "top",
        &[("u1", "mod_a"), ("u2", "mod_a")],
        &[("u1", "iso_cell")],
    )
    .port("u1", "d", Some(Direction::In))
    .net("", "n1")
}

const PRE: &str = "create_supply_net vdd; create_supply_net vss; create_supply_set SS -function {power vdd} -function {ground vss};\ncreate_power_domain PD -elements {u1} -supply {ssh}\nset_isolation iso -domain PD -elements {u1/d} -isolation_supply SS -instance {{u1/iso_cell u1/d}}\n";

fn read(text: &str) -> crate::Run {
    run_in(&format!("{PRE}{text}"), &[], design())
}

/// A check that raises an error `bad: <what>` if `expr` is not `want`.
fn eq(expr: &str, want: &str) -> String {
    format!("if {{[{expr}] ne {{{want}}}}} {{ error {{bad: {expr}}} }}\n")
}

fn fails(text: &str, code: &str) -> String {
    let run = read(text);
    let d = run.errs();
    let first = d.iter().find(|d| d.severity() == Severity::Error).unwrap();
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

#[test]
fn queries_read_the_model_built_so_far() {
    // An object made later is not there yet, and is there after its command.
    let m = fails(
        "upf_query_object_type /top/PD2\ncreate_power_domain PD2 -elements {u2}\n",
        "UPF0141",
    );
    assert!(
        m.contains("`/top/PD2`") && m.contains("model built so far"),
        "{m}"
    );
    // The class of each kind of object.
    let mut t = String::new();
    for (h, c) in [
        ("/top/PD", "upfPowerDomainT"),
        ("/top/PD.primary", "upfSupplySetT"),
        ("/top/PD.ssh", "upfSupplySetT"),
        ("/top/PD.iso", "upfIsolationStrategyT"),
        ("/top/vdd", "upfSupplyNetT"),
        ("/top/SS", "upfSupplySetT"),
        ("/top/SS.power", "upfNamedRefT"),
        ("/top/u1", "upfHdlScopeT"),
        ("/top/u1/iso_cell", "upfHdlScopeT"),
        ("/top", "upfHdlScopeT"),
    ] {
        t += &eq(&format!("upf_query_object_type {h}"), c);
    }
    let run = read(&t);
    run.ok();
    // Properties of the domain: name, parent, file, line, handles, strategies.
    let line = PRE.lines().count();
    let mut t = String::new();
    t += &eq(
        "upf_query_object_properties /top/PD -property upf_name",
        "PD",
    );
    t += &eq(
        "upf_query_object_properties /top/PD -property upf_parent",
        "/top",
    );
    t += &eq(
        "upf_query_object_properties /top/PD -property upf_file",
        "/upf/main.upf",
    );
    t += &eq(
        "upf_query_object_properties /top/PD -property upf_line",
        "2",
    );
    t += &eq(
        "upf_query_object_properties /top/PD -property upf_supply_set_handles",
        "/top/PD.primary /top/PD.ssh",
    );
    t += &eq(
        "upf_query_object_properties /top/PD -property upf_isolation_strategies",
        "/top/PD.iso",
    );
    t += &eq(
        "upf_query_object_properties /top/PD -property upf_retention_strategies",
        "",
    );
    t += &eq(
        "upf_query_object_properties /top/PD.iso -property upf_parent",
        "/top/PD",
    );
    t += &eq(
        "upf_query_object_properties /top/PD.iso -property upf_name",
        "iso",
    );
    t += &eq(
        "lindex [lindex [upf_query_object_properties /top/PD] 0] 0",
        "upf_name",
    );
    t += &eq(
        "upf_query_object_properties /top/u1 -property upf_parent",
        "/top",
    );
    let _ = line;
    read(&t).ok();
}

#[test]
fn the_queries_check_their_arguments() {
    let m = fails(
        "upf_query_object_properties /top/PD -property upf_nosuch\n",
        "UPF0142",
    );
    assert!(
        m.contains("`upf_nosuch`") && m.contains("upf_supply_set_handles"),
        "{m}"
    );
    let m = fails("upf_object_in_class /top/PD -class upfNoSuchT\n", "UPF0143");
    assert!(m.contains("`upfNoSuchT`"), "{m}");
    let m = fails("upf_query_object_type top/PD\n", "UPF0141");
    assert!(m.contains("does not start with `/`"), "{m}");
    let m = fails("upf_query_object_type /top/PD@upfSupplyNetT\n", "UPF0141");
    assert!(m.contains("names no object of that class"), "{m}");
    read(&eq(
        "upf_query_object_type /top/PD@upfPowerDomainT",
        "upfPowerDomainT",
    ))
    .ok();
    let mut t = String::new();
    t += &eq("upf_object_in_class /top/PD -class upfExtentClassT", "1");
    t += &eq("upf_object_in_class /top/PD -class upfStrategyT", "0");
    t += &eq("upf_object_in_class /top/PD.iso -class upfStrategyT", "1");
    t += &eq(
        "upf_object_in_class /top/PD.iso -class upfBoundaryStrategyT",
        "1",
    );
    t += &eq("upf_object_in_class /top/vdd -class upfNetworkClassT", "1");
    read(&t).ok();
    let mut t = String::new();
    t += &eq("upf_query_object_pathname /top/PD.iso", "/top/PD.iso");
    t += &eq(
        "upf_query_object_pathname /top/PD.iso -relative_to /top",
        "PD.iso",
    );
    t += &eq(
        "upf_query_object_pathname /top/PD.iso -relative_to /top/PD",
        "iso",
    );
    t += &eq(
        "upf_query_object_pathname /top/PD.iso -relative_to /top/u1",
        "",
    );
    t += &eq(
        "upf_query_object_pathname /top/u1/iso_cell -relative_to /top/u1",
        "iso_cell",
    );
    read(&t).ok();
}

#[test]
fn a_command_after_a_query_is_an_error() {
    let m = fails(
        "upf_query_object_type /top/PD\ncreate_logic_net x\n",
        "UPF0144",
    );
    assert!(
        m.contains("`create_logic_net`") && m.contains("phase 5"),
        "{m}"
    );
    // The commands of 11.1.1 still run.
    let run = read(&format!(
        "{}set_scope u1\nfind_objects . -pattern *\nset_scope /\nupf_query_object_type /top/PD\n",
        eq("upf_query_object_type /top/PD", "upfPowerDomainT")
    ));
    run.ok();
    // Before the first query nothing is restricted.
    read("create_logic_net x\nupf_query_object_type /top/PD\n").ok();
}

#[test]
fn query_upf_searches_a_scope_a_domain_and_the_objects_of_the_file() {
    let mut t = String::new();
    t += &eq("query_upf . -pattern u* -object_type inst", "u1 u2");
    t += &eq("query_upf . -pattern v* -object_type supply_net", "vdd vss");
    t += &eq("query_upf . -pattern S* -object_type supply_set", "SS");
    t += &eq("query_upf . -pattern n* -object_type net", "n1");
    t += &eq("query_upf u1 -pattern * -object_type inst", "u1/iso_cell");
    // A domain: the instances in its extent, named from the design top instance.
    t += &eq(
        "query_upf PD -pattern * -object_type inst -transitive TRUE",
        "/u1/iso_cell",
    );
    t += &eq(
        "query_upf PD -pattern *cell -object_type inst -transitive -leaf_only",
        "/u1/iso_cell",
    );
    // The instances an isolation strategy names.
    t += &eq(
        "query_upf . -pattern * -object_type inst -transitive TRUE -inst_type isolation_cell",
        "u1/iso_cell",
    );
    t += &eq(
        "query_upf . -pattern * -object_type inst -transitive TRUE -inst_type retention_cell",
        "",
    );
    read(&t).ok();
    let m = fails("query_upf . -object_type inst\n", "UPF0035");
    assert!(m.contains("-pattern"), "{m}");
    let m = fails("query_upf . -pattern * -regexp -exact\n", "UPF0034");
    assert!(m.contains("exclude each other"), "{m}");
    let m = fails("query_upf . -pattern * -object_type model\n", "UPF0033");
    assert!(m.contains("`model`"), "{m}");
    let m = fails("query_upf u9 -pattern *\n", "UPF0018");
    assert!(m.contains("/u9"), "{m}");
}

#[test]
fn simulation_commands_are_noted() {
    let text = "bind_checker -module m\ncreate_hdl2upf_vct t -table {{0 1}} -hdl_type bit\ncreate_upf2hdl_vct t -table {{0 1}}\nload_simstate_behavior f -file x\nset_simstate_behavior ENABLE -lib l\nsim_assertion_control -elements {u1}\nsim_corruption_control -type x\nsim_replay_control -domain PD\nsave_upf out.upf -scope u1\ncreate_logic_net after\n";
    let run = read(text);
    let (m, notes) = run.ok();
    // One note per command, each naming the command; the command after them ran.
    assert_eq!(
        codes(notes),
        [
            "UPF0139", "UPF0139", "UPF0139", "UPF0139", "UPF0139", "UPF0139", "UPF0139", "UPF0139",
            "UPF0140"
        ]
    );
    for (n, name) in notes.iter().zip([
        "bind_checker",
        "create_hdl2upf_vct",
        "create_upf2hdl_vct",
        "load_simstate_behavior",
        "set_simstate_behavior",
        "sim_assertion_control",
        "sim_corruption_control",
        "sim_replay_control",
        "save_upf",
    ]) {
        assert!(n.message.contains(&format!("`{name}`")), "{}", n.message);
    }
    assert!(
        notes[8].message.contains("writes no files"),
        "{}",
        notes[8].message
    );
    assert!(
        notes[0].message.contains("Clause 9"),
        "{}",
        notes[0].message
    );
    // Ignored commands make no record.
    assert!(matches!(
        m.commands.last().unwrap().kind,
        CommandKind::CreateLogicNet { .. }
    ));
}

#[test]
fn an_ignored_command_after_a_query_is_an_error() {
    let m = fails("upf_query_object_type /top/PD\nsave_upf x.upf\n", "UPF0144");
    assert!(m.contains("`save_upf`"), "{m}");
    let m = fails(
        "upf_query_object_type /top/PD\nsim_replay_control\n",
        "UPF0144",
    );
    assert!(m.contains("`sim_replay_control`"), "{m}");
    read("upf_query_object_type /top/PD\nbind_checker\n").ok();
}
