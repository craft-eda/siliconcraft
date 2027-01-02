//! The check end to end: recorded gold, hand-written Sky130 netlists (needs
//! `SC_SKY130_HD`) and Word IR, seeded errors, and the reports of an x.
//!
//! Random modules against the exact answer are in `cones_random.rs`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use crate::common::{self, checker, cones_run, netlist_job, no_runner};
use crate::cones_random::{B, MUX, model};

use fc_equiv::cert::checker::cones::Refusal;
use fc_equiv::cert::checker::cones::file::Rule;
use fc_equiv::cones::Fault;
use fc_equiv::cones::testing::{Found, check_models, check_with};
use fc_equiv::model::facts::{Fact, FactKind, Facts, RegLit};
use fc_equiv::model::ir::{
    Bit4, Bits4, Conn, DeclName, Dir, Edge, Inst, InstTarget, Level, Model, ModuleId, Op, SigId,
    net_inst_name,
};
use fc_equiv::model::miter::MiterSpec;
use fc_equiv::model::rules::{Mutation, Rules};
use fc_equiv::model::seq::ClockSpec;
use fc_equiv::run::{NetlistJob, Report, run_frontend, run_netlist, run_netlist_with_faults};
use fc_equiv::testing::{FakeMeter, FakeRunner};
use fc_equiv::verdict::{BitStatus, CoverStatus, RunStatus};

fn meter() -> FakeMeter {
    FakeMeter::open()
}

/// The job of the clocked gold `gold` in the folder `d`, with one reset step.
fn job(d: &tempfile::TempDir, gold: &str, text: &str) -> NetlistJob {
    let mut j = netlist_job(d.path(), gold, text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j
}

fn run(j: &NetlistJob, faults: &[Fault]) -> Report {
    run_netlist_with_faults(j, &checker(), &meter(), &Rules::exact(), faults)
}

fn message(r: &Report, code: &str) -> String {
    let d = r.diagnostics.iter().find(|d| d.code().as_str() == code);
    d.unwrap_or_else(|| panic!("no {code}: {:?}", r.diagnostics))
        .message
        .clone()
}

fn count(r: &Report, name: &str) -> u64 {
    let c = r.stats.counts.iter().find(|c| c.0 == name);
    c.unwrap_or_else(|| panic!("no count `{name}`")).1
}

/// The status of each output bit by port.
fn status(r: &Report) -> Vec<(&str, BitStatus)> {
    let bits = r.verdict.bits().iter();
    bits.map(|b| (b.port.as_str(), b.status)).collect()
}

/// The netlist of `net_map`. `c_q` is gone: it is the constant 0, so `u_q` loads `e_i`.
const MAP: &str = "module net_map (clk_i, rst_ni, d_i, e_i, i_i, v_i, a_o, b_o, u_o, s_o);
  input clk_i, rst_ni, d_i, e_i;
  input [1:0] i_i;
  input [2:0] v_i;
  output a_o, b_o, u_o, s_o;
  wire lo;
  sky130_fd_sc_hd__dfstp_1 a_q_reg (.CLK(clk_i), .D(d_i), .SET_B(rst_ni), .Q(a_o));
  sky130_fd_sc_hd__dfrtp_1 b_q_reg (.CLK(clk_i), .D(e_i), .RESET_B(rst_ni), .Q(b_o));
  sky130_fd_sc_hd__dfxtp_1 u_q_reg (.CLK(clk_i), .D(e_i), .Q(u_o));
  sky130_fd_sc_hd__conb_1 t0 (.LO(lo));
  sky130_fd_sc_hd__mux4_1 m0 (.A0(v_i[0]), .A1(v_i[1]), .A2(v_i[2]), .A3(lo), .S0(i_i[0]), .S1(i_i[1]), .X(s_o));
endmodule
";

/// Two reset steps: `u_q` has no reset and reads `c_q`, which holds from the second step on.
fn map_job(d: &tempfile::TempDir, text: &str) -> NetlistJob {
    let mut j = job(d, "net_map", text);
    j.reset_steps = 2;
    j
}

/// The run of `net_map` against `text` with `faults`.
fn map_run(text: &str, faults: &[Fault]) -> Report {
    let d = tempfile::tempdir().unwrap();
    let r = run(&map_job(&d, text), faults);
    assert!(d.path().join("equiv/verdict.json").exists());
    r
}

/// A proof counts only with the checker: it writes the three files, and without the tools or with a
/// checker that cannot decide no bit is proved.
#[test]
fn a_proof_needs_an_accepted_certificate() {
    let d = tempfile::tempdir().unwrap();
    let r = run(&map_job(&d, MAP), &[]);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    message(&r, "EQV0001");
    assert!(count(&r, "cert-points") > 0);
    let eq = d.path().join("equiv");
    let read = |f: &str| std::fs::read_to_string(eq.join(f)).unwrap();
    let t = read("points.tsv");
    for row in [
        "register\tgold.a_q\tholds\t\timpl.a_q_reg (name)\t",
        "register\tgold.c_q\tholds\t\t0 (samples)\t",
        "output\ts_o\tholds\t\t\t",
    ] {
        assert!(t.lines().any(|l| l == row), "no `{row}` in\n{t}");
    }
    assert!(read("cert/checker.log").contains("outcome: accepted"));
    for f in ["step.aig", "step.claims", "cones.cert"] {
        assert!(eq.join("cert").join(f).is_file(), "{f}");
    }
    // The run from reset that defines the outputs can be replayed on its model by anyone.
    let model = std::fs::read(eq.join("cover/cover.aig")).unwrap();
    let model = fc_equiv::aig::Model::read(&model).unwrap();
    let hits = model.hits(&read("cover/run0.witness")).unwrap();
    assert_eq!(hits, [(0, true), (1, true), (2, true), (3, true)]);

    // No tools: every claim holds, and nothing is proved.
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&map_job(&d, MAP), &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Undecided);
    assert_eq!(count(&r, "points-open"), 0);
    message(&r, "EQV0008");
    let m = message(&r, "EQV0004");
    assert!(m.contains("no accepted certificate"), "{m}");
    // A certificate that lost its steps: a defect of the run, and nothing is proved.
    let d = tempfile::tempdir().unwrap();
    let r = run(&map_job(&d, MAP), &[Fault::LostSteps]);
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    assert_eq!(r.verdict.counts().proved, 0);
    let m = message(&r, "EQV0006");
    assert!(m.contains("claims are not proved: "), "{m}");
}

/// A checker that is out of time proves nothing, and it is no defect of the run.
#[test]
fn a_stopped_checker_is_undecided_not_an_internal_error() {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&map_job(&d, MAP), &checker().stopping(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Undecided,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().proved, 0);
    assert_eq!(r.verdict.counts().internal_errors, 0);
    message(&r, "EQV0010");
}

/// A cancelled run proves nothing, and it is no defect of the run.
#[test]
fn a_cancelled_run_is_undecided() {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&map_job(&d, MAP), &checker(), &FakeMeter::closed());
    assert_eq!(r.verdict.status(), RunStatus::Undecided);
    assert_eq!(r.verdict.counts().proved, 0);
    assert_eq!(r.verdict.counts().internal_errors, 0);
    assert!(!d.path().join("equiv/cert/checker.log").exists());
}

/// The certificate check on the files of a run that was proved: each way to fail has its code, and the
/// work files are gone.
#[test]
fn each_failure_of_the_certificate_check_has_its_code() {
    let d = tempfile::tempdir().unwrap();
    run(&map_job(&d, MAP), &[]);
    let dir = d.path().join("equiv/cert");
    let [step, claims, cert] = ["step.aig", "step.claims", "cones.cert"].map(|f| dir.join(f));
    let bad = dir.join("bad");
    std::fs::write(&bad, "no graph").unwrap();
    let check = |step: &std::path::Path, log: &str, rn: &FakeRunner, cancel: bool| {
        let r = fc_equiv::cert::check_cones(
            (std::path::Path::new("/nowhere/check"), rn),
            [step, &claims, &cert],
            &dir.join(log),
            std::time::Duration::from_secs(60),
            (1, &cancel.into()),
            &[true; 4],
        );
        let left = std::fs::read_dir(dir.join("checker-tmp"));
        assert!(left.map_or(0, Iterator::count) == 0, "work files are left");
        r.map(|_| ()).map_err(|d| d.code().as_str().to_owned())
    };
    assert_eq!(check(&step, "log", &checker(), false), Ok(()));
    let code = |c: &str| Err(c.to_owned());
    assert_eq!(check(&bad, "log", &checker(), false), code("EQV0019"));
    assert_eq!(check(&step, "bad/log", &checker(), false), code("EQV0013"));
    assert_eq!(check(&step, "log", &checker(), true), code("EQV0015"));
    // The solver is not there.
    let none = FakeRunner::new();
    assert_eq!(check(&step, "log", &none, false), code("EQV0009"));
}

/// An output that differs beside a certificate that the checker refuses: the difference stays and nothing
/// is proved.
#[test]
fn a_refused_certificate_proves_no_other_output() {
    let wrong = MAP
        .replace("dfrtp_1 b_q_reg", "dfxtp_1 b_q_reg")
        .replace(".D(e_i), .RESET_B(rst_ni)", ".D(e_i)");
    assert_eq!(map_run(&wrong, &[]).verdict.counts().proved, 3);
    let r = map_run(&wrong, &[Fault::LostSteps]);
    assert_eq!(r.verdict.counts().proved, 0);
    assert_eq!(r.verdict.counts().internal_errors, 1);
    message(&r, "EQV0006");
}

/// Runs that end in the reset phase define nothing. They count for no output, and the run says that it
/// has a defect.
#[test]
fn a_run_that_does_not_define_its_bits_is_an_internal_error() {
    let d = tempfile::tempdir().unwrap();
    let mut j = map_job(&d, MAP);
    // The bounded search takes the first step only.
    j.bmc_depth = 0;
    let r = run(&j, &[Fault::CutRuns]);
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    let m = message(&r, "EQV0007");
    assert!(m.starts_with("a run from reset was not confirmed: "), "{m}");
    for b in r.verdict.bits() {
        assert_eq!(b.cover, CoverStatus::Open, "{}", b.bit);
    }
    assert_eq!(run(&j, &[]).verdict.status(), RunStatus::Equivalent);
}

/// A gate, a reset value and a loaded value that differ: `different` with a trace, on the output
/// that shows it, and the others stay proved.
#[test]
fn a_wrong_netlist_is_different_on_the_output_that_shows_it() {
    let cases = [
        // The read of the value takes the wrong bit for index 1.
        ("s_o", MAP.replace(".A1(v_i[1])", ".A1(v_i[0])")),
        // `a_q` resets to 0. The base folds this with the constants of the reset.
        (
            "a_o",
            MAP.replace("dfstp_1 a_q_reg", "dfrtp_1 a_q_reg")
                .replace(".D(d_i), .SET_B", ".D(d_i), .RESET_B"),
        ),
        // `b_q` has no reset: any start is left after the phase.
        (
            "b_o",
            MAP.replace("dfrtp_1 b_q_reg", "dfxtp_1 b_q_reg")
                .replace(".D(e_i), .RESET_B(rst_ni)", ".D(e_i)"),
        ),
        (
            "u_o",
            MAP.replace(
                "dfxtp_1 u_q_reg (.CLK(clk_i), .D(e_i)",
                "dfxtp_1 u_q_reg (.CLK(clk_i), .D(d_i)",
            ),
        ),
    ];
    for (port, text) in cases {
        assert_ne!(text, MAP);
        let r = map_run(&text, &[]);
        assert_eq!(
            r.verdict.status(),
            RunStatus::Different,
            "{port}: {:?}",
            r.diagnostics
        );
        for (p, s) in status(&r) {
            let want = if p == port {
                BitStatus::Different
            } else {
                BitStatus::Proved
            };
            assert_eq!(s, want, "{port}: {p}");
        }
    }
}

const RST: SigId = SigId(1);

/// A top module `clk`, `rst`, `a` for the cases of the reset phase, and its clock and `a`.
fn top() -> (B, SigId, SigId) {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    assert_eq!(b.input("rst", 1), RST);
    let a = b.input("a", 1);
    (b, clk, a)
}

/// The check of two modules with one reset step.
fn models(gold: B, imp: B) -> Found {
    models_with(gold, imp, ("rst", Level::High), &[])
}

fn models_with(gold: B, imp: B, reset: (&str, Level), faults: &[Fault]) -> Found {
    models_after(1, gold, imp, reset, faults)
}

/// The check with a reset phase of `steps` steps.
fn models_after(steps: u32, gold: B, imp: B, reset: (&str, Level), faults: &[Fault]) -> Found {
    let spec = spec_after(steps, reset);
    let (g, i) = (model(vec![gold.0]), model(vec![imp.0]));
    check_models(&g, &i, &spec, &Rules::exact(), 1, faults).unwrap()
}

