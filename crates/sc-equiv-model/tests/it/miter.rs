//! Structure tests of the miter and the cover model. Searching for traces belongs to
//! `sc-equiv/tests/it/miter.rs`: this crate never uses the search.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::expect_used,
    clippy::err_expect,
    clippy::assert_is_empty,
    clippy::case_sensitive_file_extension_comparisons,
    reason = "test code: a failed unwrap is the failure, and the builders use short names"
)]
use crate::rules;

use rules::seq::{B, model};
use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::aig::Node as ANode;
use sc_equiv_model::aig::{Aig, Form, Init, Lit, Side, Trace, eval, write};
use sc_equiv_model::ir::net_inst_name;
use sc_equiv_model::ir::{
    Bit4, Bits4, CellTarget, Conn, Dir, Edge, Inst, InstTarget, Level, Model, ModuleId, Op,
    RegName, SigId,
};
use sc_equiv_model::miter::{Miter, MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;
use sc_equiv_model::verify::verify;

fn clk() -> ClockSpec {
    ClockSpec::One {
        port: "clk".to_owned(),
        edge: Edge::Pos,
    }
}

fn spec(clock: ClockSpec, resets: &[(&str, Level)]) -> MiterSpec {
    MiterSpec {
        clock,
        resets: resets.iter().map(|(n, l)| ((*n).to_owned(), *l)).collect(),
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
    }
}

fn mk(g: &Model, i: &Model, s: &MiterSpec) -> Miter {
    build(g, i, s, &Rules::exact()).unwrap_or_else(|d| panic!("{}", fmt(&d)))
}

fn fmt(d: &[Diagnostic]) -> String {
    d.iter()
        .map(|d| format!("{}: {}", d.code().as_str(), d.message))
        .collect::<Vec<_>>()
        .join("\n")
}

fn refused(r: Result<Miter, Vec<Diagnostic>>) -> Vec<(String, String)> {
    r.err()
        .expect("the miter must be refused")
        .into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect()
}

/// A combinational top `y = a & b` (a, b: `w` bits) with output `y[7:0]`-style naming when
/// `named` gives the declared output name.
fn and_top(w: u32, out: &str, op: Op) -> Model {
    let mut b = B::new("top");
    let a = b.input("a", w);
    let c = b.input("b", w);
    let y = b.node(op, &[a, c], w);
    b.output(out, y);
    model(vec![b.0])
}

/// A top with a register on `d`, output `q`, an input `rst`; gold and impl share the shape.
fn reg_top(async_rst: bool, sync_rst: bool) -> Model {
    let mut b = B::new("top");
    let c = b.input("clk", 1);
    let d = b.input("d", 2);
    let rst = b.input("rst", 1);
    let (r, q) = b.reg(c, d, 2);
    b.0.regs[r].name = RegName::parse("q[1:0]").unwrap();
    if async_rst {
        let v = b.konst(Bits4::from_u64(2, 1));
        b.0.regs[r].async_rst = Some((rst, Level::High, v));
    }
    if sync_rst {
        b.0.regs[r].sync_rst = Some((rst, Bits4::from_u64(2, 1)));
    }
    b.output("q", q);
    model(vec![b.0])
}

fn bad_names(a: &Aig) -> Vec<&str> {
    a.bads().iter().map(|(n, _)| n.as_str()).collect()
}

pub(crate) fn input_index(a: &Aig, name: &str) -> usize {
    a.inputs().position(|(n, _)| n == name).unwrap()
}

/// Evaluates `aig` on steps given as (input name -> value) lists; returns, per step, the bads.
pub(crate) fn bads_at(aig: &Aig, steps: &[&[(&str, bool)]]) -> Vec<Vec<bool>> {
    let init = aig
        .latches()
        .iter()
        .map(|l| matches!(l.init, Init::One))
        .collect();
    let rows = steps
        .iter()
        .map(|s| {
            let mut row = vec![false; aig.num_inputs()];
            for (n, v) in *s {
                row[input_index(aig, n)] = *v;
            }
            row
        })
        .collect();
    let t = Trace { init, steps: rows };
    t.check_shape(aig).unwrap();
    let ev = eval(aig, &t);
    (0..steps.len())
        .map(|s| (0..aig.bads().len()).map(|i| ev.bad_at(i, s)).collect())
        .collect()
}

#[test]
fn one_bad_per_output_bit() {
    // Two outputs of 3 and 1 bits, in port order.
    let mk_side = |op: Op| {
        let mut b = B::new("top");
        let a = b.input("a", 3);
        let c = b.input("b", 3);
        let y = b.node(op, &[a, c], 3);
        let r = b.node(Op::RedOr, &[y], 1);
        b.output("y", y);
        b.output("r", r);
        model(vec![b.0])
    };
    let m = mk(
        &mk_side(Op::And),
        &mk_side(Op::And),
        &spec(ClockSpec::None, &[]),
    );
    let refs: Vec<_> = m
        .outputs
        .iter()
        .map(|o| (o.port.as_str(), o.bit.as_str()))
        .collect();
    assert_eq!(
        refs,
        vec![("y", "y[0]"), ("y", "y[1]"), ("y", "y[2]"), ("r", "r")]
    );
    assert_eq!(bad_names(&m.model), vec!["y[0]", "y[1]", "y[2]", "r"]);
    assert_eq!(bad_names(&m.cover), vec!["y[0]", "y[1]", "y[2]", "r"]);
    // Only the bad of bit 1 fires when only the sides disagree there.
    let m2 = mk(
        &mk_side(Op::And),
        &mk_side(Op::Or),
        &spec(ClockSpec::None, &[]),
    );
    // a = 010, b = 000: and = 000, or = 010: bit 1 of y differs, and r differs.
    let got = bads_at(&m2.model, &[&[("a[1]", true)]]);
    assert_eq!(got, vec![vec![false, true, false, true]]);
}

#[test]
fn no_constraint_in_any_file() {
    let m = mk(
        &reg_top(true, false),
        &reg_top(false, true),
        &spec(clk(), &[("rst", Level::High)]),
    );
    for aig in [&m.model, &m.cover] {
        let mut text = Vec::new();
        write(aig, &mut text, Form::Ascii).unwrap();
        let text = String::from_utf8(text).unwrap();
        let header: Vec<&str> = text.lines().next().unwrap().split(' ').collect();
        // aag M I L O A B C J F: no constraint, justice or fairness.
        assert_eq!(header[0], "aag");
        let mut n: Vec<usize> = header[1..].iter().map(|x| x.parse().unwrap()).collect();
        n.resize(9, 0);
        // M I L O A B C J F: bads are B; constraints, justice and fairness are zero.
        assert_eq!((n[3], n[6], n[7], n[8]), (0, 0, 0, 0), "{header:?}");
        assert_eq!(n[5], aig.bads().len(), "{header:?}");
    }
    assert_eq!(m.model.outputs().len(), 0);
}

#[test]
fn ports_pair_by_name_and_bit_position() {
    // The declared range names the bits in reports; bit 0 is the least significant.
    let g = and_top(4, "y[3:0]", Op::And);
    let i = and_top(4, "y[3:0]", Op::And);
    let m = mk(&g, &i, &spec(ClockSpec::None, &[]));
    assert_eq!(bad_names(&m.model), vec!["y[0]", "y[1]", "y[2]", "y[3]"]);
    // Both sides read the same AIG inputs: a, then b, bit 0 first.
    let names: Vec<&str> = m.model.inputs().map(|(n, _)| n).collect();
    assert_eq!(
        names,
        vec![
            "a[0]", "a[1]", "a[2]", "a[3]", "b[0]", "b[1]", "b[2]", "b[3]"
        ]
    );
    // a = 0001, b = 0001: both sides give 0001, no bad fires.
    let got = bads_at(&m.model, &[&[("a[0]", true), ("b[0]", true)]]);
    assert_eq!(got, vec![vec![false; 4]]);
    // a = 0010, b = 0010 against impl or: bit 1 is 1 on both, bit 0 equal: still no bad; but
    // with a = 0010, b = 0000 the sides differ at bit 1 only, and the bad of bit 1 fires.
    let mo = mk(
        &g,
        &and_top(4, "y[3:0]", Op::Or),
        &spec(ClockSpec::None, &[]),
    );
    let got = bads_at(&mo.model, &[&[("a[1]", true)]]);
    assert_eq!(got, vec![vec![false, true, false, false]]);
}

/// A top with the input `input` and the output `out`, both of `w` bits: `out = !input`.
fn not_top(input: &str, out: &str, w: u32) -> Model {
    let mut b = B::new("top");
    let a = b.input(input, w);
    let y = b.node(Op::Not, &[a], w);
    b.output(out, y);
    model(vec![b.0])
}

#[test]
fn ranged_gold_port_pairs_with_the_plain_impl_port() {
    // The mapping names a packed port by its declared range, the implementation by its plain
    // name: both have the key `d`, and the labels come from gold.
    let g = not_top("d[3:0]", "y[3:0]", 4);
    let i = not_top("d", "y", 4);
    let m = mk(&g, &i, &spec(ClockSpec::None, &[]));
    let names: Vec<&str> = m.model.inputs().map(|(n, _)| n).collect();
    assert_eq!(names, vec!["d[0]", "d[1]", "d[2]", "d[3]"]);
    assert_eq!(bad_names(&m.model), vec!["y[0]", "y[1]", "y[2]", "y[3]"]);
    // The other way round pairs as well.
    mk(&i, &g, &spec(ClockSpec::None, &[]));
}

#[test]
fn ranged_gold_port_with_another_impl_width_is_eqv0324() {
    let d = refused(build(
        &not_top("d[3:0]", "y[3:0]", 4),
        &not_top("d", "y", 3),
        &spec(ClockSpec::None, &[]),
        &Rules::exact(),
    ));
    let codes: Vec<&str> = d.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(codes, vec!["EQV0324", "EQV0324"]);
    assert!(
        d[0].1
            .contains("input port `d` has 4 bits in gold and 3 in impl"),
        "{d:?}"
    );
}

#[test]
fn ascending_range_keeps_bit_0_least_significant_on_both_sides() {
    let side = |input: &str, lo: u32| {
        let mut b = B::new("top");
        let a = b.input(input, 4);
        let low = b.node(Op::Slice { lo, width: 1 }, &[a], 1);
        b.output("y", low);
        model(vec![b.0])
    };
    let g = side("asc[0:3]", 0);
    let same = mk(&g, &side("asc", 0), &spec(ClockSpec::None, &[]));
    let names: Vec<&str> = same.model.inputs().map(|(n, _)| n).collect();
    assert_eq!(names, vec!["asc[0]", "asc[1]", "asc[2]", "asc[3]"]);
    assert_eq!(
        bads_at(&same.model, &[&[("asc[0]", true)]]),
        vec![vec![false]]
    );
    // Impl reads value bit 3: with only value bit 0 set the sides differ.
    let other = mk(&g, &side("asc", 3), &spec(ClockSpec::None, &[]));
    assert_eq!(
        bads_at(&other.model, &[&[("asc[0]", true)]]),
        vec![vec![true]]
    );
}

#[test]
fn a_port_with_an_index_selector_is_not_a_range() {
    // `a[0]` names bit 0 of a vector `a`, not a range: it keeps its own key.
    let g = not_top("a[0]", "y", 1);
    let i = not_top("a", "y", 1);
    let d = refused(build(&g, &i, &spec(ClockSpec::None, &[]), &Rules::exact()));
    assert!(d.iter().all(|x| x.0 == "EQV0323"), "{d:?}");
}

#[test]
fn port_in_one_side_only_is_eqv0323() {
    let g = and_top(2, "y", Op::And);
    let mut b = B::new("top");
    let a = b.input("a", 2);
    let c = b.input("b", 2);
    let z = b.input("extra", 1);
    let y = b.node(Op::And, &[a, c], 2);
    b.output("y", y);
    b.output("z", z);
    let i = model(vec![b.0]);
    let d = refused(build(&g, &i, &spec(ClockSpec::None, &[]), &Rules::exact()));
    let codes: Vec<&str> = d.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(codes, vec!["EQV0323", "EQV0323"]);
    assert!(
        d.iter()
            .any(|x| x.1.contains("input port `extra` is in impl only")),
        "{d:?}"
    );
    assert!(
        d.iter()
            .any(|x| x.1.contains("output port `z` is in impl only")),
        "{d:?}"
    );
    let d = refused(build(&i, &g, &spec(ClockSpec::None, &[]), &Rules::exact()));
    assert!(
        d.iter()
            .any(|x| x.1.contains("input port `extra` is in gold only")),
        "{d:?}"
    );
}

#[test]
fn port_width_mismatch_is_refused() {
    let d = refused(build(
        &and_top(4, "y", Op::And),
        &and_top(3, "y", Op::And),
        &spec(ClockSpec::None, &[]),
        &Rules::exact(),
    ));
    let codes: Vec<&str> = d.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(codes, vec!["EQV0324", "EQV0324", "EQV0324"]);
    assert!(
        d[0].1.contains("`a` has 4 bits in gold and 3 in impl"),
        "{d:?}"
    );
    assert!(
        d[2].1
            .contains("output port `y` has 4 bits in gold and 3 in impl"),
        "{d:?}"
    );
}

#[test]
fn clock_port_missing_is_eqv0319() {
    let g = and_top(2, "y", Op::And);
    let d = refused(build(&g, &g, &spec(clk(), &[]), &Rules::exact()));
    assert_eq!(d.len(), 2);
    assert!(d.iter().all(|x| x.0 == "EQV0319"));
    assert!(d[0].1.starts_with("gold: "), "{d:?}");
    assert!(d[1].1.starts_with("impl: "), "{d:?}");
}

#[test]
fn reset_port_not_found_is_eqv0326() {
    let g = reg_top(false, true);
    let d = refused(build(
        &g,
        &g,
        &spec(clk(), &[("nope", Level::High)]),
        &Rules::exact(),
    ));
    assert_eq!(d.len(), 2);
    assert!(d.iter().all(|x| x.0 == "EQV0326"));
    assert!(
        d[0].1
            .contains("top module of gold has no input port `nope`"),
        "{d:?}"
    );
    // A reset with clock none, a reset that is the clock, and a wide reset.
    let c = and_top(2, "y", Op::And);
    let d = refused(build(
        &c,
        &c,
        &spec(ClockSpec::None, &[("a", Level::High)]),
        &Rules::exact(),
    ));
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].0, "EQV0329");
    assert!(d[0].1.contains("clock is `none`"), "{d:?}");
    let d = refused(build(
        &g,
        &g,
        &spec(clk(), &[("clk", Level::High)]),
        &Rules::exact(),
    ));
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].0, "EQV0330");
    assert!(d[0].1.contains("is the clock port"), "{d:?}");
    let mut b = B::new("top");
    b.input("clk", 1);
    let r = b.input("rst", 2);
    b.output("y", r);
    let w = model(vec![b.0]);
    let d = refused(build(
        &w,
        &w,
        &spec(clk(), &[("rst", Level::High)]),
        &Rules::exact(),
    ));
    assert_eq!(d[0].0, "EQV0326");
    assert!(
        d[0].1
            .contains("has 2 bits in gold, but a reset is one bit"),
        "{d:?}"
    );
}

