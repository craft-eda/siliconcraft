//! Inout ports: the attach list that the lowering writes, and the errors for logic that reads
//! or drives an inout.

use super::*;
use std::collections::BTreeSet;

/// The black box entry of the module `module` (no parameters) for the cell `cell`.
fn bbox(module: &str, cell: &str) -> BlackBox {
    bbi(module, &[], &[], cell)
}

fn boxes() -> Vec<BlackBox> {
    vec![
        bbox("padc", "PADC"),
        bbox("drvc", "DRVC"),
        bbox("padv", "PADV"),
        bbox("adcc", "ADCC"),
    ]
}

/// The black box `padc`: input `I`, inout `PAD`. Returns its module index.
fn padc(b: &mut ExBuilder) -> u32 {
    let t1 = b.bits(1, false, false);
    let mut m = b.module("padc");
    m.input("I", t1);
    m.inout("PAD", t1);
    m.done()
}

/// The black box `drvc`: input `A`, output `Y`.
fn drvc(b: &mut ExBuilder) -> u32 {
    let t1 = b.bits(1, false, false);
    let mut m = b.module("drvc");
    m.input("A", t1);
    m.output("Y", t1);
    m.done()
}

/// The black box `padv`: input `I`, inout `PAD` of 2 bits.
fn padv(b: &mut ExBuilder) -> u32 {
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("padv");
    m.input("I", t1);
    m.inout("PAD", t2);
    m.done()
}

/// Lowers with the entries of the black boxes that the exchange has.
fn lower_boxes(ex: &Exchange) -> Result<Lowered, Vec<Diagnostic>> {
    let have: Vec<BlackBox> = boxes()
        .into_iter()
        .filter(|e| ex.modules.iter().any(|m| m.def == e.module))
        .collect();
    lower_bb(ex, &have)
}

fn ok(ex: &Exchange) -> Lowered {
    let l = lower_boxes(ex).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    l
}

fn has_line(l: &Lowered, line: &str) {
    let t = text(l);
    assert!(
        t.lines().any(|x| x.trim() == line),
        "no line `{line}` in\n{t}"
    );
}

#[test]
fn an_inout_passes_through_two_levels_to_a_black_box() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("mid");
    let x = m.input("x", t1);
    let io = m.inout("io", t1);
    let (rx, rio) = (m.refv(x), m.refv(io));
    m.inst("u", pc, &[Some(rx), Some(rio)]);
    let mid = m.done();
    let mut m = b.module("top");
    let x = m.input("x", t1);
    let pad = m.inout("pad", t1);
    let (rx, rpad) = (m.refv(x), m.refv(pad));
    m.inst("m", mid, &[Some(rx), Some(rpad)]);
    let top = m.done();
    let l = ok(&b.finish(&[top]));
    has_line(&l, "inout \"io\" : i1");
    has_line(&l, "attach \"io\" port \"io\" 0..1, pin \"u\" \"PAD\" 0..1");
    has_line(&l, "inout \"pad\" : i1");
    has_line(
        &l,
        "attach \"pad\" port \"pad\" 0..1, pin \"m\" \"io\" 0..1",
    );
    // No attach entry stands in the library module.
    assert_eq!(l.ir.inout_ports(l.tops[0]).len(), 1);
}

#[test]
fn a_black_box_output_and_a_pad_pin_on_one_net_make_one_wire_with_a_driver() {
    let mut b = ExBuilder::new();
    let (pc, dc) = (padc(&mut b), drvc(&mut b));
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let pad = m.inout("pad", t1);
    let (ra, rp) = (m.refv(a), m.refv(pad));
    m.inst("d", dc, &[Some(ra), Some(rp)]);
    let (ra, rp) = (m.refv(a), m.refv(pad));
    m.inst("p", pc, &[Some(ra), Some(rp)]);
    let top = m.done();
    let l = ok(&b.finish(&[top]));
    has_line(
        &l,
        "attach \"pad\" port \"pad\" 0..1, pin \"p\" \"PAD\" 0..1, drive \"d\" \"Y\" 0..1",
    );
}

