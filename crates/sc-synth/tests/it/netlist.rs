//! Why this file is Rust: the runner behaviour of the netlist subject that text cannot say (the
//! rollback of the database through the journal, the epoch, the self-check knobs, a panic), the
//! text reader (line ends, notes, codes) and the one-driver round trip of the writer.

#![allow(clippy::unwrap_used, reason = "tests")]

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, Knobs as _};
use craft_core::id::InstId;
use craft_db::MasterRef;
use craft_kernel::Env;
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta, run_pass};
use sc_libbuild::netlist_text::NetlistText;
use sc_synth::{InsertTies, NetlistRefinement, NetlistSubject, TieFault, TieKnobs, with_subject};

const CASE: &str = "sc.netlist 1
liberty libs/ties_swap.lib
tech_lef libs/ties.tlef
cell_lef libs/buf_1.lef
cell_lef libs/conb_1.lef
cell_lef libs/inv_1.lef
cell_lef libs/buf_2.lef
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

fn base() -> std::path::PathBuf {
    std::path::Path::new(crate::manifest_dir()).join("tests")
}

fn subject() -> NetlistSubject {
    let text = NetlistText::read(CASE, "case", &base()).unwrap();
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
fn a_fault_that_puts_both_values_on_one_pin_is_caught_and_taken_back() {
    let mut s = subject();
    let before = s.design();
    let (id, source) = (s.db().id(), s.db().source_identity());
    let groups = s.db().history().len();
    let mut pass = InsertTies {
        fault: Some(TieFault::WrongValue),
        ..InsertTies::default()
    };
    let e = run_pass(&mut env(true), &mut pass, &mut s, &NetlistRefinement).unwrap_err();
    // The fault ties both values to the pin LO of one cell: two drivers of one name.
    assert_eq!(e.code().as_str(), "SYN1606", "{e:?}");
    assert!(e.message.contains("two drivers"), "{}", e.message);
    // The commit is taken back through the journal (`back_to`), not by putting a copy in place:
    // the same database, and its journal as before the pass.
    assert_eq!(s.db().id(), id);
    assert!(s.db().source_identity().same_db(&source));
    assert_eq!(s.db().history().len(), groups);
    assert!(before.content_eq(&s.design()));
}

#[test]
fn a_kept_pass_commits_once_and_a_second_run_commits_nothing() {
    let mut s = subject();
    let mut env = env(true);
    let groups = s.db().history().len();
    run_pass(
        &mut env,
        &mut InsertTies::default(),
        &mut s,
        &NetlistRefinement,
    )
    .unwrap();
    let epoch = s.db().snapshot().epoch;
    assert_eq!(s.db().history().len(), groups + 1, "one group for the pass");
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

#[test]
fn a_panic_in_a_pass_leaves_the_database_in_place() {
    let mut db = NetlistText::read(CASE, "case", &base()).unwrap().into_db();
    let before = db.snapshot().design;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_subject(&mut db, |_| panic!("the pass panics"));
    }));
    assert!(r.is_err());
    assert!(
        before.content_eq(&db.snapshot().design),
        "the database is back"
    );
}

// ---- a toy pass on the subject -----------------------------------------------------------------

/// What the toy pass does to the netlist of `CASE`.
#[derive(Clone, Copy)]
enum Edit {
    /// `g0` becomes a `buf_2`, which has the same pins.
    SwapMaster,
    /// A second instance named `g0` with a driven output.
    SecondG0,
    /// The journal marks are ended inside the pass, which then succeeds.
    EndMarks,
    /// The journal marks are ended inside the pass, which then fails with its own error.
    EndMarksAndFail,
}

struct Toy(Edit);

impl Pass<NetlistSubject> for Toy {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("toy", "a toy pass", IrKind::Netlist).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }

    fn run(&mut self, s: &mut NetlistSubject, _: &mut Env) -> Result<(), Diagnostic> {
        let d = s.design();
        let inst = |name: &str| {
            (0..d.insts.len())
                .find(|&i| d.inst_name(i) == name)
                .map(InstId::new)
                .unwrap()
        };
        let module = *d.insts.parent.get(inst("g0").raw());
        match self.0 {
            Edit::SwapMaster => {
                let cell = d
                    .libs
                    .as_deref()
                    .unwrap()
                    .cell("sky130_fd_sc_hd__buf_2")
                    .unwrap();
                let mut t = s.db_mut().begin();
                t.set_master(inst("g0"), MasterRef::LibCell(cell)).unwrap();
                let _ = t.commit("toy");
            }
            Edit::SecondG0 => {
                let cell = d
                    .libs
                    .as_deref()
                    .unwrap()
                    .cell("sky130_fd_sc_hd__buf_1")
                    .unwrap();
                let mut t = s.db_mut().begin();
                let i = t
                    .add_inst(craft_db::ROOT_SCOPE, "g0", module, MasterRef::LibCell(cell))
                    .unwrap();
                let pin = t.add_pin(i, "X").unwrap();
                let net = t.add_net(craft_db::ROOT_SCOPE, "dup_net", module).unwrap();
                t.connect(pin, Some(net)).unwrap();
                let _ = t.commit("toy");
            }
            Edit::EndMarks | Edit::EndMarksAndFail => {
                // A step boundary ends every mark of the journal.
                s.db_mut().start_step();
                if matches!(self.0, Edit::EndMarksAndFail) {
                    return Err(Diagnostic::new(craft_api::diag::API0004, "the pass fails"));
                }
            }
        }
        Ok(())
    }
}