#[test]
fn reset_named_twice_is_eqv0331() {
    let g = reg_top(false, true);
    let s = spec(clk(), &[("rst", Level::High), ("rst", Level::Low)]);
    let d = refused(build(&g, &g, &s, &Rules::exact()));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0331");
    assert!(d[0].1.contains("reset port `rst` is named twice"), "{d:?}");
}

#[test]
fn reset_active_in_step0_only() {
    // Sides: gold has a synchronous reset, impl too; the reset input is forced high in step 0.
    let m = mk(
        &reg_top(false, true),
        &reg_top(false, true),
        &spec(clk(), &[("rst", Level::High)]),
    );
    let first = m.first.unwrap();
    // `first` is a latch that starts at 1 and has next state 0.
    let l = m
        .model
        .latches()
        .iter()
        .find(|l| l.var == first.var())
        .unwrap();
    assert_eq!(
        (l.init, l.next, l.name.as_str()),
        (Init::One, Lit::FALSE, "first")
    );
    // Find the gates the reset input feeds: with the raw input at 0 the forced value is 1 in
    // step 0 and 0 in step 1; with the raw input at 1 it is 1 in both. Check through the
    // register: a sync reset loads 01 at step 1 only if the forced reset was 1 in step 0.
    // Gold and impl are the same here, so no bad fires; use impl without a reset instead.
    let none = reg_top(false, false);
    let m2 = mk(
        &reg_top(false, true),
        &none,
        &spec(clk(), &[("rst", Level::High)]),
    );
    // d = 0 always, rst raw = 0. Gold: q is x in step 0, 01 in step 1 (loaded by the forced
    // reset of step 0), 00 in step 2. Impl: q is a free initial value (0 here), then 00.
    // The q[0] bad (gold defined, differs) fires in step 1 only.
    let got = bads_at(&m2.model, &[&[], &[], &[]]);
    let q0: Vec<bool> = got.iter().map(|s| s[0]).collect();
    assert_eq!(q0, vec![false, true, false]);
    // With the raw reset held at 1 the reset stays active: q[0] differs in steps 1 and 2.
    let got = bads_at(
        &m2.model,
        &[&[("rst", true)], &[("rst", true)], &[("rst", true)]],
    );
    let q0: Vec<bool> = got.iter().map(|s| s[0]).collect();
    assert_eq!(q0, vec![false, true, true]);
    // Active low: forced to 0 in step 0.
    let mut gb = B::new("top");
    let c = gb.input("clk", 1);
    let d = gb.input("d", 2);
    let rst = gb.input("rst_n", 1);
    let nrst = gb.node(Op::Not, &[rst], 1);
    let (r, q) = gb.reg(c, d, 2);
    gb.0.regs[r].name = RegName::parse("q[1:0]").unwrap();
    gb.0.regs[r].sync_rst = Some((nrst, Bits4::from_u64(2, 1)));
    gb.output("q", q);
    let gm = model(vec![gb.0]);
    let mut ib = B::new("top");
    let c = ib.input("clk", 1);
    let d = ib.input("d", 2);
    let _rst = ib.input("rst_n", 1);
    let (r, q) = ib.reg(c, d, 2);
    ib.0.regs[r].name = RegName::parse("q[1:0]").unwrap();
    ib.output("q", q);
    let im = model(vec![ib.0]);
    let m3 = mk(&gm, &im, &spec(clk(), &[("rst_n", Level::Low)]));
    // rst_n raw = 1 (inactive): step 0 forces it to 0, so gold loads 01 at step 1; later steps
    // have rst_n = 1 and no reset.
    let got = bads_at(
        &m3.model,
        &[&[("rst_n", true)], &[("rst_n", true)], &[("rst_n", true)]],
    );
    let q0: Vec<bool> = got.iter().map(|s| s[0]).collect();
    assert_eq!(q0, vec![false, true, false]);
}