#[test]
fn a_wire_between_two_pins_is_named_after_the_net() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let w = m.var("pad_w", VarKind::Wire, t1);
    for name in ["p0", "p1"] {
        let (ra, rw) = (m.refv(a), m.refv(w));
        m.inst(name, pc, &[Some(ra), Some(rw)]);
    }
    let top = m.done();
    let l = ok(&b.finish(&[top]));
    has_line(
        &l,
        "attach \"pad_w\" pin \"p0\" \"PAD\" 0..1, pin \"p1\" \"PAD\" 0..1",
    );
}

#[test]
fn bits_of_an_inout_that_go_to_different_pins_are_different_wires() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let pad = m.inout("pad", t2);
    let (ra, lo) = (m.refv(a), bit(&mut m, pad, 2, 0, false));
    m.inst("p0", pc, &[Some(ra), Some(lo)]);
    let (ra, hi) = (m.refv(a), bit(&mut m, pad, 2, 1, false));
    m.inst("p1", pc, &[Some(ra), Some(hi)]);
    let top = m.done();
    let l = ok(&b.finish(&[top]));
    has_line(&l, "inout \"pad\" : i2");
    has_line(
        &l,
        "attach \"pad[0]\" port \"pad\" 0..1, pin \"p0\" \"PAD\" 0..1",
    );
    has_line(
        &l,
        "attach \"pad[1]\" port \"pad\" 1..2, pin \"p1\" \"PAD\" 0..1",
    );
}

#[test]
fn a_two_bit_inout_pin_takes_two_bits_of_the_net() {
    let mut b = ExBuilder::new();
    let pv = padv(&mut b);
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let pad = m.inout("pad", t2);
    let (ra, rp) = (m.refv(a), m.refv(pad));
    m.inst("p", pv, &[Some(ra), Some(rp)]);
    let top = m.done();
    let l = ok(&b.finish(&[top]));
    has_line(
        &l,
        "attach \"pad\" port \"pad\" 0..2, pin \"p\" \"PAD\" 0..2",
    );
}

#[test]
fn an_unattached_inout_of_a_module_with_a_body_is_a_wire_of_its_own() {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut m = b.module("t");
    let a = m.input("a", t1);
    let y = m.output("y", t1);
    m.inout("io", t4);
    let (ra, ly) = (m.refv(a), m.refv(y));
    m.assign(ly, ra);
    m.done();
    let l = ok(&b.finish(&[0]));
    has_line(&l, "inout \"io\" : i4");
    has_line(&l, "attach \"io\" port \"io\" 0..4");
}

#[test]
fn an_inout_of_one_bit_with_a_declared_range_keeps_the_mark_and_a_scalar_does_not() {
    // `inout logic [0:0] pad` and `inout logic io`: the range is part of the shape of the port.
    let mut b = ExBuilder::new();
    let scalar = b.bits(1, false, true);
    let ranged = b.bits_declared(1, false, true, &[[0, 0]]);
    let mut m = b.module("t");
    let a = m.input("a", scalar);
    let y = m.output("y", scalar);
    m.inout("pad", ranged);
    m.inout("io", scalar);
    let (ra, ly) = (m.refv(a), m.refv(y));
    m.assign(ly, ra);
    m.done();
    let l = ok(&b.finish(&[0]));
    has_line(&l, "inout \"pad\" vector : i1");
    has_line(&l, "inout \"io\" : i1");
}