fn spec_after(steps: u32, reset: (&str, Level)) -> MiterSpec {
    MiterSpec {
        clock: ClockSpec::One {
            port: "clk".to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![(reset.0.to_owned(), reset.1)],
        reset_steps: steps,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    }
}

/// `r0 <= 0`, `r1 <= r0` and so on, `n` registers without a reset, and an output that reads the last
/// one, which is 0 in the netlist. `init` is the initial value of `r0`.
fn shift_of_zeros(n: usize, init: Option<Bit4>) -> [B; 2] {
    let (mut gold, clk, _) = top();
    let mut d = gold.bit(Bit4::Zero);
    for k in 0..n {
        let q = gold.sig(1);
        let r = gold.reg(&format!("r{k}"), clk, d, q);
        r.init = init.filter(|_| k == 0).map(|b| Bits4::new(vec![b]));
        d = q;
    }
    gold.output("y", d);
    let (mut imp, ..) = top();
    let zero = imp.bit(Bit4::Zero);
    imp.output("y", zero);
    [gold, imp]
}

/// Gold may start at any value of a register bit without an initial value, so the check takes the one
/// of the entry of the map, here the constant 0. An initial value is no choice: the 1 of `r0` is in the
/// last register after `n - 1` steps, and every entry has to hold after the phase.
#[test]
fn a_start_is_chosen_only_without_an_initial_value() {
    for n in 1..=5 {
        for steps in 1..=5 {
            let found = |init| {
                let [gold, imp] = shift_of_zeros(n, init);
                models_after(steps, gold, imp, ("rst", Level::High), &[])
            };
            let is = |init, want: bool| {
                let f = found(init);
                assert_eq!(f.proved, [want], "{n} {steps} {init:?}\n{}", f.table);
                let all = [true];
                let checked = f.files.check(&f.files.certificate, &all);
                assert_eq!(checked.is_ok(), want, "{n} {steps} {init:?}: {checked:?}");
            };
            is(None, true);
            is(Some(Bit4::Zero), true);
            // The value left the last register, or it did not.
            is(Some(Bit4::One), n <= steps as usize);
            // An x in an initial value is any value, not a choice of the check.
            is(Some(Bit4::X), n <= steps as usize);
        }
    }
}

/// The start of a bit is one value for every output and every step: no start of a register that holds
/// makes `y`, its complement `z` and the copy `r` of an earlier step what this netlist has.
#[test]
fn a_chosen_start_is_the_same_everywhere() {
    let side = |gold: bool, values: [Bit4; 3]| {
        let (mut b, clk, _) = top();
        let [y, z, late] = if gold {
            let (c, r) = (b.sig(1), b.sig(1));
            b.reg("c", clk, c, c);
            b.reg("r", clk, c, r);
            [c, b.node(Op::Not, &[c], 1), r]
        } else {
            values.map(|v| b.bit(v))
        };
        for (name, s) in [("y", y), ("z", z), ("late", late)] {
            b.output(name, s);
        }
        b
    };
    for k in 0..8 {
        let bit = |i: u32| {
            if k >> i & 1 == 1 {
                Bit4::One
            } else {
                Bit4::Zero
            }
        };
        let f = models(
            side(true, [bit(0); 3]),
            side(false, [bit(0), bit(1), bit(2)]),
        );
        let right = bit(0) != bit(1) && bit(0) == bit(2);
        let all = f.proved.iter().all(|p| *p);
        assert!(right || !all, "{k}: {}", f.table);
        // The samples find the entry of a register that holds only when that is 0.
        assert_eq!(all, right && k == 2, "{k}: {}", f.table);
    }
}

/// A register that no start satisfies is not the only one that has to hold after the phase: `r1` read
/// the 1 of `r0`. With a reset on `r1` the constants of the phase decide it, without a question.
#[test]
fn a_register_that_read_a_wrong_start_is_open() {
    let netlist = |resets: bool| {
        let (mut b, clk, _) = top();
        let (r, z) = (b.sig(1), b.bit(Bit4::Zero));
        let reg = b.reg("r1", clk, z, r);
        reg.sync_rst = resets.then(|| (RST, Bits4::from_u64(1, 0)));
        b.output("y", r);
        b
    };
    let [gold, _] = shift_of_zeros(2, Some(Bit4::One));
    let f = models(gold, netlist(false));
    assert_eq!(f.proved, [false], "{}", f.table);
    assert!(
        f.table.contains("register\tgold.r1\tbase\tfirst\t"),
        "{}",
        f.table
    );
    let [mut gold, _] = shift_of_zeros(2, Some(Bit4::One));
    gold.0.regs[1].sync_rst = Some((RST, Bits4::from_u64(1, 0)));
    let f = models(gold, netlist(true));
    assert_eq!(f.proved, [true], "{}", f.table);
    assert_eq!(f.base.0, 0, "no question");
    assert!(f.base.1 > 0, "decided by folding");
}

/// Names of inputs are not unique: a free value of the netlist can have the name of a reset port,
/// and only the port is active in the reset phase. `c` starts at 1, so `r` can hold the x of the netlist
/// after the phase where gold has a value.
#[test]
fn a_free_value_with_the_name_of_a_reset_port_stays_free() {
    for port in [
        "rst",
        "free0",
        "free1",
        "free2",
        "free3",
        "free4",
        "free5",
        "undefined0",
    ] {
        for level in [Level::Low, Level::High] {
            let side = |gold: bool| {
                let mut b = B::new("top");
                let clk = b.input("clk", 1);
                b.input(port, 1);
                b.input("a", 1);
                let (r, c) = (b.sig(1), b.sig(1));
                let (zero, x) = (b.bit(Bit4::Zero), b.bit(Bit4::X));
                let next = if gold {
                    b.reg("c", clk, zero, c).init = Some(Bits4::from_u64(1, 1));
                    let v = b.bit(if level == Level::Low {
                        Bit4::Zero
                    } else {
                        Bit4::One
                    });
                    b.node(MUX, &[c, v, x], 1)
                } else {
                    x
                };
                b.reg("r", clk, next, r);
                b.output("y", r);
                b
            };
            let f = models_with(side(true), side(false), (port, level), &[]);
            assert_eq!(f.proved, [false], "`{port}` {level:?}\n{}", f.table);
        }
    }
}

/// `c` is never 1, so gold defines `y` in a state only that no run reaches. The claim holds, and
/// the output does not count as compared.
#[test]
fn a_bit_that_no_sample_defines_is_not_equivalent() {
    let side = |gold: bool| {
        let (mut b, clk, a) = top();
        let c = b.sig(1);
        let next = b.node(Op::And, &[c, a], 1);
        b.reg("c", clk, next, c).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
        let y = if gold {
            let x = b.bit(Bit4::X);
            b.node(MUX, &[c, a, x], 1)
        } else {
            a
        };
        b.output("y", y);
        b.output("z", c);
        b
    };
    let f = models(side(true), side(false));
    assert_eq!((f.proved, f.defined), (vec![true, true], vec![false, true]));
}

/// `r` stores an x once `c` is 1, and `y` reads it only then: every run gives x, but the graph of one
/// step does not show it, because `r` holds a 0 or a 1 there and `c` is 0 in the first step after a
/// reset.
#[test]
fn an_output_that_only_a_stored_x_hides_is_not_equivalent() {
    let side = |gold: bool, hidden: bool| {
        let (mut b, clk, a) = top();
        let (c, d, r) = (b.sig(1), b.sig(1), b.sig(1));
        let (one, zero) = (b.bit(Bit4::One), b.bit(Bit4::Zero));
        let x = if gold { b.bit(Bit4::X) } else { zero };
        let low = Some((RST, Bits4::from_u64(1, 0)));
        b.reg("c", clk, one, c).sync_rst = low.clone();
        b.reg("d", clk, c, d).sync_rst = low;
        let on = if hidden { x } else { a };
        let next = b.node(MUX, &[c, on, zero], 1);
        b.reg("r", clk, next, r);
        let y = b.node(MUX, &[d, r, x], 1);
        b.output("y", y);
        b
    };
    let f = models(side(true, true), side(false, true));
    assert_eq!((&f.proved, &f.defined), (&vec![true], &vec![false]));
    assert_eq!(f.never_defined, [false], "no proof");
    let f = models(side(true, false), side(false, false));
    assert_eq!((&f.proved, &f.defined), (&vec![true], &vec![true]));
}

/// `c` keeps its start, so no run defines both outputs: each needs a run of its own, and a run is a
/// witness only for the bits that it defines. With an entry in the map the check chooses the start of `c`,
/// here 0. Then `y` is undefined in each run that the proof is about, and it does not count
/// as compared, also when the netlist has another value there.
#[test]
fn two_outputs_that_no_run_defines_together_are_both_compared() {
    let side = |gold: bool, wrong: bool| {
        let (mut b, clk, a) = top();
        let (mut y, mut z) = (a, a);
        if gold {
            let (c, x) = (b.sig(1), b.bit(Bit4::X));
            b.reg("c", clk, c, c);
            y = b.node(MUX, &[c, a, x], 1);
            z = b.node(MUX, &[c, x, a], 1);
        } else if wrong {
            y = b.node(Op::Not, &[a], 1);
        }
        b.output("y", y);
        b.output("z", z);
        b
    };
    let gold = "c".to_owned();
    let any = [Fault::NoEntry { gold }];
    let run = |wrong, faults: &[Fault]| {
        let reset = ("rst", Level::High);
        models_with(side(true, false), side(false, wrong), reset, faults)
    };
    let f = run(false, &any);
    assert_eq!((f.proved, f.defined), (vec![true, true], vec![true, true]));
    assert_eq!(f.searched, 0);
    let f = run(true, &any);
    assert_eq!((f.proved, f.defined), (vec![false, true], vec![true, true]));
    for wrong in [false, true] {
        let f = run(wrong, &[]);
        assert_eq!((f.proved, f.defined), (vec![true, true], vec![false, true]));
        assert_eq!(f.never_defined, [true, false]);
    }
}

/// Gold defines `y` for one value of 24 input bits and two steps in a row: no sample meets it, and
/// the bounded search does. The run is replayed like one of the samples, on a model with a register
/// that starts at 1 and that `y` does not read.
#[test]
fn a_rare_state_that_defines_a_bit_is_found_by_the_search() {
    let side = |gold: bool| {
        let (mut b, clk, a) = top();
        let w = b.input("w", 24);
        let q = b.sig(1);
        let key = b.konst(Bits4::from_u64(24, 0x5A_C3E1));
        let hit = b.node(Op::Eq, &[w, key], 1);
        b.reg("q", clk, hit, q).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
        let both = b.node(Op::And, &[q, hit], 1);
        let x = b.bit(Bit4::X);
        let y = if gold {
            b.node(MUX, &[both, a, x], 1)
        } else {
            a
        };
        b.output("y", y);
        let one = b.sig(1);
        b.reg("one", clk, one, one).init = Some(Bits4::from_u64(1, 1));
        b.output("z", one);
        b
    };
    let f = models(side(true), side(false));
    assert_eq!((&f.proved, &f.defined), (&vec![true; 2], &vec![true; 2]));
    assert_eq!(f.searched, 1);
}

/// A cell input is compared in the reset phase too, from step 1 on. `c` holds a start until step 1
/// and is 0 after the phase, so gold defines the input in step 1 only, for one value of 24 bits. The
/// register map says 0 for `c`, which is right after the phase: it must not make the input look
/// undefined in every step.
#[test]
fn a_cell_input_that_only_the_reset_phase_defines_is_not_called_never_defined() {
    let side = |gold: bool| {
        let (mut b, clk, a) = top();
        let w = b.input("w", 24);
        let (o, zero, x) = (b.sig(1), b.bit(Bit4::Zero), b.bit(Bit4::X));
        let i = if gold {
            let (before, c) = (b.sig(1), b.sig(1));
            b.reg("before", clk, zero, before);
            b.reg("c", clk, before, c);
            let key = b.konst(Bits4::from_u64(24, 0x5A_C3E1));
            let hit = b.node(Op::Eq, &[w, key], 1);
            let on = b.node(Op::And, &[c, hit], 1);
            b.node(MUX, &[on, a, x], 1)
        } else {
            a
        };
        b.cell(i, o, false);
        b.output("y", o);
        b
    };
    // Without an entry `before` has any start, and not one that the check chooses.
    let gold = "before".to_owned();
    let any = [Fault::NoEntry { gold }];
    let run = |steps| models_after(steps, side(true), side(false), ("rst", Level::High), &any);
    let f = run(2);
    assert_eq!(
        (&f.proved, &f.defined),
        (&vec![true, true], &vec![true, true])
    );
    assert_eq!(f.searched, 1);
    // With three steps the same run is in the phase. With one it is the first compared step.
    assert_eq!(run(3).defined, [true, true]);
    assert_eq!(run(1).defined, [true, true]);
}

/// A register that starts at 1 drives a cell that is not modelled: the cell is fed another value in the
/// reset step, so its later outputs are not one value for both sides.
#[test]
fn a_cell_that_was_fed_another_value_in_the_reset_phase_proves_nothing() {
    let side = |held: bool, resets: bool| {
        let (mut b, clk, a) = top();
        let (o, z) = (b.sig(1), b.bit(Bit4::Zero));
        let i = if held {
            let c = b.sig(1);
            let reg = b.reg("c", clk, z, c);
            reg.init = Some(Bits4::from_u64(1, 1));
            // With an asynchronous reset the input is 0 in the reset step already.
            reg.async_rst = resets.then_some((RST, Level::High, z));
            c
        } else {
            z
        };
        b.cell(i, o, false);
        b.output("y", o);
        b.output("z", a);
        b
    };
    let f = models(side(true, false), side(false, false));
    assert_eq!(f.proved, [false, false, false], "{}", f.table);
    assert!(f.table.contains("pin\tinst:u0.i\tbase\t"), "{}", f.table);
    let f = models(side(true, true), side(false, true));
    assert_eq!(f.proved, [true, true, true], "{}", f.table);
}

/// The outputs of a cell are one value for both sides only while its inputs agree: an open claim of
/// an input takes what reads an output with it, through a register too, and nothing else.
#[test]
fn an_open_input_of_a_cell_takes_what_reads_its_outputs() {
    let side = |wrong: bool| {
        let (mut b, clk, a) = top();
        let (o, r) = (b.sig(1), b.sig(1));
        // 0 while the reset is active, so the base finds nothing.
        let (run, v) = (b.node(Op::Not, &[RST], 1), b.node(Op::Not, &[a], 1));
        let i = b.node(Op::And, &[run, if wrong { v } else { a }], 1);
        b.cell(i, o, false);
        b.reg("r", clk, o, r);
        b.output("y", r);
        b.output("z", a);
        b
    };
    let row = |f: &Found, start: &str| f.table.lines().any(|l| l.starts_with(start));
    let f = models(side(false), side(false));
    assert_eq!(f.proved, [true, true, true], "{}", f.table);
    let f = models(side(false), side(true));
    // `y`, `z`, the input: `z` does not read the cell.
    assert!(row(&f, "output\tz\tholds\t"), "{}", f.table);
    assert!(row(&f, "pin\tinst:u0.i\tfails\tfirst\t"), "{}", f.table);
    assert!(!row(&f, "output\ty\tholds\t"), "{}", f.table);
    assert_eq!(f.proved.iter().filter(|p| **p).count(), 1, "{}", f.table);
}

/// The claims to look at first read no other register bit with an open claim. A register that reads
/// itself is one of them, a register behind it is not.
#[test]
fn the_first_open_claim_is_named() {
    let side = |wrong: bool| {
        let (mut b, clk, a) = top();
        let (q, p) = (b.sig(1), b.sig(1));
        let next = b.node(Op::Xor, &[q, a], 1);
        let next = if wrong {
            b.node(Op::Not, &[next], 1)
        } else {
            next
        };
        let zero = Some((RST, Bits4::from_u64(1, 0)));
        b.reg("q", clk, next, q).sync_rst = zero.clone();
        let d = b.node(if wrong { Op::And } else { Op::Or }, &[q, p], 1);
        b.reg("p", clk, d, p).sync_rst = zero;
        b.output("y", p);
        b
    };
    let f = models(side(false), side(true));
    let rows = [
        "register\tgold.q\tfails\tfirst\t",
        "register\tgold.p\tfails\t\t",
    ];
    for row in rows {
        assert!(f.table.contains(row), "no `{row}` in\n{}", f.table);
    }
    assert_eq!(f.proved, [false], "{}", f.table);
}

/// A register that takes the comparison of a 24-bit input with one value, and three registers after
/// it. The netlist has 0 there: no random run shows it, and the difference is seen four steps later.
#[test]
fn a_rare_difference_behind_registers_is_found() {
    const KEY: u64 = 0x00c3_5a7e;
    let side = |wrong: bool| {
        let (mut b, clk, _) = top();
        let key = b.input("key", 24);
        let want = b.konst(Bits4::from_u64(24, KEY));
        let mut d = if wrong {
            b.bit(Bit4::Zero)
        } else {
            b.node(Op::Eq, &[key, want], 1)
        };
        for name in ["hit", "p0", "p1", "p2"] {
            let q = b.sig(1);
            b.reg(name, clk, d, q).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
            d = q;
        }
        b.output("y", d);
        b
    };
    let f = models(side(false), side(true));
    assert_eq!(f.proved, [false], "{}", f.table);
    assert!(!f.runs.is_empty(), "{:?}", f.look);
    for run in &f.runs {
        // The last step shows `y`, so the value came four steps before it, after the reset.
        let at = run.len() - 1 - 4;
        let bit = |i: usize| {
            let name = format!("key[{i}]");
            let v = run[at].iter().find(|(n, _)| *n == name);
            v.unwrap_or_else(|| panic!("no `{name}` in {:?}", run[at]))
                .1
        };
        let key = (0..24).fold(0, |k, i| k | u64::from(bit(i)) << i);
        assert_eq!(key, KEY, "{} steps", run.len());
    }
}

/// `v` stores an undefined value while `a`, and the netlist takes 0 for it in one design and 1 in the
/// other. The register that reads `v` has another name in the netlist, so only samples can pair the
/// two, and they agree only when gold reads what the netlist stored.
#[test]
fn a_renamed_register_behind_an_undefined_value_is_found() {
    let side = |x: Bit4, name: &str| {
        let (mut b, clk, a) = top();
        let i = b.input("i", 1);
        let x = b.bit(x);
        let d = b.node(crate::cones_random::MUX, &[a, x, i], 1);
        let (v, p) = (b.sig(1), b.sig(1));
        b.reg("v", clk, d, v).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
        let next = b.node(Op::Xor, &[v, p], 1);
        b.reg(name, clk, next, p).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
        b.output("y", p);
        b
    };
    for taken in [Bit4::Zero, Bit4::One] {
        let f = models(side(Bit4::X, "count"), side(taken, "other"));
        assert_eq!(f.proved, [true], "{taken:?}: {}", f.table);
    }
}

/// The RTL has a flop as a module of its own, which the name table calls by the net that it drives, as a flop of a
/// library. The Word IR has it in the top module under its path. The declared name pairs the two, and no sample
/// has to.
#[test]
fn a_flop_of_the_source_pairs_by_its_declared_name() {
    let mut flop = B::new("dff");
    let (clk, d, q) = (flop.input("clk", 1), flop.input("d", 1), flop.sig(1));
    flop.reg("dout[0:0]", clk, d, q);
    flop.output("q", q);
    let (mut gold, clk, a) = top();
    let state = gold.sig(1);
    gold.0.sigs[state.index()].name = Some(DeclName::parse("state").unwrap());
    let conn = |port: &str, dir, sig| Conn {
        port: port.to_owned(),
        dir,
        sig,
    };
    gold.0.insts.push(Inst {
        name: net_inst_name("u_ff").unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![
            conn("clk", Dir::In, clk),
            conn("d", Dir::In, a),
            conn("q", Dir::Out, state),
        ],
    });
    gold.output("y", state);
    let (mut imp, clk, a) = top();
    let state = imp.sig(1);
    imp.reg("u_ff.dout[0]", clk, a, state);
    imp.output("y", state);
    let spec = spec_after(1, ("rst", Level::High));
    let (g, i) = (model(vec![gold.0, flop.0]), model(vec![imp.0]));
    let f = check_models(&g, &i, &spec, &Rules::exact(), 1, &[]).unwrap();
    assert_eq!(f.proved, [true], "{}", f.table);
    let entry = "register\tgold.state\tholds\t";
    let row = f.table.lines().find(|l| l.starts_with(entry));
    assert!(row.is_some_and(|l| l.contains("(name)")), "{}", f.table);
}

/// The RTL has a flop as a module of its own, which the name table calls by the net that it drives. The netlist
/// has a flop of a library with the instance name that synthesis gives the declared name, so the two pair by it,
/// and so does the line of the record that merges a second flop of this kind into the first.
#[test]
fn a_flop_of_the_source_pairs_with_the_flop_of_a_netlist() {
    let conn = |port: &str, dir, sig| Conn {
        port: port.to_owned(),
        dir,
        sig,
    };
    let inst = |name: &str, [clk, d, q]: [SigId; 3]| Inst {
        name: net_inst_name(name).unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![
            conn("clk", Dir::In, clk),
            conn("d", Dir::In, d),
            conn("q", Dir::Out, q),
        ],
    };
    let flop = |state: &str| {
        let mut flop = B::new("dff");
        let (clk, d, q) = (flop.input("clk", 1), flop.input("d", 1), flop.sig(1));
        flop.reg(state, clk, d, q);
        flop.output("q", q);
        flop.0
    };
    let named = |b: &mut B, name: &str| {
        let s = b.sig(1);
        b.0.sigs[s.index()].name = Some(DeclName::parse(name).unwrap());
        s
    };
    let (mut gold, clk, a) = top();
    let (one, two) = (named(&mut gold, "one"), named(&mut gold, "two"));
    gold.0.insts.push(inst("u_one", [clk, a, one]));
    gold.0.insts.push(inst("u_two", [clk, a, two]));
    gold.output("y", one);
    gold.output("z", two);
    let (mut imp, clk, a) = top();
    let q = named(&mut imp, "y");
    imp.0.insts.push(inst("u_one/dout_reg[0]", [clk, a, q]));
    imp.output("y", q);
    imp.output("z", q);
    let spec = spec_after(1, ("rst", Level::High));
    let g = model(vec![gold.0, flop("dout[0:0]")]);
    let i = model(vec![imp.0, flop("IQ")]);
    let r = fc_equiv::search::record::parse(
        b"equiv-record 1\nmerge u_two/dout[0] u_one/dout[0] same\n",
    );
    let seeded = (&[][..], Some(&r), &Facts::default());
    let f = check_with((&g, &i), &spec, &Rules::exact(), 1, seeded).unwrap();
    assert_eq!(f.proved, [true, true], "{}", f.table);
    for (reg, source) in [("one", "(name)"), ("two", "(record)")] {
        let entry = format!("register\tgold.{reg}\tholds\t");
        let row = f.table.lines().find(|l| l.starts_with(&entry));
        assert!(row.is_some_and(|l| l.contains(source)), "{}", f.table);
    }
}

/// `r` starts at 0 and keeps its value, and the netlist reads it wrongly when it is 1: the claim
/// fails, no run gets there, and the message says what the state is.
#[test]
fn a_mismatch_out_of_reach_is_described() {
    let side = |wrong: bool| {
        let (mut b, clk, a) = top();
        let r = b.sig(1);
        b.reg("r", clk, r, r).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
        let y = if wrong {
            a
        } else {
            b.node(Op::Xor, &[r, a], 1)
        };
        b.output("y", y);
        b.output("z", r);
        b
    };
    let f = models(side(false), side(true));
    assert_eq!(f.proved, [false, true], "{}", f.table);
    assert_eq!(f.runs.len(), 0);
    let look = f.look.unwrap();
    assert!(look.starts_with("the value of `y` is "), "{look}");
    assert!(look.contains("`impl.r` = 1"), "{look}");
    assert!(look.ends_with("this state may be out of reach"), "{look}");
}

/// The message names the register on both sides, its two values, and the state as the values of words.
#[test]
fn a_mismatch_in_a_register_names_both_sides_and_the_state() {
    let side = |name: &str, wrong: bool| {
        let (mut b, clk, a) = top();
        let count = b.sig(8);
        let one = b.konst(Bits4::from_u64(8, 1));
        let next = b.node(Op::Add, &[count, one], 8);
        b.reg("count[7:0]", clk, next, count).sync_rst = Some((RST, Bits4::from_u64(8, 0)));
        // A count that no run reaches: the counter goes on at 100.
        let last = b.konst(Bits4::from_u64(8, 100));
        let end = b.node(Op::Eq, &[count, last], 1);
        b.0.regs[0].sync_rst = Some((RST, Bits4::from_u64(8, 0)));
        let zero = b.konst(Bits4::from_u64(8, 0));
        let wrap = b.node(MUX, &[end, zero, next], 8);
        b.0.regs[0].d = wrap;
        let far = b.konst(Bits4::from_u64(8, 0xa5));
        let hit = b.node(Op::Eq, &[count, far], 1);
        let d = if wrong {
            a
        } else {
            b.node(Op::Or, &[hit, a], 1)
        };
        let q = b.sig(1);
        b.reg(name, clk, d, q).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
        b.output("y", q);
        b
    };
    let f = models(side("flag", false), side("flag", true));
    assert_eq!(f.proved, [false], "{}", f.table);
    assert_eq!(f.runs.len(), 0);
    let look = f.look.unwrap();
    let start = "the next value of the register bit `gold.flag` (`impl.flag (name)`) is 1 in gold and 0 \
                 in the netlist when";
    assert!(look.starts_with(start), "{look}");
    assert!(look.contains("`impl.count` = 'ha5"), "{look}");
    assert!(
        look.ends_with("so this state may be out of reach"),
        "{look}"
    );
}

/// A command word goes through one of two buffers, chosen by a pointer. Eight of them unlock the design in
/// their order, and then the netlist is wrong. Random words never are one of them, and the way is too long
/// for the solver, but gold has the values.
#[test]
fn a_difference_behind_command_words_is_found() {
    const WORDS: [u64; 8] = [
        0x7c10_a023,
        0x0230_55b3,
        0x0000_100f,
        0x3020_2573,
        0xfe5f_f06f,
        0x00a1_2623,
        0x1234_5637,
        0x8000_0013,
    ];
    let side = |wrong: bool| {
        let (mut b, clk, _) = top();
        let word = b.input("word", 32);
        let zero = |w| Some((RST, Bits4::from_u64(w, 0)));
        let at = b.sig(1);
        let other = b.node(Op::Not, &[at], 1);
        b.reg("at", clk, other, at).sync_rst = zero(1);
        let mut held = Vec::new();
        for (name, on) in [("one[31:0]", at), ("two[31:0]", other)] {
            let q = b.sig(32);
            let d = b.node(MUX, &[on, word, q], 32);
            b.reg(name, clk, d, q).sync_rst = zero(32);
            held.push(q);
        }
        let now = b.node(MUX, &[at, held[1], held[0]], 32);
        let mut before = b.bit(Bit4::One);
        for (k, want) in WORDS.iter().enumerate() {
            let want = b.konst(Bits4::from_u64(32, *want));
            let is = b.node(Op::Eq, &[now, want], 1);
            let next = b.node(Op::And, &[before, is], 1);
            let open = b.sig(1);
            let stay = b.node(Op::Or, &[open, next], 1);
            b.reg(&format!("open{k}"), clk, stay, open).sync_rst = zero(1);
            before = open;
        }
        let y = if wrong { b.bit(Bit4::Zero) } else { before };
        b.output("y", y);
        b
    };
    let f = models(side(false), side(true));
    assert_eq!(f.proved, [false], "{}", f.table);
    let shows = f.shows.first().unwrap_or_else(|| panic!("{:?}", f.look));
    assert_eq!(*shows, (vec![0], true));
}

/// Whether the product of two inputs of 10 bits has one value, which one random pair of about 1,000 gives and
/// nothing in the graph says which.
fn rare(b: &mut B, one: SigId, two: SigId) -> SigId {
    let product = b.node(Op::Mul, &[one, two], 10);
    let want = b.konst(Bits4::from_u64(10, 0x2b5));
    b.node(Op::Eq, &[product, want], 1)
}

/// Fourteen steps, each of which needs a rare pair of inputs. No run takes them all by itself, but the runs
/// that go on from the best ones do.
#[test]
fn a_difference_behind_many_rare_steps_is_found() {
    let side = |wrong: bool| {
        let (mut b, clk, _) = top();
        let (one, two) = (b.input("one", 10), b.input("two", 10));
        let same = rare(&mut b, one, two);
        let mut before = b.bit(Bit4::One);
        for k in 0..14 {
            let next = b.node(Op::And, &[before, same], 1);
            let open = b.sig(1);
            let stay = b.node(Op::Or, &[open, next], 1);
            b.reg(&format!("open{k}"), clk, stay, open).sync_rst =
                Some((RST, Bits4::from_u64(1, 0)));
            before = open;
        }
        let y = if wrong { b.bit(Bit4::Zero) } else { before };
        b.output("y", y);
        b
    };
    let f = models(side(false), side(true));
    let shows = f.shows.first().unwrap_or_else(|| panic!("{:?}", f.look));
    assert_eq!(shows.0, [0]);
}

/// The netlist sets a register by a rare input at the start only, and an output shows it after fourteen rare
/// steps. The runs with the difference have nothing rare in gold, and are followed all the same.
#[test]
fn a_difference_is_carried_through_many_rare_steps() {
    let side = |wrong: bool| {
        let (mut b, clk, _) = top();
        let (one, two) = (b.input("one", 10), b.input("two", 10));
        let same = rare(&mut b, one, two);
        let zero = Some((RST, Bits4::from_u64(1, 0)));
        let mut before = b.bit(Bit4::One);
        let mut first = before;
        for k in 0..14 {
            let next = b.node(Op::And, &[before, same], 1);
            let open = b.sig(1);
            let stay = b.node(Op::Or, &[open, next], 1);
            b.reg(&format!("open{k}"), clk, stay, open).sync_rst = zero.clone();
            before = open;
            if k == 0 {
                first = open;
            }
        }
        let flag = b.sig(1);
        let mut d = flag;
        if wrong {
            let key = b.konst(Bits4::from_u64(10, 0x155));
            let hit = b.node(Op::Eq, &[two, key], 1);
            let closed = b.node(Op::Not, &[first], 1);
            let set = b.node(Op::And, &[hit, closed], 1);
            d = b.node(Op::Or, &[flag, set], 1);
        }
        b.reg("flag", clk, d, flag).sync_rst = zero;
        let y = b.node(Op::And, &[flag, before], 1);
        b.output("y", y);
        b
    };
    let f = models(side(false), side(true));
    let shows = f.shows.first().unwrap_or_else(|| panic!("{:?}", f.look));
    assert_eq!(*shows, (vec![0], true));
}

/// Words with six check bits, and twelve right ones in a row before the netlist is wrong. The runs make the
/// check bits from the data, with the values that gold wants for a right word.
#[test]
fn a_difference_behind_words_of_an_error_code_is_found() {
    let side = |wrong: bool| {
        let (mut b, clk, _) = top();
        let word = b.input("word", 30);
        let mut faults = Vec::new();
        for k in 0..6u32 {
            // The parity of the data bits that have bit `k` in their column, and of the check bit.
            let column = |i: &u32| (0x2d_u64.wrapping_mul(u64::from(*i) + 3) >> (k % 5) & 1) == 1;
            let data = (0..24).filter(column).fold(0u64, |m, i| m | 1 << i);
            let mask = b.konst(Bits4::from_u64(30, data | 1 << (24 + k)));
            let bits = b.node(Op::And, &[word, mask], 30);
            let sum = b.node(Op::RedXor, &[bits], 1);
            faults.push(if k % 2 == 0 {
                b.node(Op::Not, &[sum], 1)
            } else {
                sum
            });
        }
        let mut bad = b.bit(Bit4::Zero);
        for f in faults {
            bad = b.node(Op::Or, &[bad, f], 1);
        }
        let right = b.node(Op::Not, &[bad], 1);
        let mut before = b.bit(Bit4::One);
        for k in 0..12 {
            let next = b.node(Op::And, &[before, right], 1);
            let good = b.sig(1);
            b.reg(&format!("good{k}"), clk, next, good).sync_rst =
                Some((RST, Bits4::from_u64(1, 0)));
            before = good;
        }
        let y = if wrong { b.bit(Bit4::Zero) } else { before };
        b.output("y", y);
        b
    };
    let f = models(side(false), side(true));
    let shows = f.shows.first().unwrap_or_else(|| panic!("{:?}", f.look));
    assert_eq!(*shows, (vec![0], true));
}

/// A claim that is open starts the search too, and its message says what is open when no run shows a
/// difference.
#[test]
fn an_open_claim_starts_the_search() {
    let side = |wrong: bool| {
        let (mut b, _, a) = top();
        let other = b.input("b", 8);
        let same = b.node(Op::Mul, &[other, other], 8);
        let odd = b.node(Op::RedXor, &[same], 1);
        let y = b.node(if wrong { Op::And } else { Op::Or }, &[a, odd], 1);
        b.output("y", y);
        b
    };
    let faults = [Fault::FailuresAreOpen];
    let reset = ("rst", Level::High);
    let f = models_with(side(false), side(true), reset, &faults);
    assert_eq!(f.proved, [false], "{}", f.table);
    assert!(f.table.contains("output\ty\topen\t"), "{}", f.table);
    assert_eq!(f.shows.first(), Some(&(vec![0], true)));
}

/// A register that differs, and an output that shows it in a state that no run reaches: the message says that
/// a run makes the register differ, also when its claim is only open.
#[test]
fn a_register_that_differs_is_told_when_its_claim_is_open() {
    let side = |wrong: bool| {
        let (mut b, clk, a) = top();
        let stuck = b.sig(1);
        b.reg("stuck", clk, stuck, stuck).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
        let r = b.sig(1);
        let d = if wrong { b.node(Op::Not, &[a], 1) } else { a };
        b.reg("r", clk, d, r).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
        let y = b.node(Op::And, &[r, stuck], 1);
        b.output("y", y);
        b
    };
    let faults = [Fault::FailuresAreOpen];
    let reset = ("rst", Level::High);
    let f = models_with(side(false), side(true), reset, &faults);
    let look = f.look.unwrap_or_else(|| panic!("{}", f.table));
    assert!(
        look.starts_with("nothing decides whether the next value of"),
        "{look}"
    );
    assert!(
        look.contains("steps from reset makes `gold.r` differ"),
        "{look}"
    );
}

/// Conditions that share their parts: each is the AND of the two before it with one more signal. A walk that
/// takes every way through them never ends.
#[test]
fn conditions_that_share_their_parts_are_read_once() {
    let side = |wrong: bool| {
        let (mut b, _, a) = top();
        let bits = b.input("bits", 60);
        let mut last = [a, a];
        for k in 0..60 {
            let bit = b.konst(Bits4::from_u64(60, 1 << k));
            let bit = b.node(Op::And, &[bits, bit], 60);
            let bit = b.node(Op::RedOr, &[bit], 1);
            let both = b.node(Op::And, &[last[0], bit], 1);
            let next = b.node(Op::And, &[last[1], both], 1);
            last = [last[1], next];
        }
        let y = b.node(if wrong { Op::And } else { Op::Or }, &[last[1], a], 1);
        b.output("y", y);
        b
    };
    let f = models(side(false), side(true));
    assert_eq!(f.shows.first().map(|s| s.0.clone()), Some(vec![0]));
}

/// Four outputs that are wrong under conditions that exclude each other: the runs show all of them.
#[test]
fn every_wrong_output_has_a_run() {
    let side = |wrong: bool| {
        let (mut b, clk, a) = top();
        let sel = b.input("sel", 6);
        let q = b.sig(6);
        b.reg("q[5:0]", clk, sel, q).sync_rst = Some((RST, Bits4::from_u64(6, 0)));
        for k in 0..4u64 {
            let want = b.konst(Bits4::from_u64(6, 9 * k + 5));
            let hit = b.node(Op::Eq, &[q, want], 1);
            let y = if wrong {
                a
            } else {
                b.node(Op::Xor, &[a, hit], 1)
            };
            b.output(&format!("y{k}"), y);
        }
        b
    };
    let f = models(side(false), side(true));
    assert_eq!(f.proved, [false; 4], "{}", f.table);
    let mut shown: Vec<usize> = f
        .shows
        .iter()
        .filter(|s| s.1)
        .flat_map(|s| s.0.clone())
        .collect();
    shown.sort_unstable();
    shown.dedup();
    assert_eq!(shown, [0, 1, 2, 3], "{:?}", f.shows);
}

/// A register that synthesis copied is not proved when nothing says that the two flops of the netlist
/// are equal, and it is never called different. With an entry for the copy it is, and a wrong entry
/// proves nothing.
#[test]
fn a_copied_flop_needs_an_entry() {
    let (mut g, clk, a) = top();
    let r = g.sig(1);
    g.reg("r", clk, a, r);
    let y = g.node(Op::Not, &[r], 1);
    g.output("y", y);
    let (mut imp, clk, a) = top();
    let (r, copy) = (imp.sig(1), imp.sig(1));
    imp.reg("r", clk, a, r);
    imp.reg("copy", clk, a, copy);
    let both = imp.node(Op::And, &[r, copy], 1);
    let y = imp.node(Op::Not, &[both], 1);
    imp.output("y", y);
    let (g, imp) = (model(vec![g.0]), model(vec![imp.0]));
    let run = |faults: &[Fault]| {
        let spec = spec_after(1, ("rst", Level::High));
        check_models(&g, &imp, &spec, &Rules::exact(), 1, faults).unwrap()
    };
    let f = run(&[]);
    assert_eq!(f.proved, [false], "{}", f.table);
    assert!(f.table.contains("output\ty\tfails\tfirst\t"), "{}", f.table);
    assert_eq!(f.without_partner, 1, "the copy");
    for (inverted, want) in [(false, true), (true, false)] {
        let f = run(&[Fault::Flop {
            flop: "copy".to_owned(),
            other: Some("r".to_owned()),
            inverted,
        }]);
        assert_eq!(f.proved, [want], "{}", f.table);
        let checked = f.files.check(&f.files.certificate, &[true]);
        assert_eq!(checked.is_ok(), want, "{checked:?}");
        assert_eq!(f.without_partner, u64::from(!want));
        let row = "flop\timpl.copy\tholds\t\timpl.r (seeded)";
        assert_eq!(f.table.contains(row), want, "{}", f.table);
    }
}

/// A wrong entry of a flop is taken back, and what does not need it is proved.
#[test]
fn a_wrong_entry_of_a_flop_is_taken_back() {
    let side = || {
        let (mut b, clk, a) = top();
        let (r, s) = (b.sig(1), b.sig(1));
        b.reg("r", clk, a, r);
        b.reg("s", clk, r, s);
        b.output("y", s);
        b
    };
    for (other, inverted) in [(Some("r"), false), (Some("r"), true), (None, false)] {
        let wrong = Fault::Flop {
            flop: "s".to_owned(),
            other: other.map(str::to_owned),
            inverted,
        };
        let f = models_with(side(), side(), ("rst", Level::High), &[wrong]);
        assert_eq!(f.proved, [true], "{other:?} {inverted}\n{}", f.table);
        assert!(!f.table.contains("flop\t"), "{}", f.table);
    }
}

/// Two shift registers, the same on both sides, and a record that says of each bit of one that it is the
/// bit of the other. Only the first of these entries fails by itself, and each of the others when the one
/// before it is gone. They cost no output, however many there are.
#[test]
fn a_chain_of_wrong_merges_costs_no_output() {
    const N: usize = 8;
    let side = || {
        let (mut b, clk, a) = top();
        let other = b.input("b", 1);
        for (name, mut d) in [("p", a), ("q", other)] {
            for k in 0..N {
                let out = b.sig(1);
                b.reg(&format!("{name}{k}"), clk, d, out).sync_rst =
                    Some((RST, Bits4::from_u64(1, 0)));
                d = out;
            }
            b.output(&format!("{name}y"), d);
        }
        model(vec![b.0])
    };
    let mut text = vec!["equiv-record 1".to_owned()];
    text.extend((0..N).map(|k| format!("merge p{k} q{k} same")));
    let record = fc_equiv::search::record::parse((text.join("\n") + "\n").as_bytes());
    let spec = spec_after(1, ("rst", Level::High));
    let none = Facts::default();
    let with = (&[][..], Some(&record), &none);
    let f = check_with((&side(), &side()), &spec, &Rules::exact(), 1, with).unwrap();
    assert_eq!(f.proved, [true, true], "{}", f.table);
    assert!(!f.table.contains("flop\t"), "{}", f.table);
}

/// `p` and `q` change places in each step and start as 1 and 0, so `q` is `!p` in every reachable
/// state. The netlist keeps both flops and reads `!p` for `q` at the output. The record says that the
/// two registers are complements, and that gives the entry of a flop.
#[test]
fn a_merge_of_the_record_relates_two_flops_that_the_netlist_keeps() {
    let side = |gold: bool| {
        let (mut b, clk, _) = top();
        let (p, q) = (b.sig(1), b.sig(1));
        for (name, d, out, reset) in [("p", q, p, 1), ("q", p, q, 0)] {
            b.reg(name, clk, d, out).sync_rst = Some((RST, Bits4::from_u64(1, reset)));
        }
        let y = if gold { q } else { b.node(Op::Not, &[p], 1) };
        b.output("y", y);
        model(vec![b.0])
    };
    let (gold, imp) = (side(true), side(false));
    let run = |record: &str| {
        let record = fc_equiv::search::record::parse(record.as_bytes());
        let spec = spec_after(1, ("rst", Level::High));
        let none = Facts::default();
        let with = (&[][..], Some(&record), &none);
        check_with((&gold, &imp), &spec, &Rules::exact(), 1, with).unwrap()
    };
    let f = run("equiv-record 1\n");
    assert_eq!(f.proved, [false], "{}", f.table);
    let f = run("equiv-record 1\nmerge q p inverted\n");
    assert_eq!(f.proved, [true], "{}", f.table);
    assert!(f.table.contains("\nflop\timpl."), "{}", f.table);
    let f = run("equiv-record 1\nmerge q p same\n");
    assert_eq!(f.proved, [false], "{}", f.table);
}

/// The check of two designs with the lines `record`.
fn recorded(gold: &B, imp: &B, record: &[&str]) -> Found {
    let text = format!("equiv-record 1\n{}\n", record.join("\n"));
    let record = fc_equiv::search::record::parse(text.as_bytes());
    assert_eq!(
        record.entries.len(),
        text.lines().skip(1).filter(|l| !l.is_empty()).count()
    );
    let side = |b: &B| model(vec![b.0.clone()]);
    let none = Facts::default();
    let with = (&[][..], Some(&record), &none);
    let spec = spec_after(1, ("rst", Level::High));
    check_with((&side(gold), &side(imp)), &spec, &Rules::exact(), 1, with).unwrap()
}

/// A right netlist with one wrong line of the record beside the right ones: the verdict and the
/// certificate are those of a run without the line, and the line is named.
#[test]
fn a_wrong_line_of_the_record_is_left_out() {
    // `p` and `q` follow `a`, `n` its complement and `r` follows `b`. `z` stays 0 and `h`, which has no
    // reset, holds its start. `top` is the last bit of a counter that no short run sets.
    let gold = |keep_all: bool| {
        let (mut b, clk, a) = top();
        let other = b.input("b", 1);
        let not = b.node(Op::Not, &[a], 1);
        let zero = b.bit(Bit4::Zero);
        let flop = |b: &mut B, name: &str, d: SigId, reset: u64| {
            let q = b.sig(1);
            b.reg(name, clk, d, q).sync_rst = Some((RST, Bits4::from_u64(1, reset)));
            q
        };
        let p = flop(&mut b, "p", a, 0);
        let r = flop(&mut b, "r", other, 0);
        let (mut q, mut n, mut z) = (p, b.node(Op::Not, &[p], 1), zero);
        let mut h = zero;
        if keep_all {
            q = flop(&mut b, "q", a, 0);
            n = flop(&mut b, "n", not, 1);
            z = flop(&mut b, "z", zero, 0);
            h = b.sig(1);
            b.reg("h", clk, h, h);
        }
        let mut last = b.bit(Bit4::One);
        for k in 0..12 {
            let c = b.sig(1);
            let d = b.node(Op::Xor, &[c, last], 1);
            b.reg(&format!("c{k}"), clk, d, c).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
            last = b.node(Op::And, &[c, last], 1);
            if k == 11 {
                b.output("cy", c);
            }
        }
        let zy = b.node(Op::Or, &[z, a], 1);
        let hy = b.node(Op::And, &[h, other], 1);
        for (name, s) in [
            ("py", p),
            ("qy", q),
            ("ny", n),
            ("ry", r),
            ("zy", zy),
            ("hy", hy),
        ] {
            b.output(name, s);
        }
        b
    };
    let right = [
        "merge q p same",
        "merge n p inverted",
        "const z 0",
        "const h 0",
    ];
    let (small, large) = (gold(false), gold(true));
    let base = [
        recorded(&large, &small, &right),
        recorded(&large, &large, &right[..3]),
    ];
    for f in &base {
        assert!(!f.proved.contains(&false), "{}", f.table);
        assert_eq!(f.left_out, Vec::<String>::new());
    }
    // The line, whether the netlist keeps all registers, and the right line that it stands for.
    for (line, keep_all, instead) in [
        // A constant, and one that only what reads the bit refutes.
        ("const z 1", false, "const z 0"),
        ("const h 1", false, "const h 0"),
        ("const q 0", false, "merge q p same"),
        // Two bits that are equal, and that are complements.
        ("merge q r same", false, "merge q p same"),
        ("merge q p inverted", false, "merge q p same"),
        ("merge n p same", false, "merge n p inverted"),
        // Entries of flops that the netlist has: a pair of them and a constant.
        ("merge p r same", true, ""),
        ("merge p q inverted", true, "merge q p same"),
        ("const p 1", true, ""),
        // No run of gold is long enough to refute it.
        ("const c11 0", true, ""),
        ("merge c11 z same", true, ""),
    ] {
        let imp = if keep_all { &large } else { &small };
        let mut lines: Vec<&str> = right.to_vec();
        if keep_all {
            lines.truncate(3);
        }
        lines.retain(|l| *l != instead);
        let without = recorded(&large, imp, &lines);
        assert!(
            !without.proved.contains(&false),
            "{line}: {}",
            without.table
        );
        for at in [0, lines.len()] {
            let mut with = lines.clone();
            with.insert(at, line);
            let f = recorded(&large, imp, &with);
            assert_eq!(f.left_out, [format!("`{line}`")], "{}", f.table);
            assert_eq!(f.proved, without.proved, "{line}");
            assert_eq!(f.table, without.table, "{line}");
            assert_eq!(f.files.certificate, without.files.certificate, "{line}");
            f.files.check(&f.files.certificate, &f.proved).unwrap();
        }
    }
}

/// Many wrong lines at once, and wrong ones beside an error of the netlist: what the error does not
/// reach is proved.
#[test]
fn wrong_lines_beside_a_wrong_netlist_cost_no_other_output() {
    let side = |wrong: bool, keep: bool| {
        let (mut b, clk, a) = top();
        let mut last = a;
        for k in 0..6 {
            let q = b.sig(1);
            b.reg(&format!("p{k}"), clk, last, q).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
            let mut twin = q;
            if keep {
                twin = b.sig(1);
                let r = b.reg(&format!("q{k}"), clk, last, twin);
                r.sync_rst = Some((RST, Bits4::from_u64(1, 0)));
            }
            let y = if wrong && k == 2 {
                b.node(Op::Not, &[twin], 1)
            } else {
                twin
            };
            b.output(&format!("y{k}"), y);
            last = q;
        }
        b
    };
    let lines: Vec<String> = (0..6)
        .map(|k| format!("merge q{k} p{} same", (k + 1) % 6))
        .collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let gold = side(false, true);
    let f = recorded(&gold, &side(false, false), &lines);
    assert_eq!(f.proved, [true; 6], "{}", f.table);
    assert_eq!(f.left_out.len(), 6);
    let f = recorded(&gold, &side(true, false), &lines);
    assert_eq!(
        f.proved,
        [true, true, false, true, true, true],
        "{}",
        f.table
    );
    assert!(!f.runs.is_empty(), "{}", f.table);
    // An error of the netlist alone is no reason to leave a right line out.
    let right: Vec<String> = (0..6).map(|k| format!("merge q{k} p{k} same")).collect();
    let right: Vec<&str> = right.iter().map(String::as_str).collect();
    let f = recorded(&gold, &side(true, false), &right);
    assert_eq!(f.left_out, Vec::<String>::new());
    assert_eq!(
        f.proved,
        [true, true, false, true, true, true],
        "{}",
        f.table
    );
}

/// A line that gold alone refutes is left out also when the netlist is wrong, and one about a register that
/// stores an undefined value is not refuted: the netlist has the value of the line there.
#[test]
fn gold_alone_refutes_a_line_and_no_undefined_value_does() {
    let side = |gold: bool| {
        let (mut b, clk, a) = top();
        let other = b.input("b", 1);
        let zero = b.bit(Bit4::Zero);
        for (name, d, y) in [("p", a, "py"), ("q", other, "qy")] {
            let out = b.sig(1);
            b.reg(name, clk, d, out).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
            b.output(y, out);
        }
        let mut u = zero;
        if gold {
            let x = b.bit(Bit4::X);
            let d = b.node(MUX, &[a, x, zero], 1);
            u = b.sig(1);
            b.reg("u", clk, d, u).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
        }
        b.output("uy", u);
        let z = if gold { a } else { b.node(Op::Not, &[a], 1) };
        b.output("z", z);
        b
    };
    let f = recorded(&side(true), &side(false), &["merge p q same", "const u 0"]);
    assert_eq!(f.proved, [true, true, true, false], "{}", f.table);
    assert_eq!(f.left_out, ["`merge p q same`"], "{}", f.table);
}

/// Two registers of the netlist have the names of each other. The names give the wrong pairs, the
/// samples the right ones, also when the names of both sides are right for everything else.
#[test]
fn a_wrong_pair_by_name_is_left_out_when_the_samples_have_another() {
    let side = |p: &str, q: &str| {
        let (mut b, clk, a) = top();
        let other = b.input("b", 1);
        for (name, d, y) in [(p, a, "py"), (q, other, "qy"), ("r", a, "ry")] {
            let out = b.sig(1);
            b.reg(name, clk, d, out).sync_rst = Some((RST, Bits4::from_u64(1, 0)));
            b.output(y, out);
        }
        b
    };
    let f = recorded(&side("p", "q"), &side("q", "p"), &[]);
    assert_eq!(f.proved, [true; 3], "{}", f.table);
    let names = ["the name of `gold.p`", "the name of `gold.q`"];
    assert_eq!(f.left_out, names, "{}", f.table);
    f.files.check(&f.files.certificate, &f.proved).unwrap();
}

/// Wrong entries of the register map. None may give `equivalent`, and an output that reads no
/// wrong entry stays proved.
#[test]
fn a_wrong_entry_of_the_map_proves_nothing_that_reads_it() {
    let entry = |gold: &str, flop: &str, inverted| Fault::Entry {
        gold: gold.to_owned(),
        flop: flop.to_owned(),
        inverted,
    };
    let swapped = [
        entry("a_q", "b_q_reg", false),
        entry("b_q", "a_q_reg", false),
    ];
    let constant = |gold: &str, value| Fault::Constant {
        gold: gold.to_owned(),
        value,
    };
    let cases: [(&[Fault], &[&str]); 5] = [
        (&swapped, &["a_o", "b_o"]),
        (&[entry("a_q", "a_q_reg", true)], &["a_o"]),
        (&[constant("b_q", false)], &["b_o"]),
        (&[constant("c_q", true)], &["u_o"]),
        (&[entry("u_q", "b_q_reg", false)], &["u_o"]),
    ];
    for (faults, lost) in cases {
        let r = map_run(MAP, faults);
        assert_eq!(
            r.verdict.status(),
            RunStatus::Undecided,
            "{faults:?}: {:?}",
            r.diagnostics
        );
        for (p, s) in status(&r) {
            let want = if lost.contains(&p) {
                BitStatus::Undecided
            } else {
                BitStatus::Proved
            };
            assert_eq!(s, want, "{faults:?}: {p}");
        }
        assert!(message(&r, "EQV0033").starts_with("claims that are not proved: "));
        // The netlist is right, so no trace shows a difference and the mismatch is described.
        let look = message(&r, "EQV0038");
        assert!(look.contains(" in gold and "), "{look}");
        assert!(
            look.contains("differ from the netlist") || look.contains("may be out of reach"),
            "{look}"
        );
    }
}

/// A gold bit without an entry is any value: what reads it is open, and the run names it.
#[test]
fn a_register_bit_without_an_entry_is_named() {
    let gold = "a_q".to_owned();
    let r = map_run(MAP, &[Fault::NoEntry { gold }]);
    assert_eq!(r.verdict.status(), RunStatus::Undecided);
    assert_eq!(count(&r, "points-free-register-bits"), 1);
    let m = message(&r, "EQV0035");
    assert!(
        m.starts_with("1 register bit of gold") && m.ends_with(": gold.a_q"),
        "{m}"
    );
    let m = message(&r, "EQV0033");
    assert!(
        m.contains("look first at the 1 ") && m.ends_with(": a_o"),
        "{m}"
    );
}

/// The checker makes the claims itself. `u_q` loads another value in this netlist, and the search
/// forgets the claim that shows it, so it calls every output proved.
#[test]
fn a_forgotten_claim_is_refused() {
    let gold = "u_q".to_owned();
    let wrong = MAP.replace(
        "dfxtp_1 u_q_reg (.CLK(clk_i), .D(e_i)",
        "dfxtp_1 u_q_reg (.CLK(clk_i), .D(d_i)",
    );
    assert_ne!(wrong, MAP);
    let r = map_run(&wrong, &[Fault::NoRegisterPoint { gold }]);
    assert_eq!(count(&r, "points-holds"), count(&r, "points"));
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    assert_eq!(r.verdict.counts().proved, 0);
    let m = message(&r, "EQV0006");
    assert!(m.contains("1 claims are not proved: register bit"), "{m}");
    // The search does not say that a compared bit without a claim is proved.
    let bit = "s_o".to_owned();
    let r = map_run(MAP, &[Fault::NoComparePoint { bit }]);
    assert_eq!(r.verdict.status(), RunStatus::Undecided);
    assert_eq!(r.verdict.counts().proved, 3);
}

/// The undefined bit of a read outside the value may be anything, inside the value nothing is
/// free. A netlist that is wrong inside is `different`, one that reads 1 outside is equivalent.
#[test]
fn the_choice_of_an_undefined_bit_hides_no_error() {
    let hi = MAP.replace(".LO(lo)", ".HI(lo)");
    assert_eq!(map_run(&hi, &[]).verdict.status(), RunStatus::Equivalent);
    for wrong in [".A0(lo)", ".A0(v_i[2])"] {
        let text = hi.replace(".A0(v_i[0])", wrong);
        let r = map_run(&text, &[]);
        assert_eq!(r.verdict.status(), RunStatus::Different, "{wrong}");
    }
}

/// The same netlists when no claim is proved for all values of the undefined bits: the right one is
/// equivalent on chosen values, and the verdict and the report say so; the wrong ones differ.
#[test]
fn a_claim_on_a_chosen_value_is_counted_and_hides_no_error() {
    let open = [Fault::OpenForFree];
    let r = map_run(MAP, &open);
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    let m = message(&r, "EQV0001");
    assert!(m.contains(" on chosen values of undefined bits"), "{m}");
    assert!(
        r.verdict
            .to_canonical_json()
            .contains("\"claims_on_chosen_values\":")
    );
    let count = |r: &Report, name: &str| {
        let found = r.stats.counts.iter().find(|c| c.0 == name);
        found.map_or(0, |c| c.1)
    };
    let n = count(&r, "points-chosen");
    assert!(n > 0);
    assert_eq!(count(&r, "cert-chosen"), n);
    // Free values are enough here, and then nothing is counted or said.
    let free = map_run(MAP, &[]);
    assert_eq!(count(&free, "points-chosen"), 0);
    assert_eq!(count(&free, "cert-chosen"), 0);
    assert!(!message(&free, "EQV0001").contains("chosen"));

    let hi = MAP.replace(".LO(lo)", ".HI(lo)");
    let r = map_run(&hi, &open);
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    // One form for all places is right here: the search has nothing to change, and the run says so.
    for name in ["undefined-trials", "undefined-unsettled"] {
        assert!(r.stats.counts.contains(&(name.to_owned(), 0)), "{name}");
    }
    for wrong in [".A0(lo)", ".A0(v_i[2])"] {
        let text = hi.replace(".A0(v_i[0])", wrong);
        let r = map_run(&text, &open);
        assert_eq!(r.verdict.status(), RunStatus::Different, "{wrong}");
    }
    // A defined bit that changes with the value of an undefined one: nothing is proved.
    let r = map_run(MAP, &[Fault::OpenForFree, Fault::Leak]);
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    assert_eq!(r.verdict.counts().proved, 0);
    message(&r, "EQV0036");
}

/// An encoder that lets the chosen value reach a defined bit (a seeded fault) is found before a
/// claim counts: with it, a netlist that reads 1 everywhere has the value of gold.
#[test]
fn a_choice_that_reaches_a_defined_bit_is_an_internal_error() {
    let rules = Rules::mutated(Mutation::FillInsideTheValue);
    let d = tempfile::tempdir().unwrap();
    let j = map_job(&d, MAP);
    let r = run_netlist_with_faults(&j, &checker(), &meter(), &rules, &[]);
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    let m = message(&r, "EQV0036");
    assert!(m.ends_with(": s_o"), "{m}");
}

/// The sides of [`the_choice_of_an_undefined_sum_hides_no_error`].
#[derive(Clone, Copy, PartialEq)]
enum Sums {
    Gold,
    Right,
    WrongRow,
    WrongArm,
}

/// Gold doubles a read of three words with an index of four values. The implementation has a table of the
/// doubles with a free value behind it. `picked` has another word where the index has no row.
fn sums(is: Sums) -> Model {
    let (mut b, _, _) = top();
    let i = b.input("i", 2);
    let d: Vec<SigId> = (0..3).map(|k| b.input(&format!("d{k}"), 2)).collect();
    let one = b.konst(Bits4::from_u64(2, 1));
    let is_row = |b: &mut B, k: u64| {
        let key = b.konst(Bits4::from_u64(2, k));
        b.node(Op::Eq, &[i, key], 1)
    };
    let read = |b: &mut B, rows: &[SigId], last: SigId| {
        (0..3u32)
            .zip([rows[0], rows[1], rows[2]])
            .rev()
            .fold(last, |below, (k, row)| {
                let hit = is_row(b, u64::from(k));
                b.node(MUX, &[hit, row, below], 2)
            })
    };
    let double = |b: &mut B, w: SigId| {
        let low = b.node(Op::And, &[w, one], 2);
        b.node(Op::Add, &[low, low], 2)
    };
    let sum = if is == Sums::Gold {
        let x = b.konst(Bits4::repeat(Bit4::X, 2));
        let word = read(&mut b, &d, x);
        double(&mut b, word)
    } else {
        let mut rows: Vec<SigId> = d.iter().map(|w| double(&mut b, *w)).collect();
        if is == Sums::WrongRow {
            rows[1] = one;
        }
        let last = b.node(Op::Free, &[], 2);
        read(&mut b, &rows, last)
    };
    let more = b.node(Op::Mul, &[sum, d[0]], 2);
    let outside = is_row(&mut b, 3);
    let arm = d[if is == Sums::WrongArm { 2 } else { 1 }];
    let picked = b.node(MUX, &[outside, arm, more], 2);
    for (name, s) in [("sum", sum), ("more", more), ("picked", picked)] {
        b.output(name, s);
    }
    model(vec![b.0])
}

/// Which outputs of [`sums`] are proved, and whether no run shows a difference.
fn proved_sums(imp: Sums, rules: Rules, faults: &[Fault]) -> (Vec<bool>, bool) {
    let spec = spec_after(1, ("rst", Level::High));
    let with = (faults, None, &Facts::default());
    let sides = (&sums(Sums::Gold), &sums(imp));
    let f = check_with(sides, &spec, &rules, 1, with).unwrap();
    f.files.check(&f.files.certificate, &f.proved).unwrap();
    let of: Vec<bool> = f.proved.chunks(2).map(|p| p[0] && p[1]).collect();
    (of, f.runs.is_empty())
}

/// The sum of an undefined word may be anything, and nothing behind it hides an error where gold is
/// defined. One wrong row is a difference in each output that reads it, and a wrong arm behind the sum is one
/// where the index has no row: gold is defined there again.
#[test]
fn the_choice_of_an_undefined_sum_hides_no_error() {
    for faults in [&[][..], &[Fault::OpenForFree]] {
        let of = |imp: Sums| proved_sums(imp, Rules::exact(), faults);
        assert_eq!(of(Sums::Right), (vec![true; 3], true), "{faults:?}");
        assert_eq!(of(Sums::WrongRow), (vec![false; 3], false), "{faults:?}");
        let arm = (vec![true, true, false], false);
        assert_eq!(of(Sums::WrongArm), arm, "{faults:?}");
    }
}

/// An encoder whose sums change with their undefined bits where they are defined (a seeded fault) is found
/// before a claim counts.
#[test]
#[should_panic(expected = "EQV0036")]
fn an_undefined_sum_that_reaches_a_defined_bit_is_an_internal_error() {
    let rules = Rules::mutated(Mutation::FillOnDefinedArith);
    proved_sums(Sums::Right, rules, &[]);
}

/// `p_q <= q_q` after `q_q <= x`: the netlist stores 0 in `q_q` and 1 in `p_q`. The documented
/// semantics accept that. The check reads a stored x as one value, so it does not prove it, and
/// it must not call it different either: a trace counts with the x rail in the registers only.
#[test]
fn two_readings_of_a_stored_x_are_no_difference() {
    let text = "module net_stored_x (clk_i, rst_ni, x_i, d_i, p_o);
  input clk_i, rst_ni, x_i, d_i;
  output p_o;
  wire q, x, qn, pn, xb;
  sky130_fd_sc_hd__and2b_1 g0 (.A_N(x_i), .B(d_i), .X(qn));
  sky130_fd_sc_hd__dfrtp_1 q_q_reg (.CLK(clk_i), .D(qn), .RESET_B(rst_ni), .Q(q));
  sky130_fd_sc_hd__dfrtp_1 was_x_reg (.CLK(clk_i), .D(x_i), .RESET_B(rst_ni), .Q(x));
  sky130_fd_sc_hd__or2_1 g1 (.A(q), .B(x), .X(pn));
  sky130_fd_sc_hd__dfrtp_1 p_q_reg (.CLK(clk_i), .D(pn), .RESET_B(rst_ni), .Q(p_o));
endmodule
";
    let text = text.replace(", pn, xb;", ", pn;");
    let d = tempfile::tempdir().unwrap();
    let r = run(&job(&d, "net_stored_x", &text), &[]);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Undecided,
        "{:?}",
        r.diagnostics
    );
    let m = message(&r, "EQV0033");
    assert!(m.contains("1 fails") && m.ends_with(": gold.p_q"), "{m}");
    // The plain netlist is proved.
    let plain = "module net_stored_x (clk_i, rst_ni, x_i, d_i, p_o);
  input clk_i, rst_ni, x_i, d_i;
  output p_o;
  wire q;
  sky130_fd_sc_hd__dfrtp_1 q_q_reg (.CLK(clk_i), .D(d_i), .RESET_B(rst_ni), .Q(q));
  sky130_fd_sc_hd__dfrtp_1 p_q_reg (.CLK(clk_i), .D(q), .RESET_B(rst_ni), .Q(p_o));
endmodule
";
    let d = tempfile::tempdir().unwrap();
    let r = run(&job(&d, "net_stored_x", plain), &[]);
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    let wrong = plain.replace(".D(q)", ".D(d_i)");
    let r = run(&job(&d, "net_stored_x", &wrong), &[]);
    assert_eq!(r.verdict.status(), RunStatus::Different);
}

