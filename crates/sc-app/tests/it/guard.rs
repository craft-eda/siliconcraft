//! The guard of the power intent record: a mutation that changes cells or nets refuses when it
//! cannot keep the record valid (needs `SC_SKY130_HD`, like `upf.rs`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;

use sc_api::command::CommandKind;
use sc_api::event::StepStatus;
use sc_app::Registry;
use sc_app::session::{Session, guard_command};
use sc_cmd_base::BuildId;
use sc_db::Design;

use crate::upf::{diagnostics, netlist, run, step, upf_file};

const ONE_DOMAIN: &str = "
upf_version 3.1
create_power_domain PD_TOP -elements {.}
create_supply_port VDD -domain PD_TOP -direction in
create_supply_port VSS -domain PD_TOP -direction in
create_supply_net VDD
create_supply_net VSS
connect_supply_net VDD -ports VDD
connect_supply_net VSS -ports VSS
create_supply_set SS -function {power VDD} -function {ground VSS}
associate_supply_set SS -handle PD_TOP.primary
add_power_state -supply PD_TOP.primary \
  -state {ON -supply_expr {power == {FULL_ON 1.8} && ground == {FULL_ON 0.0}}}
";

const RETENTION: &str = "
set_retention ret -domain PD_TOP -elements {u_sw/u_ff0} -retention_condition {save}
";

fn registry() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn read_upf(dir: &Path, name: &str, text: &str) -> String {
    let f = dir.join(name);
    std::fs::write(&f, text).unwrap();
    step("upf", "io.read_upf", &serde_json::json!({"files": [f]}))
}

/// The design after the netlist and the UPF text of the file `upf`.
fn world(upf: Option<&str>) -> (Session, bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut text = netlist(dir.path());
    match upf {
        Some("two") => text.push_str(&step(
            "upf",
            "io.read_upf",
            &serde_json::json!({"files": [upf_file(dir.path())]}),
        )),
        Some(t) => text.push_str(&read_upf(dir.path(), "one.upf", t)),
        None => {}
    }
    let (s, r, sink) = run(&text);
    if !r.ok {
        eprintln!("{:?}", diagnostics(&sink));
    }
    (s, r.ok)
}

fn design(s: &Session) -> Design {
    s.db().snapshot().design
}

fn refusal(reg: &Registry, d: &Design, id: &str) -> Result<(), sc_api::diag::Diagnostic> {
    guard_command(&reg.command(id).unwrap().meta(), d)
}

#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one fixture")]
fn every_mutation_without_the_flag_refuses() {
    let (s, ok) = world(Some("two"));
    assert!(ok);
    let d = design(&s);
    let reg = registry();
    let mut refused = 0;
    let mut kept = Vec::new();
    for c in reg.commands() {
        let m = c.meta();
        let r = guard_command(&m, &d);
        if m.kind == CommandKind::Mutation && !m.keeps_power_intent {
            let e = r.expect_err(m.id);
            assert_eq!(e.code().as_str(), "PWI0014", "{}", m.id);
            assert!(e.message.contains(m.id), "{}", e.message);
            assert!(e.message.contains("PD_SW, PD_TOP"), "{}", e.message);
            refused += 1;
        } else {
            r.expect(m.id);
            if m.kind == CommandKind::Mutation {
                kept.push(m.id);
            }
        }
    }
    // The stages of `synthesize` are no commands any more, so the count is lower than it was.
    assert!(refused >= 39, "{refused}");
    for id in ["io.read_upf", "design.flatten", "floorplan.pdn"] {
        assert!(kept.contains(&id), "{id}");
    }
    for id in [
        "place.global",
        "opt.repair_design",
        "synthesize",
        "cts.build",
    ] {
        assert!(!kept.contains(&id), "{id}");
    }
}

#[test]
fn queries_never_refuse() {
    let (s, ok) = world(Some("two"));
    assert!(ok);
    let d = design(&s);
    let reg = registry();
    let mut n = 0;
    for c in reg.commands() {
        let m = c.meta();
        if m.kind == CommandKind::Query {
            guard_command(&m, &d).expect(m.id);
            n += 1;
        }
    }
    assert!(n > 10, "{n}");
}

#[test]
fn a_single_domain_record_naming_only_top_ports_passes() {
    let (s, ok) = world(Some(ONE_DOMAIN));
    assert!(ok);
    let d = design(&s);
    let reg = registry();
    for id in [
        "place.global",
        "opt.repair_design",
        "synthesize",
        "io.read_verilog",
    ] {
        refusal(&reg, &d, id).expect(id);
    }
}