#[test]
fn cover_target_excludes_step0() {
    let m = mk(
        &reg_top(false, true),
        &reg_top(false, true),
        &spec(clk(), &[("rst", Level::High)]),
    );
    // Gold output bits are defined from step 1 (after the forced reset); in step 0 the register
    // is x and the cover bad is 0, in step 1 it is 1.
    let got = bads_at(&m.cover, &[&[], &[], &[]]);
    assert_eq!(
        got,
        vec![vec![false, false], vec![true, true], vec![true, true]]
    );
    // A combinational output is defined in step 0 too, and the target still excludes step 0.
    let mut b = B::new("top");
    let _c = b.input("clk", 1);
    let a = b.input("a", 1);
    b.output("y", a);
    let comb = model(vec![b.0]);
    let mc = mk(&comb, &comb, &spec(clk(), &[]));
    let got = bads_at(&mc.cover, &[&[], &[], &[]]);
    assert_eq!(got, vec![vec![false], vec![true], vec![true]]);
}

#[test]
fn clock_none_has_no_latch() {
    let c = and_top(2, "y", Op::And);
    let m = mk(&c, &c, &spec(ClockSpec::None, &[]));
    assert!(m.model.latches().is_empty());
    assert!(m.cover.latches().is_empty());
    assert_eq!(m.first, None);
    // The cover bad is `!gold_x`: 1 in every step, step 0 included.
    let got = bads_at(&m.cover, &[&[]]);
    assert_eq!(got, vec![vec![true, true]]);
}

