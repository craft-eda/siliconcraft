//! Why this file is Rust: the runner behaviour of the netlist subject that text cannot say, the
//! rollback of the database after a failed pass (epoch and content), and the self-check knobs.

#![allow(clippy::unwrap_used, reason = "tests")]

use sc_api::knob::{KnobValue, Knobs as _};
use sc_kernel::Env;
use sc_libbuild::netlist_text::NetlistText;
use sc_pass::run_pass;
use sc_synth::{InsertTies, NetlistRefinement, NetlistSubject, TieFault, TieKnobs};

const CASE: &str = "sc.netlist 1
liberty libs/ties.lib
tech_lef libs/ties.tlef
cell_lef libs/buf_1.lef
cell_lef libs/conb_1.lef
cell_lef libs/inv_1.lef
module top (y, z);
  output y, z;
  sky130_fd_sc_hd__buf_1 g0 (.A(1'b1), .X(y));
  sky130_fd_sc_hd__inv_1 g1 (.A(1'b0), .Y(z));
endmodule
";

fn env(self_check: bool) -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs()
        .into_iter()
        .chain(TieKnobs::defs())
    {
        env.knobs.insert(d.name, d.default);
    }
    env.knobs
        .insert("run.self_check".into(), KnobValue::Bool(self_check));
    env.step = "t".into();
    env
}

fn subject() -> NetlistSubject {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let text = NetlistText::read(CASE, "case", &base).unwrap();
    NetlistSubject::new(text.into_db())
}

fn codes(env: &mut Env) -> Vec<String> {
    env.events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect()
}

#[test]
fn a_fault_that_moves_a_load_to_the_wrong_constant_is_sync1603_and_taken_back() {
    let mut s = subject();
    let before = s.design();
    let epoch = s.db().snapshot().epoch;
    let mut pass = InsertTies {
        fault: Some(TieFault::WrongValue),
        ..InsertTies::default()
    };
    let e = run_pass(&mut env(true), &mut pass, &mut s, &NetlistRefinement).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1603", "{e:?}");
    assert!(e.message.contains("pin A of instance g0"), "{}", e.message);
    // The commit is gone: the design is the one before, as content.
    assert!(before.content_eq(&s.design()));
    assert!(s.db().snapshot().epoch >= epoch);
}

#[test]
fn a_kept_pass_commits_once_and_a_second_run_commits_nothing() {
    let mut s = subject();
    let mut env = env(true);
    run_pass(
        &mut env,
        &mut InsertTies::default(),
        &mut s,
        &NetlistRefinement,
    )
    .unwrap();
    let epoch = s.db().snapshot().epoch;
    assert_eq!(s.db().history().len(), 2, "the load and the tie commit");
    let r = run_pass(
        &mut env,
        &mut InsertTies::default(),
        &mut s,
        &NetlistRefinement,
    )
    .unwrap();
    assert_eq!(r.touched, Some(0));
    assert_eq!(s.db().snapshot().epoch, epoch);
}

#[test]
fn with_the_self_check_off_the_result_is_not_compared_and_a_note_says_so() {
    let mut s = subject();
    let mut env = env(false);
    let r = run_pass(
        &mut env,
        &mut InsertTies::default(),
        &mut s,
        &NetlistRefinement,
    )
    .unwrap();
    assert_eq!(r.patterns, 0);
    assert!(codes(&mut env).contains(&"SYN1604".to_owned()));
}

#[test]
fn the_self_check_needs_its_two_knobs() {
    let mut s = subject();
    let mut env = env(true);
    env.knobs
        .insert("synth.self_check_patterns".into(), KnobValue::Bool(true));
    let e = run_pass(
        &mut env,
        &mut InsertTies::default(),
        &mut s,
        &NetlistRefinement,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "API0003");
}