#[test]
fn a_single_domain_record_naming_a_register_refuses() {
    let text = format!("{ONE_DOMAIN}{RETENTION}");
    let (s, ok) = world(Some(&text));
    assert!(ok);
    let d = design(&s);
    let reg = registry();
    let e = refusal(&reg, &d, "place.global").unwrap_err();
    assert_eq!(e.code().as_str(), "PWI0014");
    assert!(e.message.contains("`place.global`"), "{}", e.message);
    assert!(e.message.contains("PD_TOP"), "{}", e.message);
    assert!(e.message.contains("`u_sw.u_ff0`"), "{}", e.message);
    // A command that keeps the record valid still passes.
    refusal(&reg, &d, "design.flatten").unwrap();
}

#[test]
fn a_refused_command_does_not_run_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let base = [
        netlist(dir.path()),
        step(
            "upf",
            "io.read_upf",
            &serde_json::json!({"files": [upf_file(dir.path())]}),
        ),
    ]
    .concat();
    let (s0, r0, _) = run(&base);
    assert!(r0.ok);
    // The same flow with a second netlist read, which adds cells and is refused.
    let v = dir.path().join("top.v");
    let more = format!(
        "{base}{}",
        step(
            "again",
            "io.read_verilog",
            &serde_json::json!({"files": [v]})
        )
    );
    let (s1, r1, sink) = run(&more);
    assert!(!r1.ok);
    assert_eq!(
        r1.steps.last().unwrap(),
        &("again".to_owned(), StepStatus::Failed)
    );
    let d = diagnostics(&sink);
    let (code, msg) = d.iter().find(|(c, _)| c == "PWI0014").expect("PWI0014");
    assert_eq!(code, "PWI0014");
    assert!(msg.contains("`io.read_verilog`"), "{msg}");
    assert!(design(&s0).content_eq(&design(&s1)));
}

#[test]
fn without_a_record_nothing_changes() {
    let dir = tempfile::tempdir().unwrap();
    let base = netlist(dir.path());
    let (s0, r0, _) = run(&base);
    assert!(r0.ok);
    // A mutation with no flag runs and gives the same design as before.
    let with = format!(
        "{base}{}",
        step("rm", "place.split_ties", &serde_json::json!({}))
    );
    let (s1, r1, sink) = run(&with);
    assert!(r1.ok, "{:?}", diagnostics(&sink));
    assert!(design(&s0).content_eq(&design(&s1)));
    // The guard itself passes every command on a design with no record.
    let d = design(&s0);
    let reg = registry();
    for c in reg.commands() {
        guard_command(&c.meta(), &d).unwrap_or_else(|_| panic!("{}", c.meta().id));
    }
}

#[test]
fn two_domains_naming_nothing_below_the_top_refuse() {
    let text = format!("{ONE_DOMAIN}create_power_domain PD_B -elements {{.}} -atomic\n");
    let (s, ok) = world(Some(&text));
    assert!(ok);
    let d = design(&s);
    let e = refusal(&registry(), &d, "place.global").unwrap_err();
    assert_eq!(e.code().as_str(), "PWI0014");
    assert!(e.message.contains("2 power domains"), "{}", e.message);
    assert!(e.message.contains("PD_B, PD_TOP"), "{}", e.message);
}

#[test]
fn a_single_domain_record_naming_anything_else_below_the_top_refuses() {
    let cases = [
        (
            "connect_supply_net VDD -pg_type power -elements {u_sw}\n",
            "u_sw",
        ),
        (
            "add_power_state -domain PD_TOP -state {RUN -logic_expr {u_sw/x == 1'b1}}\n",
            "PD_TOP",
        ),
    ];
    let reg = registry();
    for (extra, name) in cases {
        let text = format!("{ONE_DOMAIN}{extra}");
        let (s, ok) = world(Some(&text));
        assert!(ok, "{extra}");
        let e = refusal(&reg, &design(&s), "place.global").expect_err(extra);
        assert_eq!(e.code().as_str(), "PWI0014", "{extra}");
        assert!(e.message.contains(name), "{extra}: {}", e.message);
    }
}

#[test]
fn a_window_of_synthesize_keeps_the_power_intent_when_every_stage_of_it_does() {
    let text = format!("{ONE_DOMAIN}{RETENTION}");
    let (s, ok) = world(Some(&text));
    assert!(ok);
    let d = design(&s);
    let window = |from: &str, to: &str| {
        let meta = sc_cmd_synth::window_meta(&serde_json::json!({"from": from, "to": to}))
            .expect("a window");
        sc_app::session::guard_command(&meta, &d)
    };
    // A window of `uniquify` alone keeps it; `map` and the whole pipeline do not.
    window("uniquify", "uniquify").unwrap();
    assert_eq!(window("map", "map").unwrap_err().code().as_str(), "PWI0014");
    let whole = sc_cmd_synth::window_meta(&serde_json::json!({})).expect("the pipeline");
    let e = sc_app::session::guard_command(&whole, &d).unwrap_err();
    assert_eq!(e.code().as_str(), "PWI0014");
    // A window with a bad name has no meta of its own: the runner takes the whole command's.
    assert!(sc_cmd_synth::window_meta(&serde_json::json!({"from": "nope"})).is_none());
}