fn cell_model(name: &str, cell_in_sig: impl Fn(&mut B, SigId) -> SigId, with_cell: bool) -> Model {
    cell_model_of(name, "BUF", cell_in_sig, with_cell)
}

fn cell_model_of(
    name: &str,
    cell: &str,
    cell_in_sig: impl Fn(&mut B, SigId) -> SigId,
    with_cell: bool,
) -> Model {
    let mut b = B::new("top");
    let a = b.input("a", 2);
    let o = b.sig(2);
    let fed = cell_in_sig(&mut b, a);
    if with_cell {
        b.0.insts.push(Inst {
            name: net_inst_name(name).unwrap(),
            target: InstTarget::Cell(CellTarget::new(cell)),
            conns: vec![
                Conn {
                    port: "I".to_owned(),
                    dir: Dir::In,
                    sig: fed,
                },
                Conn {
                    port: "Z".to_owned(),
                    dir: Dir::Out,
                    sig: o,
                },
            ],
        });
    }
    let y = if with_cell { o } else { a };
    b.output("y", y);
    model(vec![b.0])
}

#[test]
fn unpaired_instance_is_eqv0325() {
    let with = cell_model("u0", |_, a| a, true);
    let without = cell_model("u0", |_, a| a, false);
    let d = refused(build(
        &with,
        &without,
        &spec(ClockSpec::None, &[]),
        &Rules::exact(),
    ));
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].0, "EQV0325");
    assert!(
        d[0].1
            .contains("cell instance `u0` is in gold, impl has no instance"),
        "{d:?}"
    );
    let other = cell_model("u1", |_, a| a, true);
    let d = refused(build(
        &with,
        &other,
        &spec(ClockSpec::None, &[]),
        &Rules::exact(),
    ));
    assert_eq!(d.len(), 2);
    assert!(d.iter().all(|x| x.0 == "EQV0325"));
}

#[test]
fn cell_outputs_are_shared_and_inputs_are_bads() {
    let g = cell_model("u0", |_, a| a, true);
    // Impl feeds the cell with the inverted input.
    let i = cell_model("u0", |b, a| b.node(Op::Not, &[a], 2), true);
    let m = mk(&g, &i, &spec(ClockSpec::None, &[]));
    // y is the cell output on both sides: one shared input, so the output bits never differ.
    let names: Vec<&str> = m.model.inputs().map(|(n, _)| n).collect();
    assert_eq!(names, vec!["a[0]", "a[1]", "u0.Z[0]", "u0.Z[1]"]);
    assert_eq!(
        bad_names(&m.model),
        vec!["y[0]", "y[1]", "inst:u0.I[0]", "inst:u0.I[1]"]
    );
    assert_eq!(m.outputs[2].port, "inst:u0.I");
    assert_eq!(m.outputs[3].bit, "inst:u0.I[1]");
    // The cover model mirrors the bads one to one: the cell inputs have targets too.
    assert_eq!(bad_names(&m.cover), bad_names(&m.model));
    assert_eq!(m.cover.bads().len(), m.outputs.len());
    assert_eq!(bads_at(&m.cover, &[&[]]), vec![vec![true; 4]]);
    // Inputs a = 00: gold feeds 00, impl feeds 11: both input bads fire, outputs never.
    let got = bads_at(&m.model, &[&[("u0.Z[0]", true)]]);
    assert_eq!(got, vec![vec![false, false, true, true]]);
    // Equal inputs: none fires.
    let same = mk(&g, &g, &spec(ClockSpec::None, &[]));
    let got = bads_at(&same.model, &[&[("a[1]", true), ("u0.Z[0]", true)]]);
    assert_eq!(got, vec![vec![false; 4]]);
}

#[test]
fn same_inputs_same_bytes() {
    let build_bytes = || {
        let m = mk(
            &reg_top(true, false),
            &reg_top(false, true),
            &spec(clk(), &[("rst", Level::High)]),
        );
        let mut out = Vec::new();
        for aig in [&m.model, &m.cover] {
            write(aig, &mut out, Form::Ascii).unwrap();
            write(aig, &mut out, Form::Binary).unwrap();
        }
        out
    };
    let a = build_bytes();
    assert!(!a.is_empty());
    assert_eq!(a, build_bytes());
}

#[test]
fn name_table_has_declared_bit_names() {
    let mut imp_model = reg_top(false, true);
    imp_model.modules[0].regs[0].name = RegName::parse("r[1:0]").unwrap();
    let m = mk(
        &reg_top(false, true),
        &imp_model,
        &spec(clk(), &[("rst", Level::High)]),
    );
    let got: Vec<(usize, Side, String)> = m
        .names
        .iter()
        .map(|(l, s, n)| (l.index(), s, n.to_owned()))
        .collect();
    // Latch 0 is `first`; the register q[1:0] of gold has a value and an x latch per bit and
    // impl a value latch per bit. Only value latches are named, bit 0 first.
    let gold: Vec<&str> = got
        .iter()
        .filter(|g| g.1 == Side::Gold)
        .map(|g| g.2.as_str())
        .collect();
    let imp: Vec<&str> = got
        .iter()
        .filter(|g| g.1 == Side::Impl)
        .map(|g| g.2.as_str())
        .collect();
    assert_eq!(gold, vec!["q[0]", "q[1]"]);
    assert_eq!(imp, vec!["r[0]", "r[1]"]);
    for (l, side, name) in &got {
        let latch = &m.model.latches()[*l];
        assert!(latch.name.ends_with(']'), "{} {side:?} {name}", latch.name);
        assert!(!latch.name.ends_with(".x"));
    }
    assert!(got.iter().all(|g| g.0 != 0));
}