fn inout_logic(f: impl FnOnce(&mut ModBuilder<'_>, u32, u32, u32)) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, true);
    let mut m = b.module("t");
    let a = m.input("a", t1);
    let y = m.output("y", t1);
    let pad = m.inout("pad", t1);
    f(&mut m, a, y, pad);
    m.done();
    b.finish(&[0])
}

fn only(ex: &Exchange) -> Diagnostic {
    let e = lower_boxes(ex).unwrap_err();
    assert_eq!(e.len(), 1, "{e:#?}");
    e.into_iter().next().unwrap()
}

#[test]
fn logic_that_reads_an_inout_is_an_error() {
    let ex = inout_logic(|m, _, y, pad| {
        let (ly, rp) = (m.refv(y), m.refv(pad));
        m.assign(ly, rp);
    });
    let d = only(&ex);
    assert_eq!(d.code().as_str(), "RTL0272", "{d:#?}");
    assert_eq!(
        d.message,
        "logic reads the inout `pad`; tri-state logic on an inout is not supported"
    );
}

#[test]
fn logic_that_drives_an_inout_is_an_error() {
    let ex = inout_logic(|m, a, _, pad| {
        let (lp, ra) = (m.refv(pad), m.refv(a));
        m.assign(lp, ra);
    });
    let d = only(&ex);
    assert_eq!(d.code().as_str(), "RTL0273", "{d:#?}");
    assert_eq!(
        d.message,
        "logic drives the inout `pad`; tri-state logic on an inout is not supported"
    );
}

#[test]
fn a_z_drive_of_an_inout_is_an_error() {
    let ex = inout_logic(|m, _, _, pad| {
        let t1 = m.bits(1, false, true);
        let z = m.xconst(t1, "0", "0", "1");
        let lp = m.refv(pad);
        m.assign(lp, z);
    });
    let d = only(&ex);
    assert_eq!(d.code().as_str(), "RTL0273", "{d:#?}");
    assert!(
        d.message.contains("drives the inout `pad`"),
        "{}",
        d.message
    );
}

#[test]
fn a_tri_state_drive_by_enable_and_a_read_are_both_reported_once() {
    let ex = inout_logic(|m, a, y, pad| {
        let t1 = m.bits(1, false, true);
        let z = m.xconst(t1, "0", "0", "1");
        let (en, ra) = (m.refv(a), m.refv(a));
        let c = m.cond(en, ra, z);
        let lp = m.refv(pad);
        m.assign(lp, c);
        let (ly, rp) = (m.refv(y), m.refv(pad));
        m.assign(ly, rp);
    });
    let e = lower_boxes(&ex).unwrap_err();
    let mut codes: Vec<&str> = e.iter().map(|d| d.code().as_str()).collect();
    codes.sort_unstable();
    assert_eq!(codes, ["RTL0272", "RTL0273"], "{e:#?}");
}

#[test]
fn a_pin_connection_that_is_not_a_net_a_select_or_a_concatenation_is_an_error() {
    let mut b = ExBuilder::new();
    let pv = padv(&mut b);
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let p = m.inout("p", t2);
    let q = m.var("q", VarKind::Wire, t2);
    let (rp, rq) = (m.refv(p), m.refv(q));
    let sum = m.binary(BinOp::Add, rp, rq);
    let ra = m.refv(a);
    m.inst("u", pv, &[Some(ra), Some(sum)]);
    let top = m.done();
    let d = only(&b.finish(&[top]));
    assert_eq!(d.code().as_str(), "RTL0274", "{d:#?}");
    assert_eq!(
        d.message,
        "inout pin `PAD` of instance `u` is connected to something that is not a net, a constant select or a concatenation of them"
    );
}

#[test]
fn a_pin_on_a_concatenation_of_ports_is_cut_at_its_items() {
    let mut b = ExBuilder::new();
    let pv = padv(&mut b);
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let (p, q) = (m.inout("p", t1), m.inout("q", t1));
    let (rp, rq) = (m.refv(p), m.refv(q));
    let cat = m.expr(Expr::Concat {
        items: vec![rp, rq],
        ty: t2,
        span: span(),
    });
    let ra = m.refv(a);
    m.inst("u", pv, &[Some(ra), Some(cat)]);
    let top = m.done();
    let l = ok(&b.finish(&[top]));
    // The first item is the most significant bit of the pin.
    has_line(&l, "attach \"p\" port \"p\" 0..1, pin \"u\" \"PAD\" 1..2");
    has_line(&l, "attach \"q\" port \"q\" 0..1, pin \"u\" \"PAD\" 0..1");
}

/// The black box `adcc`: input `A`, output `Q`.
fn adcc(b: &mut ExBuilder) -> u32 {
    let t1 = b.bits(1, false, false);
    let mut m = b.module("adcc");
    m.input("A", t1);
    m.output("Q", t1);
    m.done()
}

#[test]
fn an_input_pin_of_a_black_box_on_a_pad_wire_is_a_load() {
    let mut b = ExBuilder::new();
    let (pc, ac) = (padc(&mut b), adcc(&mut b));
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let y = m.output("y", t1);
    let pad = m.inout("pad", t1);
    let (ra, rp) = (m.refv(a), m.refv(pad));
    m.inst("p", pc, &[Some(ra), Some(rp)]);
    let (rp, ry) = (m.refv(pad), m.refv(y));
    m.inst("l", ac, &[Some(rp), Some(ry)]);
    let top = m.done();
    let l = ok(&b.finish(&[top]));
    has_line(
        &l,
        "attach \"pad\" port \"pad\" 0..1, pin \"p\" \"PAD\" 0..1, load \"l\" \"A\" 0..1",
    );
}

#[test]
fn an_input_of_a_module_with_a_body_on_a_pad_wire_is_still_a_read() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("leaf");
    let x = m.input("x", t1);
    let y = m.output("y", t1);
    let (ly, rx) = (m.refv(y), m.refv(x));
    m.assign(ly, rx);
    let leaf = m.done();
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let y = m.output("y", t1);
    let pad = m.inout("pad", t1);
    let (ra, rp) = (m.refv(a), m.refv(pad));
    m.inst("p", pc, &[Some(ra), Some(rp)]);
    let (rp, ry) = (m.refv(pad), m.refv(y));
    m.inst("l", leaf, &[Some(rp), Some(ry)]);
    let top = m.done();
    let d = only(&b.finish(&[top]));
    assert_eq!(d.code().as_str(), "RTL0272", "{d:#?}");
    assert_eq!(
        d.message,
        "logic reads the inout `pad`; tri-state logic on an inout is not supported"
    );
}