/// An output behind a register that stores an x in every clock is never compared. Its own cone
/// has no source of x, so the report goes through the register.
#[test]
fn an_output_that_is_always_x_is_vacuous() {
    let text = "module net_always_x (clk_i, rst_ni, d_i, y_o, z_o);
  input clk_i, rst_ni, d_i;
  output y_o, z_o;
  sky130_fd_sc_hd__buf_1 b0 (.A(d_i), .X(y_o));
  sky130_fd_sc_hd__inv_1 i0 (.A(d_i), .Y(z_o));
endmodule
";
    let d = tempfile::tempdir().unwrap();
    let j = job(&d, "net_always_x", text);
    let r = run(&j, &[]);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Vacuous,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(
        status(&r),
        [("y_o", BitStatus::Vacuous), ("z_o", BitStatus::Proved)]
    );
}

/// `?:` over an unpacked array with an x condition: the check merges the arms bit by bit, which
/// is defined where the rule of the arrays is. `y_o[3:2]` is `01` in both arms.
#[test]
fn an_aggregate_conditional_is_merged_bit_by_bit() {
    let text = "module net_aggregate (c_i, d_i, a_i, b_i, y_o);
  input c_i, d_i;
  input [1:0] a_i, b_i;
  output [3:0] y_o;
  sky130_fd_sc_hd__conb_1 t0 (.HI(y_o[2]), .LO(y_o[3]));
  sky130_fd_sc_hd__mux2_1 m0 (.A0(b_i[0]), .A1(a_i[0]), .S(c_i), .X(y_o[0]));
  sky130_fd_sc_hd__mux2_1 m1 (.A0(b_i[1]), .A1(a_i[1]), .S(c_i), .X(y_o[1]));
endmodule
";
    let d = tempfile::tempdir().unwrap();
    let j = netlist_job(d.path(), "net_aggregate", text);
    let r = run_netlist(&j, &checker(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    // A wrong constant element is wrong for every condition.
    let wrong = text.replace(".HI(y_o[2]), .LO(y_o[3])", ".HI(y_o[3]), .LO(y_o[2])");
    std::fs::write(&j.netlist, &wrong).unwrap();
    assert_eq!(cones_run(&j).verdict.status(), RunStatus::Different);
}

#[test]
fn the_verdict_and_the_table_do_not_depend_on_the_threads() {
    let at = |threads: usize| {
        let d = tempfile::tempdir().unwrap();
        let mut j = map_job(&d, &MAP.replace(".A1(v_i[1])", ".A1(v_i[0])"));
        j.budget.jobs = std::num::NonZeroUsize::new(threads).unwrap();
        let r = craft_kernel::run_at(threads, || run(&j, &[])).unwrap();
        let read = |f: &str| std::fs::read(d.path().join("equiv").join(f)).unwrap();
        let mut files = Vec::new();
        for f in [
            "verdict.json",
            "points.tsv",
            "cover/cover.aig",
            "cover/run0.witness",
        ] {
            files.push(read(f));
        }
        (r.stats.counts, files)
    };
    let one = at(1);
    let host = |c: &[(String, u64)]| {
        let mut c = c.to_vec();
        c.retain(|(n, _)| !n.contains("ms"));
        c
    };
    for threads in [2, 8] {
        let n = at(threads);
        assert_eq!(n.1, one.1, "{threads} threads");
        assert_eq!(host(&n.0), host(&one.0), "{threads} threads");
    }
}

/// The report of what gold never defines rests on entries with a proved claim only. `x_q` stores an
/// x after its first value, and then `y` is defined where `q` is 1. No claim reads `q`, because
/// `y` is 1 for a two-valued `x_q`. A wrong entry of `q` must not make `y` look undefined.
#[test]
fn an_entry_without_a_claim_says_nothing_about_x() {
    let side = |gold: bool| {
        let (mut b, clk, a) = top();
        let (q, x_q) = (b.sig(1), b.sig(1));
        b.reg("q", clk, a, q);
        let y = if gold {
            let x = b.bit(Bit4::X);
            b.reg("x_q", clk, x, x_q);
            let not = b.node(Op::Not, &[x_q], 1);
            let one = b.node(Op::Or, &[x_q, not], 1);
            b.node(Op::Or, &[one, q], 1)
        } else {
            b.bit(Bit4::One)
        };
        b.output("y", y);
        b
    };
    let zero = Fault::Constant {
        gold: "q".to_owned(),
        value: false,
    };
    for faults in [&[][..], &[zero]] {
        let f = models_with(side(true), side(false), ("rst", Level::High), faults);
        assert_eq!(f.proved, [true], "{}", f.table);
        assert_eq!(f.never_defined, [false], "{faults:?}\n{}", f.table);
    }
}

/// The netlist is read again to look for a difference and for what gold never defines. Another
/// file then is refused: the result would speak about two designs.
#[test]
fn an_input_that_changes_during_the_run_is_refused() {
    let wrong = MAP.replace(".A1(v_i[1])", ".A1(v_i[0])");
    let r = map_run(&wrong, &[Fault::OtherInput]);
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    message(&r, "EQV0037");
    let d = tempfile::tempdir().unwrap();
    let text = "module net_always_x (clk_i, rst_ni, d_i, y_o, z_o);
  input clk_i, rst_ni, d_i;
  output y_o, z_o;
  sky130_fd_sc_hd__buf_1 b0 (.A(d_i), .X(y_o));
  sky130_fd_sc_hd__inv_1 i0 (.A(d_i), .Y(z_o));
endmodule
";
    let r = run(&job(&d, "net_always_x", text), &[Fault::OtherInput]);
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    message(&r, "EQV0037");
}

/// The verdicts of the cases of the frontend run. The first differences of `run_two_reads` rest on the
/// start of `r`, and the later ones do not: after a load `a_o` is `!r`, in the first netlist once
/// the reset has cleared `v` again.
#[test]
fn the_verdicts_of_the_frontend_cases() {
    use RunStatus::{Different, Equivalent, Undecided, Vacuous};
    let cases = [
        ("run_mux", common::MUX, false, Equivalent),
        ("run_mux", common::MUX_SWAPPED, false, Different),
        ("run_vac", common::VAC, false, Vacuous),
        ("ff_async", common::FF, true, Equivalent),
        ("ff_async", common::FF_FLIPPED, true, Different),
        ("run_unreset_read", common::UNRESET_READ, true, Equivalent),
        (
            "run_unreset_read",
            common::UNRESET_READ_UNPAIRED,
            true,
            Undecided,
        ),
        (
            "run_unreset_read",
            common::UNRESET_READ_COMPLEMENT,
            true,
            Undecided,
        ),
        (
            "run_unreset_read",
            common::UNRESET_READ_WRONG,
            true,
            Different,
        ),
        ("run_two_state", common::TWO_STATE, true, Different),
        ("run_two_reads", common::TWO_READS, true, Different),
        ("run_two_reads", common::TWO_READS_HALF, true, Different),
        ("run_valid_data", common::VALID_DATA, true, Equivalent),
        ("run_x_load", common::X_LOAD_5, true, Equivalent),
    ];
    let mut wrong = Vec::new();
    for (gold, text, clocked, want) in cases {
        let d = tempfile::tempdir().unwrap();
        let mut j = common::job(d.path(), gold, text);
        if clocked {
            j.clock = ClockSpec::One {
                port: "clk_i".to_owned(),
                edge: Edge::Pos,
            };
            j.resets = vec![("rst_ni".to_owned(), Level::Low)];
        }
        let r = run_frontend(&j, &checker(), &meter());
        let s = r.verdict.status();
        if text == common::UNRESET_READ_COMPLEMENT {
            // Runs show it, but another start of gold matches each: one note for a bit, and the
            // message does not say that no run gets there.
            let look = message(&r, "EQV0038");
            assert!(look.contains("but only for one start"), "{look}");
            let notes = r.diagnostics.iter();
            let notes = notes.filter(|d| d.code().as_str() == "EQV0016");
            let bits: Vec<&str> = notes.map(|d| d.message.as_str()).collect();
            let one: std::collections::BTreeSet<&str> = bits.iter().copied().collect();
            assert!(!bits.is_empty() && bits.len() == one.len(), "{bits:?}");
        }
        if s != want {
            wrong.push(format!(
                "{gold}: {s:?}, not {want:?}\n{text}\n{:?}",
                r.diagnostics
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The phases of a run are those that the commands declare.
#[test]
fn a_run_that_finds_a_difference_opens_known_phases() {
    let d = tempfile::tempdir().unwrap();
    let job = map_job(&d, &MAP.replace(".A0(v_i[0])", ".A0(lo)"));
    let (r, phases) = common::with_phase_log(|live| {
        fc_equiv::run::run_netlist_observed(&job, &checker(), &meter(), live)
    });
    assert_eq!(r.verdict.status(), RunStatus::Different);
    for p in [
        "cones",
        "cones/points",
        "cones/hunt",
        "cones/check",
        "miter",
        "replay",
    ] {
        assert!(phases.iter().any(|x| x == p), "no `{p}` in {phases:?}");
    }
}

/// A gold register that loads `s ? x : a & b` in the reset phase, and a flop that loads `a & b`. The
/// value of x reads the inputs of that step, the same ones that gold and the netlist read there.
#[test]
fn a_chosen_value_in_the_reset_phase_reads_the_inputs_of_the_step() {
    let side = |gold: bool| {
        let (mut b, clk, a) = top();
        let (c, s) = (b.input("b", 1), b.input("s", 1));
        let x = b.bit(Bit4::X);
        let both = b.node(Op::And, &[a, c], 1);
        let value = if gold {
            b.node(crate::cones_random::MUX, &[s, x, both], 1)
        } else {
            both
        };
        let q = b.sig(1);
        let d = b.node(crate::cones_random::MUX, &[RST, value, q], 1);
        let r = b.reg("q", clk, d, q);
        if gold {
            r.init = Some(Bits4::from_u64(1, 0));
        }
        b.output("y", q);
        b
    };
    let mut chosen = 0;
    for seed in 0..40 {
        let faults = [Fault::OpenForFree, Fault::AnyChoice(seed)];
        let f = models_with(side(true), side(false), ("rst", Level::High), &faults);
        assert_eq!(f.proved, [true], "{seed}: {}", f.table);
        let s = f.files.check(&f.files.certificate, &f.proved).unwrap();
        chosen += s.reset_chosen;
    }
    assert!(chosen > 20, "{chosen}");
}

/// The rows of the table of the points that are about facts, and the counts of the checker.
fn facts_of(d: &tempfile::TempDir, r: &Report) -> (String, [u64; 2]) {
    let t = std::fs::read_to_string(d.path().join("equiv/points.tsv")).unwrap();
    let rows = t.lines().filter(|l| l.starts_with("fact\t"));
    let rows = rows.flat_map(|l| [l, "\n"]).collect();
    (rows, ["cert-facts", "cert-on-facts"].map(|n| count(r, n)))
}

/// A state register with three of four values: the netlist reads the high bit where gold compares with
/// the last value. Only the states of the enum type make the two equal.
#[test]
fn a_netlist_can_rely_on_the_values_of_an_enum() {
    let d = tempfile::tempdir().unwrap();
    let r = run(&job(&d, "net_facts", common::NET_FACTS), &[]);
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
    let (rows, counts) = facts_of(&d, &r);
    assert_eq!(
        rows,
        "fact\tenum `st_e` of `s_q` bits 0..2 in `net_facts` at net_facts.sv:6:9\tholds\t\t\
         impl.s_q_reg[1] impl.s_q_reg[0]: 00 01 10\t\n"
    );
    // The register that loads the comparison and the fact itself need the fact.
    assert_eq!(counts, [1, 2]);
    // Two flops that start as 3 are no such register.
    let wrong = common::NET_FACTS.replace("dfrtp_1 \\s_q", "dfstp_1 \\s_q");
    let wrong = wrong.replace(".RESET_B(rst_ni), .Q(s_q", ".SET_B(rst_ni), .Q(s_q");
    let d = tempfile::tempdir().unwrap();
    let r = run(&job(&d, "net_facts", &wrong), &[]);
    assert_eq!(r.verdict.status(), RunStatus::Different);
}

/// Two registers of an array of enums, the first counts and the second loads it. The netlist has another
/// next value of the first for the states that the type does not have. The table that the second reads is
/// undefined there, so its fact is not needed and not in the certificate.
#[test]
fn a_fact_of_an_array_is_there_only_where_it_is_needed() {
    let d = tempfile::tempdir().unwrap();
    let r = run(&job(&d, "net_facts_arr", common::NET_FACTS_ARR), &[]);
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
    let (rows, counts) = facts_of(&d, &r);
    assert!(
        rows.contains("impl.p_q_reg[0]: 000 001 010 011 100"),
        "{rows}"
    );
    assert!(counts[0] == 1 && counts[1] > 1, "{counts:?}");
}

/// The port of an enum type gives a plain register its values. Gold is undefined for the others, so the
/// claims hold for every state and nothing rests on the fact.
#[test]
fn a_fact_that_no_claim_needs_is_not_used() {
    let d = tempfile::tempdir().unwrap();
    let r = run(&job(&d, "net_facts_port", common::NET_FACTS_PORT), &[]);
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
    assert_eq!(count(&r, "facts-candidates"), 1);
    assert_eq!(facts_of(&d, &r), (String::new(), [0, 0]));
}

/// The state is loaded from an input, so it has all four values. A netlist that needs the fact is not
/// proved, and one that does not need it is.
#[test]
fn a_false_enum_fact_proves_nothing() {
    let d = tempfile::tempdir().unwrap();
    let r = run(&job(&d, "net_facts_cast", common::NET_FACTS_CAST), &[]);
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
    assert_eq!(count(&r, "facts-candidates"), 1);
    assert_eq!(facts_of(&d, &r), (String::new(), [0, 0]));
    // An OR is the parity for 0, 1 and 2.
    let wrong = common::NET_FACTS_CAST.replace("xor2_1", "or2_1");
    let d = tempfile::tempdir().unwrap();
    let r = run(&job(&d, "net_facts_cast", &wrong), &[]);
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Different, "{:?}", r.diagnostics);
    assert_eq!((count(&r, "facts-dropped"), count(&r, "facts")), (1, 0));
    // An engine that takes the fact for true.
    let d = tempfile::tempdir().unwrap();
    let r = run(&job(&d, "net_facts_cast", &wrong), &[Fault::NoFactPoints]);
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    let m = message(&r, "EQV0006");
    assert!(m.contains("claims are not proved: fact 0"), "{m}");
}

/// The fact that the two bits of register `reg` of the top are 0, 1 or 2.
fn three_states_of(reg: u32) -> Facts {
    let bit = |bit| RegLit {
        reg,
        bit,
        inverted: false,
    };
    let fact = Fact {
        kind: FactKind::Enum,
        source: "the state".to_owned(),
        bits: vec![bit(0), bit(1)],
        allowed: [[0, 0], [1, 0], [0, 1]]
            .map(|v| {
                Bits4::new(
                    v.map(|b| if b == 1 { Bit4::One } else { Bit4::Zero })
                        .to_vec(),
                )
            })
            .to_vec(),
    };
    Facts {
        modules: vec![vec![fact]],
        ..Facts::default()
    }
}

/// `q` needs a chosen value and reads no fact, and `z` reads one and is wrong. So the certificate for `y`
/// has no fact, and the proof for `q` that was made with the fact is still in it.
#[test]
fn a_proof_beside_a_fact_that_nothing_needs_is_kept() {
    let side = |netlist: bool| {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let rst = b.input("rst", 1);
        let [a, c, e, sel] = ["a", "c", "e", "sel"].map(|n| b.input(n, 1));
        // The two sides build the product in another order, so the claim needs a step of the proof.
        let (first, last) = if netlist { ([c, e], a) } else { ([a, c], e) };
        let two = b.node(Op::And, &first, 1);
        let a = b.node(Op::And, &[two, last], 1);
        let (q, s) = (b.sig(1), b.sig(2));
        let x = b.bit(Bit4::X);
        let load = if netlist {
            a
        } else {
            b.node(MUX, &[sel, x, a], 1)
        };
        b.reg("q", clk, load, q);
        // The state goes 0, 1, 2, 0 in gold and 0, 2, 0 in the netlist, so no claim about it is proved.
        let two = |v: u8| {
            Bits4::new(
                [v & 1, v >> 1]
                    .map(|b| if b == 1 { Bit4::One } else { Bit4::Zero })
                    .to_vec(),
            )
        };
        let values = [0, 1, 2].map(|v| b.konst(two(v)));
        let [is0, is1] = [0, 1].map(|k| b.node(Op::Eq, &[s, values[k]], 1));
        let next = b.node(MUX, &[is1, values[2], values[0]], 2);
        let next = b.node(MUX, &[is0, values[1 + usize::from(netlist)], next], 2);
        b.reg("s[1:0]", clk, next, s).sync_rst = Some((rst, two(0)));
        let high = b.node(Op::Slice { lo: 1, width: 1 }, &[s], 1);
        let z = if netlist {
            b.node(Op::Not, &[high], 1)
        } else {
            b.node(Op::Eq, &[s, values[2]], 1)
        };
        b.output("y", q);
        b.output("z", z);
        model(vec![b.0])
    };
    let said = three_states_of(1);
    let spec = spec_after(1, ("rst", Level::High));
    for facts in [&Facts::default(), &said] {
        let with = (&[Fault::OpenForFree][..], None, facts);
        let f = check_with((&side(false), &side(true)), &spec, &Rules::exact(), 1, with).unwrap();
        assert_eq!(f.proved, [true, false], "{}", f.table);
        assert_eq!(f.files.certificate.facts, []);
        let s = f.files.check(&f.files.certificate, &f.proved).unwrap();
        assert_eq!((s.chosen, s.on_facts), (1, 0));
    }
}

/// Gold of the tests below: `s` goes 0, 1, 2, 0 when `on` is 1, `y` is `x` in the state 1 and a product of
/// the inputs else, and `z` says whether the state is 2. The netlist has 0 for `x` in `y`, and `z` is the high
/// bit of the state when it `needs` the fact.
fn state_and_choice(netlist: bool, needs: bool) -> B {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let rst = b.input("rst", 1);
    let [a, c, e, on] = ["a", "c", "e", "on"].map(|n| b.input(n, 1));
    let s = b.sig(2);
    let two = |v: u8| {
        let bit = |b| if b == 1 { Bit4::One } else { Bit4::Zero };
        Bits4::new([v & 1, v >> 1].map(bit).to_vec())
    };
    let values = [0, 1, 2].map(|v| b.konst(two(v)));
    let [is0, is1, is2] = [0, 1, 2].map(|k| b.node(Op::Eq, &[s, values[k]], 1));
    let next = b.node(MUX, &[is1, values[2], values[0]], 2);
    let next = b.node(MUX, &[is0, values[1], next], 2);
    let next = b.node(MUX, &[on, next, s], 2);
    b.reg("s[1:0]", clk, next, s).sync_rst = Some((rst, two(0)));
    let (first, last) = if netlist { ([c, e], a) } else { ([a, c], e) };
    let product = b.node(Op::And, &first, 1);
    let product = b.node(Op::And, &[product, last], 1);
    let x = b.bit(if netlist { Bit4::Zero } else { Bit4::X });
    let y = b.node(MUX, &[is1, x, product], 1);
    b.output("y", y);
    let high = b.node(Op::Slice { lo: 1, width: 1 }, &[s], 1);
    b.output("z", if netlist && needs { high } else { is2 });
    b
}

/// The check of [`state_and_choice`] with what the RTL says about the state. No claim fails, and those
/// that read an undefined bit are open for free values.
fn state_and_choice_run(needs: bool) -> (Found, fc_equiv::cert::checker::cones::Stats) {
    let [gold, imp] = [false, true].map(|n| model(vec![state_and_choice(n, needs).0]));
    let spec = spec_after(1, ("rst", Level::High));
    let faults = [Fault::OpenForFree, Fault::FailuresAreOpen];
    let said = three_states_of(0);
    let with = (&faults[..], None, &said);
    let f = check_with((&gold, &imp), &spec, &Rules::exact(), 1, with).unwrap();
    assert_eq!(f.proved, [true, true], "{}", f.table);
    let s = f.files.check(&f.files.certificate, &f.proved).unwrap();
    (f, s)
}

/// Every claim is open for free values and holds for chosen ones, and each reads the state. Facts would hold
/// too, but none is asked.
#[test]
fn no_fact_is_asked_when_chosen_values_are_enough() {
    let (f, s) = state_and_choice_run(false);
    assert_eq!(f.files.certificate.facts, [], "{}", f.table);
    assert_eq!((s.chosen, s.facts, s.on_facts, f.again), (1, 0, 0, 0));
}

/// `z` needs the fact and `y` a chosen value. `y` and the two bits of the state were proved in the question with
/// chosen values and read the fact too, so their proofs are made again.
#[test]
fn a_fact_that_comes_last_redoes_what_reads_it() {
    let (f, s) = state_and_choice_run(true);
    assert_eq!(f.files.certificate.facts.len(), 1, "{}", f.table);
    assert_eq!((s.chosen, s.facts, f.again), (1, 1, 3));
}

/// The bits of `q` and `t` in [`shared_low_bits`] that the netlist has in `p`.
const LOW: u32 = 14;

/// Registers that take `x y - r`: `p`, and `q` and `t` with fewer bits and with other high bits of `r`. The
/// netlist has the high bits of `q` and `t` only, and `p` for the others. `t` is there with `three`. It adds the rows of the products one
/// after the other. With `wrong` a carry of the second product into the last bit without a register
/// is 0 where 2 of its rows have it.
fn shared_low_bits(gold: bool, three: bool, wrong: bool) -> B {
    const W: u32 = 20;
    const Q: u32 = 18;
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    assert_eq!(b.input("rst", 1), RST);
    let [x, y, r] = ["x", "y", "r"].map(|n| b.input(n, W));
    let s = b.input("s", Q - LOW);
    let u = three.then(|| b.input("u", Q - LOW));
    let bits =
        |b: &mut B, of: SigId, lo: u32, width: u32| b.node(Op::Slice { lo, width }, &[of], width);
    let low = bits(&mut b, r, 0, LOW);
    let mut words = vec![("p", r, W)];
    for (name, high) in [("q", Some(s)), ("t", u)] {
        words.extend(high.map(|h| (name, b.node(Op::Concat, &[h, low], Q), Q)));
    }
    let zero = |w: u32| Some((RST, Bits4::from_u64(w, 0)));
    if gold {
        let [x1, y1] = [x, y].map(|v| bits(&mut b, v, 0, Q));
        for (name, minus, w) in words {
            let of = if w == W { [x, y] } else { [x1, y1] };
            let product = b.node(Op::Mul, &of, w);
            let d = b.node(Op::Sub, &[product, minus], w);
            let out = b.sig(w);
            b.reg(&format!("{name}[{}:0]", w - 1), clk, d, out).sync_rst = zero(w);
            b.output(name, out);
        }
        return b;
    }
    let mut p = Vec::new();
    for (name, minus, w) in words {
        // `!(!(x y) + r)` is `x y - r`: the rows first, then the complement of `r` and a 1.
        let mut sum: Vec<SigId> = (0..w).map(|_| b.bit(Bit4::Zero)).collect();
        // In another order for each word, so the products share no sum.
        let row = |i: u32| match name {
            "q" => w - 1 - i,
            "t" => i ^ 1,
            _ => i,
        };
        let rows = (0..w).map(row);
        for i in rows.chain([w]) {
            let mut carry = b.bit(if i == w { Bit4::One } else { Bit4::Zero });
            for k in i % w..w {
                let row = if i == w {
                    let l = bits(&mut b, minus, k, 1);
                    b.node(Op::Not, &[l], 1)
                } else {
                    let of = [bits(&mut b, x, k - i, 1), bits(&mut b, y, i, 1)];
                    b.node(Op::And, &of, 1)
                };
                let old = sum[k as usize];
                let half = b.node(Op::Xor, &[old, row], 1);
                sum[k as usize] = b.node(Op::Xor, &[half, carry], 1);
                let (g, t) = (
                    b.node(Op::And, &[old, row], 1),
                    b.node(Op::And, &[half, carry], 1),
                );
                carry = b.node(Op::Or, &[g, t], 1);
                if wrong && name == "q" && (i, k) == (3, LOW - 2) {
                    carry = t;
                }
            }
        }
        let from = if name == "p" { 0 } else { LOW };
        let mut out = p.get(..from as usize).unwrap_or(&[]).to_vec();
        for k in from..w {
            let q = b.sig(1);
            b.reg(&format!("{name}[{k}]"), clk, sum[k as usize], q)
                .sync_rst = zero(1);
            out.push(q);
        }
        let all: Vec<SigId> = out.iter().rev().copied().collect();
        let word = b.node(Op::Concat, &all, w);
        b.output(name, word);
        p = out;
    }
    b
}

/// The carry into the first bit of `q` that has a register is a function of the whole product below it. With
/// `t` two words have equal low bits that the netlist has in none of them.
#[test]
fn a_register_whose_low_bits_another_one_has_is_proved() {
    let run = |three: bool, wrong: bool| {
        let names = if three { &["q", "t"][..] } else { &["q"] };
        let record = names
            .iter()
            .flat_map(|q| (0..LOW).map(move |k| format!("merge {q}[{k}] p[{k}] same\n")));
        let text = format!("equiv-record 1\n{}", record.collect::<String>());
        let record = fc_equiv::search::record::parse(text.as_bytes());
        let gold = model(vec![shared_low_bits(true, three, false).0]);
        let imp = model(vec![shared_low_bits(false, three, wrong).0]);
        let none = Facts::default();
        let with = (&[Fault::Conflicts(10)][..], Some(&record), &none);
        let spec = spec_after(1, ("rst", Level::High));
        check_with((&gold, &imp), &spec, &Rules::exact(), 1, with).unwrap()
    };
    for three in [true, false] {
        let f = run(three, false);
        assert!(!f.proved.contains(&false), "{}", f.table);
        f.files.check(&f.files.certificate, &f.proved).unwrap();
    }
    // A claim that fails ends the search for the others, so this is for `q` alone.
    let f = run(false, true);
    assert_eq!(f.proved.iter().filter(|p| !**p).count(), 4, "{}", f.table);
}

/// Two registers that take data only while `on` is set, which needs one value of an input of 24 bits. No
/// sample sets it, so all flops look like the constant 0. In the netlist the two have other names.
fn seldom_on(gold: bool) -> B {
    const W: u32 = 6;
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    assert_eq!(b.input("rst", 1), RST);
    let [x, key] = [("x", W), ("key", 24)].map(|(n, w)| b.input(n, w));
    let code = b.konst(Bits4::from_u64(24, 0x5a_c3e1));
    let is_key = b.node(Op::Eq, &[key, code], 1);
    let zero = |w: u32| Some((RST, Bits4::from_u64(w, 0)));
    let on = b.sig(1);
    let set = b.node(Op::Or, &[on, is_key], 1);
    b.reg("on", clk, set, on).sync_rst = zero(1);
    // The word of a register and its bits, each a flop of its own in the netlist.
    let register = |b: &mut B| -> (SigId, Vec<SigId>) {
        if gold {
            let q = b.sig(W);
            let bit = |k| b.node(Op::Slice { lo: k, width: 1 }, &[q], 1);
            return (q, (0..W).map(bit).collect());
        }
        let bits: Vec<SigId> = (0..W).map(|_| b.sig(1)).collect();
        let all: Vec<SigId> = bits.iter().rev().copied().collect();
        (b.node(Op::Concat, &all, W), bits)
    };
    let (d, of_d) = register(&mut b);
    let (e, of_e) = register(&mut b);
    for (name, flop, word, bits) in [("d", "s", d, &of_d), ("e", "t", e, &of_e)] {
        let mut next = Vec::new();
        for (k, lo) in (0..).zip(0..W) {
            // The first register is `x` or 0. The second one keeps its value, and it reads both.
            next.push(if name == "d" {
                let of = b.node(Op::Slice { lo, width: 1 }, &[x], 1);
                b.node(Op::And, &[on, of], 1)
            } else {
                let sum = b.node(Op::Xor, &[of_d[k], of_e[(k + 1) % of_e.len()]], 1);
                let flip = b.node(Op::And, &[on, sum], 1);
                b.node(Op::Xor, &[of_e[k], flip], 1)
            });
        }
        if gold {
            next.reverse();
            let next = b.node(Op::Concat, &next, W);
            b.reg(&format!("{name}[{}:0]", W - 1), clk, next, word)
                .sync_rst = zero(W);
        } else {
            for (k, (d, q)) in next.iter().zip(bits).enumerate() {
                b.reg(&format!("{flop}{k}"), clk, *d, *q).sync_rst = zero(1);
            }
        }
        b.output(name, word);
    }
    b
}

/// A failed claim shows a state with `on` set, which the samples and the classes of the flops rule out.
#[test]
fn flops_that_move_only_after_a_rare_input_are_found() {
    let [gold, imp] = [true, false].map(|gold| model(vec![seldom_on(gold).0]));
    for seed in 1..=20 {
        let spec = spec_after(1, ("rst", Level::High));
        let none = Facts::default();
        let with = (&[][..], None, &none);
        let f = check_with((&gold, &imp), &spec, &Rules::exact(), seed, with).unwrap();
        assert!(!f.proved.contains(&false), "{seed}\n{}", f.table);
    }
}

/// Whether an entry of a queue is valid, has a larger number than the request and one of its two addresses: an OR over
/// the entries, in a register. The netlist has an address as one-sided differences, in two factors of a product. It
/// takes four products of different entries, `p1 q1 | p2 q2 | p3 q3 | p4 q4`, as the AND of the 16 ORs with one
/// factor of each. With `wrong` one product leaves a bit of its address out.
fn queue(is_gold: bool, wrong: bool) -> B {
    const ENTRIES: usize = 4;
    const ID: u32 = 4;
    const ADDRESS: u32 = 8;
    let (mut b, clk, _) = top();
    let id = b.input("id", ID);
    let asked = [0, 1].map(|r| b.input(&format!("address{r}"), ADDRESS));
    let entries: Vec<[SigId; 3]> = (0..ENTRIES)
        .map(|k| {
            let bits = [("valid", 1), ("id", ID), ("address", ADDRESS)];
            bits.map(|(n, w)| b.input(&format!("{n}_{k}"), w))
        })
        .collect();
    let all = |b: &mut B, op: Op, of: &[SigId]| {
        let word = b.node(Op::Concat, of, u32::try_from(of.len()).unwrap());
        b.node(op, &[word], 1)
    };
    let hit = if is_gold {
        let hits: Vec<SigId> = { entries.iter() }
            .map(|&[valid, own, address]| {
                let larger = b.node(Op::Gt { signed: false }, &[own, id], 1);
                let same = asked.map(|a| b.node(Op::Eq, &[address, a], 1));
                let same = b.node(Op::Or, &same, 1);
                all(&mut b, Op::RedAnd, &[valid, larger, same])
            })
            .collect();
        all(&mut b, Op::RedOr, &hits)
    } else {
        let bit = |b: &mut B, s: SigId, lo: u32| b.node(Op::Slice { lo, width: 1 }, &[s], 1);
        let mut products: Vec<[SigId; 2]> = Vec::new();
        for (k, &[valid, own, address]) in entries.iter().enumerate() {
            let mut larger = b.bit(Bit4::Zero);
            for i in 0..ID {
                let (x, y) = (bit(&mut b, own, i), bit(&mut b, id, i));
                let not_y = b.node(Op::Not, &[y], 1);
                let up = b.node(Op::And, &[x, not_y], 1);
                let keeps = b.node(Op::Or, &[x, not_y], 1);
                let keeps = b.node(Op::And, &[keeps, larger], 1);
                larger = b.node(Op::Or, &[up, keeps], 1);
            }
            for (r, &a) in asked.iter().enumerate() {
                let mut differ = [Vec::new(), Vec::new()];
                for i in (0..ADDRESS).filter(|&i| !(wrong && (k, r, i) == (2, 1, 1))) {
                    let (x, y) = (bit(&mut b, address, i), bit(&mut b, a, i));
                    for (half, [x, y]) in [[x, y], [y, x]].into_iter().enumerate() {
                        let not = b.node(Op::Not, &[y], 1);
                        let one = b.node(Op::And, &[x, not], 1);
                        differ[(half + i as usize) % 2].push(one);
                    }
                }
                let [p, q] = differ.map(|d| all(&mut b, Op::RedNor, &d));
                let p = b.node(Op::And, &[larger, p], 1);
                products.push([p, b.node(Op::And, &[valid, q], 1)]);
            }
        }
        let half = products.len() / 2;
        let mixed: Vec<[SigId; 2]> = (0..half)
            .flat_map(|k| [products[k], products[2 * half - 1 - k]])
            .collect();
        let groups: Vec<SigId> = { mixed.chunks(4) }
            .map(|of| {
                let sums: Vec<SigId> = (0..1usize << of.len())
                    .map(|row| {
                        let one = of.iter().enumerate().map(|(i, f)| f[row >> i & 1]);
                        let one: Vec<SigId> = one.collect();
                        all(&mut b, Op::RedOr, &one)
                    })
                    .collect();
                all(&mut b, Op::RedAnd, &sums)
            })
            .collect();
        all(&mut b, Op::RedOr, &groups)
    };
    let q = b.sig(1);
    b.reg("hit_q", clk, hit, q);
    b.output("y", q);
    b
}

/// No node of one grouping of the products is one of the other, so the claim is asked by its products. The gates
/// that this adds are gates of the section, and the checker accepts them without knowing where they are from.
#[test]
fn a_wide_or_in_another_grouping_has_an_accepted_certificate() {
    let few = [Fault::Conflicts(100)];
    let run = |wrong| {
        let reset = ("rst", Level::High);
        models_with(queue(true, false), queue(false, wrong), reset, &few)
    };
    let f = run(false);
    assert_eq!(f.proved, [true], "{}", f.table);
    f.files.check(&f.files.certificate, &[true]).unwrap();
    // Without the products, each of which is 0 by the solver, nothing over them follows.
    let mut cut = f.files.certificate.clone();
    for s in &mut cut.sections {
        s.steps.retain(|s| s.by != Rule::Sat || s.a != 0);
    }
    let e = f.files.check(&cut, &[true]).unwrap_err();
    assert!(matches!(e, Refusal::Proof(..)), "{e}");

    // The product with an error is a difference, and there is no proof.
    let f = run(true);
    assert_eq!(f.proved, [false], "{}", f.table);
    let row = "register\tgold.hit_q\tfails\t";
    assert!(f.table.contains(row), "{}", f.table);
    f.files.check(&f.files.certificate, &[true]).unwrap_err();
}