/// A gold register `q[1][1:0]` (one kept element of an unpacked array) gets the alias `q[k]` in
/// the name table, the name of its flops after synthesis; the bit names stay the declared ones.
#[test]
fn name_table_has_the_alias_of_one_kept_element() {
    let mut gold = reg_top(false, true);
    gold.modules[0].regs[0].name = RegName::parse("q[1][1:0]").unwrap();
    let m = mk(
        &gold,
        &reg_top(false, true),
        &spec(clk(), &[("rst", Level::High)]),
    );
    let gold_bits: Vec<(String, Option<String>)> = m
        .names
        .iter()
        .filter(|g| g.1 == Side::Gold)
        .map(|(l, _, n)| (n.to_owned(), m.names.flat(l).map(str::to_owned)))
        .collect();
    assert_eq!(
        gold_bits,
        vec![
            ("q[1][0]".to_owned(), Some("q[0]".to_owned())),
            ("q[1][1]".to_owned(), Some("q[1]".to_owned())),
        ]
    );
}

#[test]
fn rail_map_covers_every_gold_value_literal() {
    let m = mk(
        &reg_top(true, false),
        &reg_top(false, true),
        &spec(clk(), &[("rst", Level::High)]),
    );
    // The x latch of a bit is created right after its value latch. Every named gold value latch
    // maps to its x latch, in either polarity; no impl latch is a key.
    let mut gold = 0;
    for (id, side, _) in m.names.iter() {
        let v = m.model.latches()[id.index()].var;
        let x = m.model.latches().get(id.index() + 1).map_or(0, |l| l.var);
        let key = Lit::new(v, false);
        if side == Side::Gold {
            gold += 1;
            assert_eq!(m.rails.get(key), Some(Lit::new(x, false)));
            assert_eq!(m.rails.get(!key), Some(Lit::new(x, false)));
            assert!(m.model.latches()[id.index() + 1].name.ends_with(".x"));
            assert_eq!(m.model.latches()[id.index() + 1].init, Init::Zero);
        } else {
            assert_eq!(m.rails.get(key), None);
        }
    }
    assert_eq!(gold, 2);
}

#[test]
fn rail_map_has_the_x_of_every_x_signal_bit() {
    // A combinational gold node that can be x: a register output ANDed with an input. Every
    // distinct non-constant value literal with a non-constant x has an entry equal to its x.
    let mut b = B::new("top");
    let c = b.input("clk", 1);
    let d = b.input("d", 1);
    let (r, q) = b.reg(c, d, 1);
    b.0.regs[r].name = RegName::parse("q").unwrap();
    let a = b.input("a", 1);
    let y = b.node(Op::Or, &[q, a], 1);
    b.output("y", y);
    let g = model(vec![b.0]);
    let m = mk(&g, &g, &spec(clk(), &[]));
    // y = q | a: its x rail is x(q) & !a, which is not a latch; the map holds it.
    let ands = m.model.ands().count();
    assert!(ands > 0);
    assert!(
        m.rails.len() >= 2,
        "the register bit and the or node: {}",
        m.rails.len()
    );
    let bad_x = m
        .rails
        .iter()
        .any(|(v, _)| matches!(m.model.node(v.var()), Some(ANode::And(..))));
    assert!(bad_x, "a gate literal has an x rail");
}

#[test]
fn clock_none_ports_are_not_special() {
    // With clock none a port named clk is an ordinary input.
    let mut b = B::new("top");
    let c = b.input("clk", 1);
    b.output("y", c);
    let g = model(vec![b.0]);
    let m = mk(&g, &g, &spec(ClockSpec::None, &[]));
    assert_eq!(
        m.model.inputs().map(|(n, _)| n).collect::<Vec<_>>(),
        vec!["clk"]
    );
}

/// A top with one cell instance: each input pin reads a constant of its width (or x), each
/// output pin drives an output port `o<k>`.
fn cell_top(
    inst: &str,
    cell: &str,
    ins: &[(&str, u32)],
    outs: &[(&str, u32)],
    x_in: bool,
) -> Model {
    let mut b = B::new("top");
    b.input("a", 1);
    let mut conns = Vec::new();
    for (pin, w) in ins {
        let c = if x_in {
            Bits4::repeat(Bit4::X, *w)
        } else {
            Bits4::from_u64(*w, 0)
        };
        let sig = b.konst(c);
        conns.push(Conn {
            port: (*pin).to_owned(),
            dir: Dir::In,
            sig,
        });
    }
    for (k, (pin, w)) in outs.iter().enumerate() {
        let sig = b.sig(*w);
        b.output(&format!("o{k}"), sig);
        conns.push(Conn {
            port: (*pin).to_owned(),
            dir: Dir::Out,
            sig,
        });
    }
    b.0.insts.push(Inst {
        name: net_inst_name(inst).unwrap(),
        target: InstTarget::Cell(CellTarget::new(cell)),
        conns,
    });
    model(vec![b.0])
}

fn nospec() -> MiterSpec {
    spec(ClockSpec::None, &[])
}

#[test]
fn paired_instances_of_different_cells_are_eqv0327() {
    let g = cell_top("u0", "BUF", &[("I", 1)], &[("Z", 1)], false);
    let i = cell_top("u0", "INV", &[("I", 1)], &[("Z", 1)], false);
    let d = refused(build(&g, &i, &nospec(), &Rules::exact()));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0327");
    assert!(
        d[0].1
            .contains("`u0` is a `BUF` in gold and a `INV` in impl"),
        "{d:?}"
    );
    // The same cell passes.
    mk(&g, &g, &nospec());
}

#[test]
fn cell_pin_on_one_side_only_is_eqv0323() {
    let g = cell_top("u0", "BUF", &[("I", 1)], &[("Z", 1)], false);
    let i = cell_top("u0", "BUF", &[("I", 1), ("E", 1)], &[("Z", 1)], false);
    let d = refused(build(&g, &i, &nospec(), &Rules::exact()));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0323");
    assert!(
        d[0].1
            .contains("pin `E` of the cell instance `u0` is in impl only"),
        "{d:?}"
    );
    let d = refused(build(&i, &g, &nospec(), &Rules::exact()));
    assert_eq!(d.len(), 1, "{d:?}");
    assert!(
        d[0].1
            .contains("pin `E` of the cell instance `u0` is in gold only"),
        "{d:?}"
    );
}

#[test]
fn cell_pin_width_differs_is_eqv0324() {
    let g = cell_top("u0", "BUF", &[("I", 2)], &[("Z", 1)], false);
    let i = cell_top("u0", "BUF", &[("I", 3)], &[("Z", 1)], false);
    let d = refused(build(&g, &i, &nospec(), &Rules::exact()));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0324");
    assert!(
        d[0].1
            .contains("pin `I` of the cell instance `u0` has 2 bits in gold and 3 in impl"),
        "{d:?}"
    );
}

#[test]
fn cell_pin_bound_twice_is_eqv0328() {
    let g = cell_top("u0", "BUF", &[("I", 1), ("I", 1)], &[("Z", 1)], false);
    let ok = cell_top("u0", "BUF", &[("I", 1)], &[("Z", 1)], false);
    let d = refused(build(&g, &ok, &nospec(), &Rules::exact()));
    assert!(
        d.iter().any(|x| x.0 == "EQV0328"
            && x.1
                .contains("gold: the pin `I` of the cell instance `u0` is bound twice")),
        "{d:?}"
    );
}