#[test]
fn a_black_box_inout_port_needs_an_inout_pin() {
    // `padc` as the cell `PADI`, whose pin `PAD` is an input.
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let pad = m.inout("pad", t1);
    let (ra, rp) = (m.refv(a), m.refv(pad));
    m.inst("p", pc, &[Some(ra), Some(rp)]);
    let top = m.done();
    let e = lower_bb(&b.finish(&[top]), &[bbox("padc", "PADI")]).unwrap_err();
    let d = e
        .iter()
        .find(|d| d.code() == RTL0267)
        .unwrap_or_else(|| panic!("{e:#?}"));
    assert!(
        d.message
            .contains("the pin `PAD` of port `PAD` is not a signal inout of the cell"),
        "{}",
        d.message
    );
}

/// `helper` has an inout that its logic reads and two drivers on its output, so it fails to
/// lower. `padc` (a black box of the cell `PADC`) has `helper` in its body. `top` has `padc`,
/// and `shared` too when `direct` (a module that `top` and the body of `padc` both instantiate).
fn behind_a_black_box(direct: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("helper");
    let io = m.inout("io", t1);
    let y = m.output("y", t1);
    for _ in 0..2 {
        let (ly, rio) = (m.refv(y), m.refv(io));
        m.assign(ly, rio);
    }
    let helper = m.done();
    // The shape of the generic RAM: two drivers on one output.
    let mut m = b.module("dup");
    let a = m.input("a", t1);
    let y = m.output("y", t1);
    for _ in 0..2 {
        let (ly, ra) = (m.refv(y), m.refv(a));
        m.assign(ly, ra);
    }
    let dup = m.done();
    let mut m = b.module("shared");
    let a = m.input("a", t1);
    let y = m.output("y", t1);
    let (ly, ra) = (m.refv(y), m.refv(a));
    m.assign(ly, ra);
    let shared = m.done();
    let mut m = b.module("padc");
    m.input("I", t1);
    let pad = m.inout("PAD", t1);
    let w = m.var("w", VarKind::Wire, t1);
    let (rp, rw) = (m.refv(pad), m.refv(w));
    m.inst("h", helper, &[Some(rp), Some(rw)]);
    let i = m.refv(w);
    let o = m.var("o", VarKind::Wire, t1);
    let lo = m.refv(o);
    m.inst("s", shared, &[Some(i), Some(lo)]);
    let (i, o2) = (m.refv(w), m.var("o2", VarKind::Wire, t1));
    let lo2 = m.refv(o2);
    m.inst("d", dup, &[Some(i), Some(lo2)]);
    let pc = m.done();
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let y = m.output("y", t1);
    let pad = m.inout("pad", t1);
    let (ra, rp) = (m.refv(a), m.refv(pad));
    m.inst("p", pc, &[Some(ra), Some(rp)]);
    let (ra, ry) = (m.refv(a), m.refv(y));
    if direct {
        m.inst("s", shared, &[Some(ra), Some(ry)]);
    } else {
        m.assign(ry, ra);
    }
    let top = m.done();
    b.finish(&[top])
}