#[test]
fn a_master_swapped_for_another_with_the_same_pins_is_syn1603() {
    // The driver of the port `y` is another source once its master is another cell.
    let mut s = subject();
    let e = run_pass(
        &mut env(true),
        &mut Toy(Edit::SwapMaster),
        &mut s,
        &NetlistRefinement,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1603", "{e:?}");
    assert!(e.message.contains("port y"), "{}", e.message);
}

#[test]
fn two_instances_with_one_name_are_syn1606() {
    let mut s = subject();
    let e = run_pass(
        &mut env(true),
        &mut Toy(Edit::SecondG0),
        &mut s,
        &NetlistRefinement,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1606", "{e:?}");
    assert!(e.message.contains("two drivers"), "{}", e.message);
}

#[test]
fn a_rollback_that_fails_is_syn1607_in_the_events_and_in_the_message() {
    let mut s = subject();
    let mut env = env(true);
    let e = run_pass(
        &mut env,
        &mut Toy(Edit::EndMarksAndFail),
        &mut s,
        &NetlistRefinement,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "API0004", "{e:?}");
    assert!(e.message.contains("could not be put back"), "{}", e.message);
    assert!(codes(&mut env).contains(&"SYN1607".to_owned()));
}

#[test]
fn a_mark_that_cannot_be_released_after_a_good_pass_is_syn1607() {
    let mut s = subject();
    let e = run_pass(
        &mut env(true),
        &mut Toy(Edit::EndMarks),
        &mut s,
        &NetlistRefinement,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1607", "{e:?}");
    assert!(e.message.contains("could not be released"), "{}", e.message);
}

// ---- the sc.netlist text -----------------------------------------------------------------------

fn code_of(text: &str) -> String {
    NetlistText::read(text, "t", &base())
        .err()
        .and_then(|d| d.into_iter().next())
        .map(|d| d.code().as_str().to_owned())
        .unwrap_or_default()
}

#[test]
fn a_text_with_crlf_line_ends_reads_as_the_same_netlist() {
    let lf = NetlistText::read(CASE, "t", &base()).unwrap();
    let crlf = NetlistText::read(&CASE.replace('\n', "\r\n"), "t", &base()).unwrap();
    assert!(
        lf.db()
            .snapshot()
            .design
            .content_eq(&crlf.db().snapshot().design)
    );
    assert_eq!(lf.print().unwrap(), crlf.print().unwrap());
}

#[test]
fn the_notes_of_the_library_and_the_reader_come_back_with_the_text() {
    let t = NetlistText::read(CASE, "t", &base()).unwrap();
    assert!(
        t.notes()
            .iter()
            .any(|n| n.code().as_str().starts_with("LB")),
        "the Liberty read gives its default notes: {:?}",
        t.notes()
            .iter()
            .map(|n| n.code().as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_bad_header_or_library_line_has_its_own_code_and_names_the_line() {
    assert_eq!(code_of(""), "LB0148");
    assert_eq!(code_of("sc.netlist 2\n"), "LB0148");
    // A second liberty line, a missing tech_lef, a file that is not there, a library that
    // does not load.
    let twice = CASE.replace("tech_lef", "liberty libs/ties_swap.lib\ntech_lef");
    assert_eq!(code_of(&twice), "LB0148");
    let e = NetlistText::read(&twice, "t", &base()).err().unwrap();
    assert!(e[0].message.contains("line 3"), "{}", e[0].message);
    assert_eq!(
        code_of(&CASE.replace("tech_lef libs/ties.tlef\n", "")),
        "LB0148"
    );
    let e = NetlistText::read(&CASE.replace("buf_1.lef", "nothing.lef"), "t", &base())
        .err()
        .unwrap();
    assert_eq!(e[0].code().as_str(), "LB0149");
    assert!(e[0].message.contains("line 4"), "{}", e[0].message);
}

// ---- one driver per port -----------------------------------------------------------------------

#[test]
fn an_output_port_on_a_constant_reads_back_with_one_driver() {
    let text = CASE.replace(
        "  sky130_fd_sc_hd__buf_1 g0 (.A(1'b1), .X(y));",
        "  assign y = 1'b1;",
    );
    let mut t = NetlistText::read(&text, "t", &base()).unwrap();
    sc_synth::host::run_netlist(t.db_mut(), "netlist(insert_ties)", None).unwrap();
    let printed = t.print().unwrap();
    assert_eq!(
        printed.matches("assign y").count(),
        1,
        "the port has one driver:\n{printed}"
    );
    assert!(!printed.contains("assign y = 1'b1"), "{printed}");
    // It reads back, and a second run has nothing to do.
    let mut again = NetlistText::read(&printed, "t", &base()).unwrap();
    let epoch = again.db().snapshot().epoch;
    sc_synth::host::run_netlist(again.db_mut(), "netlist(insert_ties)", None).unwrap();
    assert_eq!(again.db().snapshot().epoch, epoch);
}