#[test]
fn ports_whose_bit_names_agree_stay_apart() {
    // A port `a` of two bits has a bit named `a[0]`; so does the one-bit port `a[0]`. They are
    // two ports and read two inputs.
    let side = |xor: bool| {
        let mut b = B::new("top");
        let a = b.input("a", 2);
        let a0 = b.input("a[0]", 1);
        let low = b.node(Op::Slice { lo: 0, width: 1 }, &[a], 1);
        let r = if xor {
            b.node(Op::Xor, &[low, a0], 1)
        } else {
            b.konst(Bits4::from_u64(1, 0))
        };
        b.output("y", r);
        model(vec![b.0])
    };
    let m = mk(&side(true), &side(false), &nospec());
    assert_eq!(m.model.num_inputs(), 3);
    // Input 0 is bit 0 of `a`, input 2 is the port `a[0]`: setting only input 0 makes the xor 1
    // and the bad fires. Were the two one literal, the xor would be 0 and nothing would fire.
    let t = Trace {
        init: vec![],
        steps: vec![vec![true, false, false]],
    };
    t.check_shape(&m.model).unwrap();
    assert!(eval(&m.model, &t).bad_at(0, 0));
    let t = Trace {
        init: vec![],
        steps: vec![vec![true, false, true]],
    };
    assert!(!eval(&m.model, &t).bad_at(0, 0));
}

#[test]
fn cell_input_gold_x_is_excused_in_the_bad_but_not_the_cover() {
    // Gold drives its cell input with x, impl with a defined 1.
    let g = cell_top("u0", "BUF", &[("I", 1)], &[("Z", 1)], true);
    let mut ib = B::new("top");
    ib.input("a", 1);
    let one = ib.konst(Bits4::from_u64(1, 1));
    let z = ib.sig(1);
    ib.output("o0", z);
    ib.0.insts.push(Inst {
        name: net_inst_name("u0").unwrap(),
        target: InstTarget::Cell(CellTarget::new("BUF")),
        conns: vec![
            Conn {
                port: "I".to_owned(),
                dir: Dir::In,
                sig: one,
            },
            Conn {
                port: "Z".to_owned(),
                dir: Dir::Out,
                sig: z,
            },
        ],
    });
    let m = mk(&g, &model(vec![ib.0]), &nospec());
    assert_eq!(bad_names(&m.model), vec!["o0", "inst:u0.I"]);
    // The bad is excused (gold is x there); the cover target is 0 (gold is not defined).
    assert_eq!(bads_at(&m.model, &[&[]]), vec![vec![false, false]]);
    assert_eq!(bads_at(&m.cover, &[&[]]), vec![vec![true, false]]);
}

/// A top with two cell instances under one name: `first` has the pins `I` and `Z`, `second` the
/// pins `J` and `Y`.
fn twin_cells(first: &str, second: &str) -> Model {
    let mut b = B::new("top");
    let mut conns = |i: &str, o: &str| {
        let ci = b.konst(Bits4::from_u64(1, 0));
        let co = b.sig(1);
        vec![
            Conn {
                port: i.to_owned(),
                dir: Dir::In,
                sig: ci,
            },
            Conn {
                port: o.to_owned(),
                dir: Dir::Out,
                sig: co,
            },
        ]
    };
    let (c1, c2) = (conns("I", "Z"), conns("J", "Y"));
    for (cell, conns) in [(first, c1), (second, c2)] {
        b.0.insts.push(Inst {
            name: net_inst_name("u0").unwrap(),
            target: InstTarget::Cell(CellTarget::new(cell)),
            conns,
        });
    }
    model(vec![b.0])
}

#[test]
fn two_instances_with_one_name_are_eqv0332() {
    // Disjoint pins, so the pin sets could be merged into one instance by name: refused by the
    // verifier, on either side.
    let gold = twin_cells("BUF", "INV");
    let imp = twin_cells("BUF", "BUF");
    let d = refused(build(&gold, &imp, &nospec(), &Rules::exact()));
    let codes: Vec<(&str, bool)> = d
        .iter()
        .map(|x| {
            (
                x.0.as_str(),
                x.1.contains("repeats the name `u0` of instance 0"),
            )
        })
        .collect();
    assert_eq!(codes, vec![("EQV0332", true), ("EQV0332", true)], "{d:?}");
    assert!(d[0].1.starts_with("gold: "), "{d:?}");
    assert!(d[1].1.starts_with("impl: "), "{d:?}");
    // Two instances of modules under one name are refused as well.
    let sub = B::new("sub").0;
    let mut top = B::new("top").0;
    for _ in 0..2 {
        top.insts.push(Inst {
            name: net_inst_name("m").unwrap(),
            target: InstTarget::Module(ModuleId(1)),
            conns: vec![],
        });
    }
    let e = verify(&Model {
        modules: vec![top, sub],
        top: ModuleId(0),
        side_conditions: Vec::new(),
        wires: std::collections::BTreeMap::new(),
    })
    .unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "EQV0332");
    assert!(
        e[0].message
            .contains("module `top`: instance 1 repeats the name `m`"),
        "{}",
        e[0].message
    );
}

#[test]
fn a_flat_cell_name_is_the_path_of_the_instance() {
    // Gold: cell `b` inside the module instance `a`. Impl: a top cell named `a/b`, the name a
    // flat design gives it (the path joined with `/`). The parts of the name are the path.
    let cell = |b: &mut B| {
        let ci = b.konst(Bits4::from_u64(1, 0));
        let co = b.sig(1);
        vec![
            Conn {
                port: "I".to_owned(),
                dir: Dir::In,
                sig: ci,
            },
            Conn {
                port: "Z".to_owned(),
                dir: Dir::Out,
                sig: co,
            },
        ]
    };
    let mut sub = B::new("sub");
    let conns = cell(&mut sub);
    sub.0.insts.push(Inst {
        name: net_inst_name("b").unwrap(),
        target: InstTarget::Cell(CellTarget::new("BUF")),
        conns,
    });
    let mut gold = B::new("top");
    gold.0.insts.push(Inst {
        name: net_inst_name("a").unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![],
    });
    let gold = model(vec![gold.0, sub.0]);
    let mut imp = B::new("top");
    let conns = cell(&mut imp);
    imp.0.insts.push(Inst {
        name: net_inst_name("a/b").unwrap(),
        target: InstTarget::Cell(CellTarget::new("BUF")),
        conns,
    });
    let imp = model(vec![imp.0]);
    mk(&gold, &imp, &nospec());
    // A cell `b` in `a` and a top cell `a/b` on one side have one name: refused, not paired.
    let mut both = B::new("top");
    let conns = cell(&mut both);
    both.0.insts.push(Inst {
        name: net_inst_name("a/b").unwrap(),
        target: InstTarget::Cell(CellTarget::new("BUF")),
        conns,
    });
    both.0.insts.push(Inst {
        name: net_inst_name("a").unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![],
    });
    let mut sub = B::new("sub");
    let conns = cell(&mut sub);
    sub.0.insts.push(Inst {
        name: net_inst_name("b").unwrap(),
        target: InstTarget::Cell(CellTarget::new("BUF")),
        conns,
    });
    let both = model(vec![both.0, sub.0]);
    let d = refused(build(&both, &gold, &nospec(), &Rules::exact()));
    assert!(d.iter().any(|x| x.0 == "EQV0328"), "{d:?}");
    // The same structure on both sides pairs.
    mk(&gold, &gold, &nospec());
}