#[test]
fn modules_only_behind_a_black_box_are_not_lowered() {
    let ex = behind_a_black_box(false);
    // As written, `helper` is lowered and fails: the read of its inout.
    let e = lower_bb(&ex, &[]).unwrap_err();
    let codes: BTreeSet<&str> = e.iter().map(|d| d.code().as_str()).collect();
    assert!(codes.contains("RTL0272"), "{e:#?}");
    assert!(codes.contains("RTL0202"), "{e:#?}");
    // Behind the black box nothing of the body is part of the design.
    let l = lower_bb(&ex, &[bbox("padc", "PADC")]).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(l.diags, Vec::new());
    let t = text(&l);
    assert!(
        !t.contains("module \"helper\"")
            && !t.contains("module \"dup\"")
            && !t.contains("module \"shared\""),
        "{t}"
    );
    assert_clean(&l);
}

#[test]
fn a_module_reached_directly_and_behind_a_black_box_is_lowered() {
    let ex = behind_a_black_box(true);
    let l = lower_bb(&ex, &[bbox("padc", "PADC")]).unwrap_or_else(|d| panic!("{d:#?}"));
    let t = text(&l);
    assert!(t.contains("module \"shared\""), "{t}");
    assert!(!t.contains("module \"helper\""), "{t}");
}

// ----- review fixes -----

/// A port of the module that an inout pin is connected to is an error: the pad wire would reach
/// the logic through the port.
#[test]
fn an_input_port_net_on_an_inout_pin_is_an_error() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let i = m.input("i", t1);
    let (ri, ra) = (m.refv(i), m.refv(a));
    m.inst("u", pc, &[Some(ri), Some(ra)]);
    let top = m.done();
    let d = only(&b.finish(&[top]));
    assert_eq!(d.code().as_str(), "RTL0275", "{d:#?}");
    assert_eq!(
        d.message,
        "inout pin `PAD` of instance `u` is connected to the input port `a`"
    );
}

#[test]
fn an_output_port_net_on_an_inout_pin_is_an_error() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let i = m.input("i", t1);
    let y = m.output("y", t1);
    let (ri, ry) = (m.refv(i), m.refv(y));
    m.inst("v", pc, &[Some(ri), Some(ry)]);
    let top = m.done();
    let d = only(&b.finish(&[top]));
    assert_eq!(d.code().as_str(), "RTL0275", "{d:#?}");
    assert_eq!(
        d.message,
        "inout pin `PAD` of instance `v` is connected to the output port `y`"
    );
}

/// `n[0]` is on a pad wire, `n[1]` is not: the input pin that reads `n[1]` is a normal
/// connection to the output that drives it, not a load.
#[test]
fn an_input_pin_on_bits_that_are_on_no_wire_is_not_a_load() {
    let mut b = ExBuilder::new();
    let (pc, dc, ac) = (padc(&mut b), drvc(&mut b), adcc(&mut b));
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("top");
    let i = m.input("i", t1);
    let x = m.input("x", t1);
    let q = m.output("q", t1);
    let n = m.var("n", VarKind::Wire, t2);
    let (ri, n0) = (m.refv(i), bit(&mut m, n, 2, 0, false));
    m.inst("p", pc, &[Some(ri), Some(n0)]);
    let (rx, n1) = (m.refv(x), bit(&mut m, n, 2, 1, false));
    m.inst("d", dc, &[Some(rx), Some(n1)]);
    let (n1, rq) = (bit(&mut m, n, 2, 1, false), m.refv(q));
    m.inst("c", ac, &[Some(n1), Some(rq)]);
    let top = m.done();
    let l = ok(&b.finish(&[top]));
    let t = text(&l);
    assert!(!t.contains("load "), "{t}");
    // The input of `c` is the result of `d`.
    let d_line = t
        .lines()
        .find(|l| l.contains("\"DRVC\" \"d\""))
        .unwrap_or_else(|| panic!("{t}"));
    let id = d_line.trim().split_once(" =").unwrap().0;
    let c_line = t
        .lines()
        .find(|l| l.contains("\"ADCC\" \"c\""))
        .unwrap_or_else(|| panic!("{t}"));
    assert!(c_line.contains(&format!("({id})")), "{c_line}\n{t}");
}

/// The black box `adc2`: input `A` of 2 bits, output `Q`.
fn adc2(b: &mut ExBuilder) -> u32 {
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("adc2");
    m.input("A", t2);
    m.output("Q", t1);
    m.done()
}

/// An input pin on bits of which only some are on a wire has no one meaning: an error.
#[test]
fn an_input_pin_on_bits_that_are_partly_on_a_wire_is_an_error() {
    let mut b = ExBuilder::new();
    let (pc, a2) = (padc(&mut b), adc2(&mut b));
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("top");
    let i = m.input("i", t1);
    let q = m.output("q", t1);
    let n = m.var("n", VarKind::Wire, t2);
    let (ri, n0) = (m.refv(i), bit(&mut m, n, 2, 0, false));
    m.inst("p", pc, &[Some(ri), Some(n0)]);
    let (rn, rq) = (m.refv(n), m.refv(q));
    m.inst("c", a2, &[Some(rn), Some(rq)]);
    let top = m.done();
    let ex = b.finish(&[top]);
    let have: Vec<BlackBox> = vec![bbox("padc", "PADC"), bbox("adc2", "ADC2")];
    let e = lower_bb(&ex, &have).unwrap_err();
    let d = e
        .iter()
        .find(|d| d.code().as_str() == "RTL0274")
        .unwrap_or_else(|| panic!("{e:#?}"));
    assert_eq!(
        d.message,
        "input pin `A` of instance `c` is connected to bits of a pad wire and to bits that are on no wire"
    );
}

/// A pad wire that is the index of a write is read by the index.
#[test]
fn a_pad_wire_in_the_index_of_a_write_is_a_read() {
    let mut b = ExBuilder::new();
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("t");
    let y = m.output("y", t2);
    let pad = m.inout("pad", t1);
    let base = m.refv(y);
    let index = m.refv(pad);
    let target = m.expr(Expr::Index {
        base,
        index,
        left: 1,
        right: 0,
        elem: 1,
        ty: t1,
        span: span(),
    });
    let one = m.konst(t1, "1");
    m.assign(target, one);
    m.done();
    let d = only(&b.finish(&[0]));
    assert_eq!(d.code().as_str(), "RTL0272", "{d:#?}");
    assert_eq!(
        d.message,
        "logic reads the inout `pad`; tri-state logic on an inout is not supported"
    );
}

/// A module with a body that drives a pad wire is logic on the wire: an early error at
/// lowering, not a refusal of a later pass.
#[test]
fn an_output_of_a_module_with_a_body_on_a_pad_wire_is_an_error() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("leaf");
    let x = m.input("x", t1);
    let y = m.output("y", t1);
    let (ly, rx) = (m.refv(y), m.refv(x));
    m.assign(ly, rx);
    let leaf = m.done();
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let pad = m.inout("pad", t1);
    let (ra, rp) = (m.refv(a), m.refv(pad));
    m.inst("p", pc, &[Some(ra), Some(rp)]);
    let (ra, rp) = (m.refv(a), m.refv(pad));
    m.inst("l", leaf, &[Some(ra), Some(rp)]);
    let top = m.done();
    let d = only(&b.finish(&[top]));
    assert_eq!(d.code().as_str(), "RTL0273", "{d:#?}");
    assert_eq!(
        d.message,
        "output pin `y` of instance `l` is logic of a module with a body and drives the inout net `pad`; a pad wire is driven by the output pin of a cell"
    );
}