#[test]
fn a_module_instance_named_with_a_path_pairs_with_nested_gold_instances() {
    // Gold: cell `c` in `u2` in `u1`. Impl: cell `c` in the module instance `u1/u2`, the name
    // a flat-to-one-level netlist gives the instance. Both are the path `u1/u2/c`.
    let leaf = || {
        let mut b = B::new("leaf");
        let ci = b.konst(Bits4::from_u64(1, 0));
        let co = b.sig(1);
        b.0.insts.push(Inst {
            name: net_inst_name("c").unwrap(),
            target: InstTarget::Cell(CellTarget::new("BUF")),
            conns: vec![
                Conn {
                    port: "I".to_owned(),
                    dir: Dir::In,
                    sig: ci,
                },
                Conn {
                    port: "Z".to_owned(),
                    dir: Dir::Out,
                    sig: co,
                },
            ],
        });
        b.0
    };
    let inst = |name: &str, m: u32| Inst {
        name: net_inst_name(name).unwrap(),
        target: InstTarget::Module(ModuleId(m)),
        conns: vec![],
    };
    let mut mid = B::new("mid");
    mid.0.insts.push(inst("u2", 2));
    let mut gold = B::new("top");
    gold.0.insts.push(inst("u1", 1));
    let gold = model(vec![gold.0, mid.0, leaf()]);
    let mut imp = B::new("top");
    imp.0.insts.push(inst("u1/u2", 1));
    let imp = model(vec![imp.0, leaf()]);
    mk(&gold, &imp, &nospec());
    // The same names in another order are another path: `u2/u1` is not `u1/u2`.
    let mut crossed = B::new("top");
    crossed.0.insts.push(inst("u2/u1", 1));
    let crossed = model(vec![crossed.0, leaf()]);
    let d = refused(build(&gold, &crossed, &nospec(), &Rules::exact()));
    assert!(
        d.iter().all(|x| x.0 == "EQV0325"),
        "only unpaired instances: {d:?}"
    );
    assert!(
        d.iter().any(|x| x.1.contains("`u1/u2/c` is in gold")),
        "{d:?}"
    );
    assert!(
        d.iter().any(|x| x.1.contains("`u2/u1/c` is in impl")),
        "{d:?}"
    );
}

/// A top with two cells `r/<first>` and `r/<second>` of one library cell; the first reads the
/// constant 0, the second the constant 1.
fn two_cells(first: &str, second: &str) -> Model {
    let mut b = B::new("top");
    for (k, (name, v)) in [(first, 0), (second, 1)].into_iter().enumerate() {
        let ci = b.konst(Bits4::from_u64(1, v));
        let co = b.sig(1);
        b.output(&format!("o{k}"), co);
        b.0.insts.push(Inst {
            name: net_inst_name(&format!("r/{name}")).unwrap(),
            target: InstTarget::Cell(CellTarget::new("BUF")),
            conns: vec![
                Conn {
                    port: "I".to_owned(),
                    dir: Dir::In,
                    sig: ci,
                },
                Conn {
                    port: "Z".to_owned(),
                    dir: Dir::Out,
                    sig: co,
                },
            ],
        });
    }
    model(vec![b.0])
}

#[test]
fn crossed_cell_names_fire_the_cell_input_bads_of_both_instances() {
    let gold = two_cells("u0", "u1");
    // The same cells with their names crossed: `r/u0` reads 1 and `r/u1` reads 0.
    let crossed = two_cells("u1", "u0");
    let m = mk(&gold, &crossed, &nospec());
    let names = bad_names(&m.model);
    let at = |n: &str| {
        names
            .iter()
            .position(|x| *x == n)
            .unwrap_or_else(|| panic!("{n} {names:?}"))
    };
    let (b0, b1) = (at("inst:r/u0.I"), at("inst:r/u1.I"));
    let fired = &bads_at(&m.model, &[&[]])[0];
    assert!(fired[b0] && fired[b1], "{names:?} {fired:?}");
    // The same names never fire.
    let same = mk(&gold, &gold, &nospec());
    let fired = &bads_at(&same.model, &[&[]])[0];
    assert!(fired.iter().all(|f| !f), "{fired:?}");
}

// ---- side conditions of gold lowered to bads ----

fn named(m: &mut sc_equiv_model::ir::Module, s: SigId, n: &str) {
    m.sigs[s.index()].name = Some(sc_equiv_model::ir::DeclName::parse(n).unwrap());
}

fn side(module: u32, sig: SigId) -> sc_equiv_model::ir::SideCondition {
    sc_equiv_model::ir::SideCondition {
        module: ModuleId(module),
        sig,
        refusal: Diagnostic::new(sc_equiv_model::codes::EQV0320, "fired".to_owned()),
    }
}

fn bad_index(a: &Aig, name: &str) -> usize {
    a.bads().iter().position(|(n, _)| n == name).unwrap()
}

/// A top with a clock, a reset `rst`, an input `a` and a register `q <= a`; with `x`, the
/// signal `s = rst ? 1'bx : 1'b0` exists and is side condition 0. Returns the model and `s`.
fn reset_phase_x(x: bool) -> Model {
    let mut b = B::new("top");
    let c = b.input("clk", 1);
    let rst = b.input("rst", 1);
    let a = b.input("a", 1);
    let s = if x {
        let xc = b.konst(Bits4::new(vec![Bit4::X]));
        let z = b.konst(Bits4::from_u64(1, 0));
        let s = b.node(
            Op::Mux {
                form: sc_equiv_model::ir::SelectForm::If,
            },
            &[rst, xc, z],
            1,
        );
        named(&mut b.0, s, "s");
        Some(s)
    } else {
        None
    };
    let (_, q) = b.reg(c, a, 1);
    b.output("y", q);
    let mut m = model(vec![b.0]);
    if let Some(s) = s {
        m.side_conditions.push(side(0, s));
    }
    m
}

#[test]
fn a_side_condition_bad_holds_in_the_reset_phase_without_a_mask() {
    let gold = reset_phase_x(true);
    let imp = reset_phase_x(false);
    let s = spec(clk(), &[("rst", Level::High)]);
    let m = mk(&gold, &imp, &s);
    let k = bad_index(&m.model, "side:s");
    assert_eq!(m.side_conditions.len(), 1);
    assert_eq!(m.side_conditions[0].bad, k);
    assert_eq!(m.side_conditions[0].label, "side:s");
    // The reset is held active in step 0, so the x reaches `s` there; after the phase the
    // input is free and 0.
    let r = bads_at(
        &m.model,
        &[&[("a", false)], &[("a", false), ("rst", false)]],
    );
    assert!(r[0][k], "x in the reset phase must raise the bad");
    assert!(!r[1][k]);
    // The output bad keeps the phase mask and no target is added to the cover model.
    assert_eq!(m.cover.bads().len(), m.outputs.len());
    assert_eq!(m.model.bads().len(), m.outputs.len() + 1);
    assert!(
        m.outputs
            .iter()
            .all(|o| o.kind == sc_equiv_model::miter::BadKind::Output)
    );
}

/// A top that instantiates `leaf` three times; `leaf` has `s = p ? 1'bx : 1'b0` (side condition 0).
/// `u1` reads the input `a`, the others a constant 0.
fn three_instances(x: bool) -> Model {
    let mut leaf = B::new("leaf");
    let p = leaf.input("p", 1);
    let xc = leaf.konst(Bits4::new(vec![Bit4::X]));
    let z = leaf.konst(Bits4::from_u64(1, 0));
    let s = leaf.node(
        Op::Mux {
            form: sc_equiv_model::ir::SelectForm::If,
        },
        &[p, xc, z],
        1,
    );
    named(&mut leaf.0, s, "s");
    leaf.output("o", s);
    let mut top = B::new("top");
    let a = top.input("a", 1);
    let zero = top.konst(Bits4::from_u64(1, 0));
    let mut outs = vec![];
    for (name, src) in [("u0", zero), ("u1", a), ("u2", zero)] {
        let o = top.sig(1);
        top.0.insts.push(Inst {
            name: net_inst_name(name).unwrap(),
            target: InstTarget::Module(ModuleId(1)),
            conns: vec![
                Conn {
                    port: "p".to_owned(),
                    dir: Dir::In,
                    sig: src,
                },
                Conn {
                    port: "o".to_owned(),
                    dir: Dir::Out,
                    sig: o,
                },
            ],
        });
        outs.push(o);
    }
    let y = top.node(Op::Or, &[outs[0], outs[1]], 1);
    let y = top.node(Op::Or, &[y, outs[2]], 1);
    top.output("y", y);
    let mut m = model(vec![top.0, leaf.0]);
    if x {
        m.side_conditions.push(side(1, SigId(3)));
    }
    m
}

#[test]
fn a_side_condition_gets_one_bad_per_instance_and_only_the_reached_one_fires() {
    let gold = three_instances(true);
    let imp = three_instances(false);
    let m = mk(&gold, &imp, &nospec());
    let labels: Vec<&str> = m.side_conditions.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, ["side:u0.s", "side:u1.s", "side:u2.s"]);
    assert_eq!(
        m.side_conditions
            .iter()
            .map(|o| o.instance.as_str())
            .collect::<Vec<_>>(),
        ["u0/", "u1/", "u2/"]
    );
    let at: Vec<usize> = labels.iter().map(|l| bad_index(&m.model, l)).collect();
    // The input `a` reaches only the second instance.
    let r = bads_at(&m.model, &[&[("a", true)]]);
    let fired: Vec<bool> = at.iter().map(|&k| r[0][k]).collect();
    assert_eq!(fired, [false, true, false]);
    let r = bads_at(&m.model, &[&[("a", false)]]);
    assert!(at.iter().all(|&k| !r[0][k]));
}

#[test]
fn side_condition_bads_come_last_and_change_nothing_else() {
    let with = mk(&three_instances(true), &three_instances(false), &nospec());
    let without = {
        let mut g = three_instances(true);
        g.side_conditions.clear();
        mk(&g, &three_instances(false), &nospec())
    };
    assert!(without.side_conditions.is_empty());
    assert_eq!(without.model.bads().len(), without.outputs.len());
    // The bads of the outputs keep their places and the cover model is the same bytes.
    let names = |m: &Miter| {
        bad_names(&m.model)
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&with)[..without.outputs.len()], names(&without)[..]);
    assert_eq!(with.outputs, without.outputs);
    let bytes = |a: &Aig| {
        let mut v = Vec::new();
        write(a, &mut v, Form::Ascii).unwrap();
        v
    };
    assert_eq!(bytes(&with.cover), bytes(&without.cover));
}

#[test]
fn an_implementation_with_side_conditions_is_refused() {
    // Nothing lowers the side conditions of impl, so a silent drop would be unsound.
    let mut imp = three_instances(false);
    imp.side_conditions.push(side(1, SigId(3)));
    let d = refused(build(
        &three_instances(true),
        &imp,
        &nospec(),
        &Rules::exact(),
    ));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0320");
    assert!(
        d[0].1.contains("implementation has side conditions"),
        "{d:?}"
    );
}

#[test]
fn a_side_condition_naming_a_signal_the_model_does_not_have_is_refused() {
    let mut gold = three_instances(true);
    gold.side_conditions[0].sig = SigId(99);
    let d = refused(build(
        &gold,
        &three_instances(false),
        &nospec(),
        &Rules::exact(),
    ));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0320");
    assert!(d[0].1.contains("side condition 0"), "{d:?}");
}

/// A top with an input `a` and a side condition on it: a plain value 1 fires the bad, as an x
/// does.
fn plain_condition(with: bool) -> Model {
    let mut b = B::new("top");
    let a = b.input("a", 1);
    named(&mut b.0, a, "a");
    b.output("y", a);
    let mut m = model(vec![b.0]);
    if with {
        m.side_conditions.push(side(0, a));
    }
    m
}

#[test]
fn a_side_condition_fires_on_a_value_one() {
    let m = mk(&plain_condition(true), &plain_condition(false), &nospec());
    assert_eq!(m.side_conditions.len(), 1);
    let k = m.side_conditions[0].bad;
    let r = bads_at(&m.model, &[&[("a", true)], &[("a", false)]]);
    assert!(r[0][k], "a signal that is 1 fires the side condition");
    assert!(!r[1][k], "a signal that is 0 does not");
}
