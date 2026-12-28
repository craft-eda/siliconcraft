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
    // The notes of pad ports (`RTL0279`) come with the errors.
    let e: Vec<Diagnostic> = lower_boxes(ex)
        .unwrap_err()
        .into_iter()
        .filter(|d| d.code().as_str() != "RTL0279")
        .collect();
    assert_eq!(e.len(), 1, "{e:#?}");
    e.into_iter().next().unwrap()
}

#[test]
fn logic_that_reads_an_inout_is_an_error() {
    let ex = inout_logic(|m, a, y, pad| {
        // An assignment of a bare net is a connection; the read has logic.
        let (ly, rp, ra) = (m.refv(y), m.refv(pad), m.refv(a));
        let both = m.binary(BinOp::And, rp, ra);
        m.assign(ly, both);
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
        let (lp, r1, r2) = (m.refv(pad), m.refv(a), m.refv(a));
        let both = m.binary(BinOp::And, r1, r2);
        m.assign(lp, both);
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
        let (ly, rp, ra) = (m.refv(y), m.refv(pad), m.refv(a));
        let both = m.binary(BinOp::And, rp, ra);
        m.assign(ly, both);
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
        let (ly, r1, r2) = (m.refv(y), m.refv(io), m.refv(io));
        let both = m.binary(BinOp::And, r1, r2);
        m.assign(ly, both);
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

/// The note `RTL0279` of the diagnostics of `l`, one per port, sorted.
fn pad_notes(l: &Lowered) -> Vec<String> {
    let mut v: Vec<String> = l
        .diags
        .iter()
        .inspect(|d| assert_eq!(d.code().as_str(), "RTL0279", "{d:#?}"))
        .map(|d| d.message.clone())
        .collect();
    v.sort();
    v
}

/// A port with a direction on an inout pin is a pad port: an inout port of the Word module, a
/// member of the attach list, with one note.
#[test]
fn an_input_port_net_on_an_inout_pin_is_an_inout_port() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let i = m.input("i", t1);
    let (ri, ra) = (m.refv(i), m.refv(a));
    m.inst("u", pc, &[Some(ri), Some(ra)]);
    let top = m.done();
    let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_clean(&l);
    has_line(&l, "inout \"a\" : i1");
    has_line(&l, "attach \"a\" port \"a\" 0..1, pin \"u\" \"PAD\" 0..1");
    assert_eq!(
        pad_notes(&l),
        vec![
            "port `a` of module `top` is declared input and is on a pad wire (an `inout` pin); it is lowered as an `inout` port"
        ]
    );
    // The port is no input op: only `i` is.
    let t = text(&l);
    assert!(!t.contains("input \"a\""), "{t}");
}

#[test]
fn an_output_port_net_on_an_inout_pin_is_an_inout_port() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let i = m.input("i", t1);
    let y = m.output("y", t1);
    let (ri, ry) = (m.refv(i), m.refv(y));
    m.inst("v", pc, &[Some(ri), Some(ry)]);
    let top = m.done();
    let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_clean(&l);
    has_line(&l, "inout \"y\" : i1");
    has_line(&l, "attach \"y\" port \"y\" 0..1, pin \"v\" \"PAD\" 0..1");
    assert_eq!(
        pad_notes(&l),
        vec![
            "port `y` of module `top` is declared output and is on a pad wire (an `inout` pin); it is lowered as an `inout` port"
        ]
    );
    let t = text(&l);
    assert!(!t.contains("output \"y\""), "{t}");
}

/// A pad port is still a pad wire: logic that reads it is `RTL0272`, logic that drives it
/// `RTL0273`.
#[test]
fn logic_that_reads_or_drives_a_pad_port_is_an_error() {
    let build = |read: bool| {
        let mut b = ExBuilder::new();
        let pc = padc(&mut b);
        let t1 = b.bits(1, false, false);
        let mut m = b.module("top");
        let a = m.input("a", t1);
        let i = m.input("i", t1);
        let y = m.output("y", t1);
        let (ri, ra) = (m.refv(i), m.refv(a));
        m.inst("u", pc, &[Some(ri), Some(ra)]);
        if read {
            let (ly, ra, ri) = (m.refv(y), m.refv(a), m.refv(i));
            let both = m.binary(BinOp::And, ra, ri);
            m.assign(ly, both);
        } else {
            let (la, r1, r2) = (m.refv(a), m.refv(i), m.refv(i));
            let both = m.binary(BinOp::And, r1, r2);
            m.assign(la, both);
            let (ly, ri) = (m.refv(y), m.refv(i));
            m.assign(ly, ri);
        }
        let top = m.done();
        b.finish(&[top])
    };
    let d = only(&build(true));
    assert_eq!(d.code().as_str(), "RTL0272", "{d:#?}");
    assert_eq!(
        d.message,
        "logic reads the inout `a`; tri-state logic on an inout is not supported"
    );
    let d = only(&build(false));
    assert_eq!(d.code().as_str(), "RTL0273", "{d:#?}");
    assert_eq!(
        d.message,
        "logic drives the inout `a`; tri-state logic on an inout is not supported"
    );
}

/// The wrapper's `input pad` is on a black-box inout pin; the top's input is on the wrapper's
/// pad port, which the top sees as an inout pin: both are pad ports.
#[test]
fn a_pad_port_makes_the_port_that_it_is_connected_to_a_pad_port() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("wrap");
    let pad = m.input("pad", t1);
    let ie = m.input("ie", t1);
    let (rie, rpad) = (m.refv(ie), m.refv(pad));
    m.inst("u_pad", pc, &[Some(rie), Some(rpad)]);
    let wrap = m.done();
    let mut m = b.module("top");
    let tck = m.input("jtag_TCK", t1);
    let en = m.input("en", t1);
    let (ren, rtck) = (m.refv(en), m.refv(tck));
    m.inst("w", wrap, &[Some(rtck), Some(ren)]);
    let top = m.done();
    let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_clean(&l);
    has_line(&l, "inout \"pad\" : i1");
    has_line(
        &l,
        "attach \"pad\" port \"pad\" 0..1, pin \"u_pad\" \"PAD\" 0..1",
    );
    has_line(&l, "inout \"jtag_TCK\" : i1");
    has_line(
        &l,
        "attach \"jtag_TCK\" port \"jtag_TCK\" 0..1, pin \"w\" \"pad\" 0..1",
    );
    assert_eq!(l.ir.inout_ports(l.tops[0]).len(), 1);
    assert_eq!(
        pad_notes(&l),
        vec![
            "port `jtag_TCK` of module `top` is declared input and is on a pad wire (an `inout` pin); it is lowered as an `inout` port",
            "port `pad` of module `wrap` is declared input and is on a pad wire (an `inout` pin); it is lowered as an `inout` port",
        ]
    );
}

/// A port of two bits with only one bit on a pad pin is not split: `RTL0280`.
#[test]
fn a_port_that_is_on_a_pad_wire_in_some_bits_only_is_an_error() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("top");
    let a = m.input("a", t2);
    let i = m.input("i", t1);
    let (ri, a0) = (m.refv(i), bit(&mut m, a, 2, 0, false));
    m.inst("u", pc, &[Some(ri), Some(a0)]);
    let top = m.done();
    let d = only(&b.finish(&[top]));
    assert_eq!(d.code().as_str(), "RTL0280", "{d:#?}");
    assert_eq!(
        d.message,
        "the input port `a` is on a pad wire in only some of its bits; a port with a direction is a pad port whole"
    );
}

/// The wrapper `wrap` with `input a`, `input pad` (on the `PAD` pin of a pad cell) and
/// `input b`, in that order.
fn wrap_between_inputs(b: &mut ExBuilder) -> u32 {
    let pc = padc(b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("wrap");
    let a = m.input("a", t1);
    let pad = m.input("pad", t1);
    let _b = m.input("b", t1);
    let (ra, rpad) = (m.refv(a), m.refv(pad));
    m.inst("u_pad", pc, &[Some(ra), Some(rpad)]);
    m.done()
}

/// A pad port between two ordinary inputs: operand `i` of the `inst` op stays input port `i`
/// of the callee that is not an inout, so the operands are `a` and `b`.
#[test]
fn a_pad_port_between_two_inputs_leaves_the_operands_of_the_instance_in_port_order() {
    let mut b = ExBuilder::new();
    let wrap = wrap_between_inputs(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let x = m.input("x", t1);
    let pad = m.input("pad", t1);
    let y = m.input("y", t1);
    let (rx, rpad, ry) = (m.refv(x), m.refv(pad), m.refv(y));
    m.inst("w", wrap, &[Some(rx), Some(rpad), Some(ry)]);
    let top = m.done();
    let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_clean(&l);
    let t = text(&l);
    let ins = |n: &str| {
        t.lines()
            .find(|l| {
                l.trim().starts_with(&format!("%{n} = input"))
                    || l.contains(&format!("input \"{n}\""))
            })
            .unwrap_or_else(|| panic!("no input {n}\n{t}"))
            .trim()
            .split_once(" =")
            .unwrap()
            .0
            .to_owned()
    };
    let (vx, vy) = (ins("x"), ins("y"));
    let line = t
        .lines()
        .find(|l| l.contains("\"w\""))
        .unwrap_or_else(|| panic!("{t}"));
    let ops = line
        .split_once('(')
        .and_then(|(_, r)| r.split_once(')'))
        .unwrap()
        .0;
    let ops: Vec<&str> = ops.split(',').map(str::trim).collect();
    assert_eq!(ops, vec![vx.as_str(), vy.as_str()], "{line}\n{t}");
    has_line(&l, "inout \"pad\" : i1");
    has_line(
        &l,
        "attach \"pad\" port \"pad\" 0..1, pin \"w\" \"pad\" 0..1",
    );
}

/// A constant on the pin of a callee's pad port: the error says that the port is a pad port.
#[test]
fn a_constant_on_a_pad_port_of_a_callee_says_it_is_a_pad_port() {
    let mut b = ExBuilder::new();
    let wrap = wrap_between_inputs(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let x = m.input("x", t1);
    let k = m.konst(t1, "1");
    let (rx, ry) = (m.refv(x), m.refv(x));
    m.inst("w", wrap, &[Some(rx), Some(k), Some(ry)]);
    let top = m.done();
    let d = only(&b.finish(&[top]));
    assert_eq!(d.code().as_str(), "RTL0274", "{d:#?}");
    assert_eq!(
        d.message,
        "inout pin `pad` (a pad port, declared input) of instance `w` is connected to something that is not a net, a constant select or a concatenation of them"
    );
}

/// The `init` of an input port is the value of an open port, no driver: it does not make a
/// pad port driven.
#[test]
fn the_default_of_an_input_pad_port_is_no_driver() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let i = m.input("i", t1);
    let k = m.konst(t1, "0");
    m.set_init(a, k);
    let (ri, ra) = (m.refv(i), m.refv(a));
    m.inst("u", pc, &[Some(ri), Some(ra)]);
    let top = m.done();
    let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_clean(&l);
    has_line(&l, "attach \"a\" port \"a\" 0..1, pin \"u\" \"PAD\" 0..1");
}

/// A pad port with several leaves names its declared direction.
#[test]
fn a_pad_port_of_an_unpacked_type_names_its_declared_direction() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let arr = b.array(t1, 1, 0);
    let mut m = b.module("top");
    let a = m.input("a", arr);
    let i = m.input("i", t1);
    let (ri, ra) = (m.refv(i), m.refv(a));
    m.inst("u", pc, &[Some(ri), Some(ra)]);
    let top = m.done();
    let e = lower_boxes(&b.finish(&[top])).unwrap_err();
    let d = e
        .iter()
        .find(|d| d.code().as_str() == "RTL0274")
        .unwrap_or_else(|| panic!("{e:#?}"));
    assert_eq!(
        d.message,
        "the inout port `a` (declared input, on a pad wire) has 2 leaves; an inout port is one packed vector"
    );
}

/// The pin is connected by an indexed part select (`pads[0 +: 1]`) or a field (`io.tck`), not
/// by a bare reference: the port is still a pad port.
#[test]
fn a_part_or_a_member_of_a_port_on_a_pin_makes_it_a_pad_port() {
    for member in [false, true] {
        let mut b = ExBuilder::new();
        let pc = padc(&mut b);
        let t1 = b.bits(1, false, false);
        let mut m = b.module("top");
        let a = m.input("a", t1);
        let i = m.input("i", t1);
        let base = m.refv(a);
        let sel = if member {
            m.expr(Expr::Member {
                base,
                lo: 0,
                width: 1,
                ty: t1,
                span: span(),
            })
        } else {
            let start = m.konst(t1, "0");
            m.expr(Expr::Part {
                base,
                start,
                width: 1,
                dir: crate::exchange::model::PartDir::Up,
                left: 0,
                right: 0,
                elem: 1,
                ty: t1,
                span: span(),
            })
        };
        let ri = m.refv(i);
        m.inst("u", pc, &[Some(ri), Some(sel)]);
        let top = m.done();
        let l =
            lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("member {member}: {d:#?}"));
        assert_clean(&l);
        has_line(&l, "inout \"a\" : i1");
        has_line(&l, "attach \"a\" port \"a\" 0..1, pin \"u\" \"PAD\" 0..1");
        assert_eq!(pad_notes(&l).len(), 1, "member {member}");
    }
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

/// A top with the wires `p1` and `p0`, each on the `PAD` pin of a `padc`, and a port of two bits
/// `y` of direction `dir`. Returns the module builder and `(i, y, p1, p0)`.
fn two_pads(b: &mut ExBuilder, dir: bool) -> (ModBuilder<'_>, u32, u32, u32, u32) {
    let pc = padc(b);
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("top");
    let i = m.input("i", t1);
    let y = if dir {
        m.output("y", t2)
    } else {
        m.input("y", t2)
    };
    let (p1, p0) = (
        m.var("p1", VarKind::Wire, t1),
        m.var("p0", VarKind::Wire, t1),
    );
    for (n, p) in [("c1", p1), ("c0", p0)] {
        let (ri, rp) = (m.refv(i), m.refv(p));
        m.inst(n, pc, &[Some(ri), Some(rp)]);
    }
    (m, i, y, p1, p0)
}

/// The generated `ChipTop` shape: `output [1:0] y; assign y = {p1, p0};` with `p1` and `p0` on
/// the pins of two pad cells. `y` is an `inout` port on both pins; the notes name it.
#[test]
fn an_assignment_of_pad_wires_to_an_output_port_joins_the_wires() {
    let mut b = ExBuilder::new();
    let t2 = b.bits(2, false, false);
    let (mut m, _i, y, p1, p0) = two_pads(&mut b, true);
    let (ly, r1, r0) = (m.refv(y), m.refv(p1), m.refv(p0));
    let cat = m.expr(Expr::Concat {
        items: vec![r1, r0],
        ty: t2,
        span: span(),
    });
    m.assign(ly, cat);
    let top = m.done();
    let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_clean(&l);
    has_line(&l, "inout \"y\" : i2");
    has_line(
        &l,
        "attach \"y[0]\" port \"y\" 0..1, pin \"c0\" \"PAD\" 0..1",
    );
    has_line(
        &l,
        "attach \"y[1]\" port \"y\" 1..2, pin \"c1\" \"PAD\" 0..1",
    );
    assert_eq!(
        pad_notes(&l),
        vec![
            "port `y` of module `top` is declared output and is on a pad wire (an `inout` pin); it is lowered as an `inout` port"
        ]
    );
}

/// The input direction: `input x; wire p; assign p = x;`, `p` on a pad pin.
#[test]
fn an_assignment_of_an_input_port_to_a_pad_wire_makes_it_a_pad_port() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let x = m.input("x", t1);
    let i = m.input("i", t1);
    let p = m.var("p", VarKind::Wire, t1);
    let (lp, rx) = (m.refv(p), m.refv(x));
    m.assign(lp, rx);
    let (ri, rp) = (m.refv(i), m.refv(p));
    m.inst("u", pc, &[Some(ri), Some(rp)]);
    let top = m.done();
    let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_clean(&l);
    has_line(&l, "inout \"x\" : i1");
    has_line(&l, "attach \"x\" port \"x\" 0..1, pin \"u\" \"PAD\" 0..1");
    assert_eq!(pad_notes(&l).len(), 1);
}

/// Chains of assignments, the pad wire reached last or first: `assign a = b; assign y = a;`
/// with the assignments in either order, and a declaration assignment.
#[test]
fn a_chain_of_assignments_reaches_the_pad_wire_in_any_order() {
    for order in 0..3 {
        let mut b = ExBuilder::new();
        let pc = padc(&mut b);
        let t1 = b.bits(1, false, false);
        let mut m = b.module("top");
        let i = m.input("i", t1);
        let y = m.output("y", t1);
        let (a, p) = (m.var("a", VarKind::Wire, t1), m.var("p", VarKind::Wire, t1));
        let (ri, rp) = (m.refv(i), m.refv(p));
        m.inst("u", pc, &[Some(ri), Some(rp)]);
        match order {
            0 => {
                let (la, rp) = (m.refv(a), m.refv(p));
                m.assign(la, rp);
                let (ly, ra) = (m.refv(y), m.refv(a));
                m.assign(ly, ra);
            }
            1 => {
                let (ly, ra) = (m.refv(y), m.refv(a));
                m.assign(ly, ra);
                let (la, rp) = (m.refv(a), m.refv(p));
                m.assign(la, rp);
            }
            _ => {
                let rp = m.refv(p);
                m.set_init(a, rp);
                let (ly, ra) = (m.refv(y), m.refv(a));
                m.assign(ly, ra);
            }
        }
        let top = m.done();
        let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("order {order}: {d:#?}"));
        assert_clean(&l);
        has_line(&l, "inout \"y\" : i1");
        has_line(&l, "attach \"y\" port \"y\" 0..1, pin \"u\" \"PAD\" 0..1");
    }
}

/// An assignment with logic on a pad wire is still logic.
#[test]
fn an_assignment_with_logic_on_a_pad_wire_stays_an_error() {
    let mut b = ExBuilder::new();
    let t2 = b.bits(2, false, false);
    let (mut m, _i, y, p1, p0) = two_pads(&mut b, true);
    let (r1, r0) = (m.refv(p1), m.refv(p0));
    let cat = m.expr(Expr::Concat {
        items: vec![r1, r0],
        ty: t2,
        span: span(),
    });
    let ones = m.konst(t2, "3");
    let anded = m.binary(BinOp::And, cat, ones);
    let ly = m.refv(y);
    m.assign(ly, anded);
    let top = m.done();
    let e = lower_boxes(&b.finish(&[top])).unwrap_err();
    let reads: Vec<&Diagnostic> = e
        .iter()
        .filter(|d| d.code().as_str() == "RTL0272")
        .collect();
    assert_eq!(reads.len(), 2, "{e:#?}");
    let mut names: Vec<&str> = reads.iter().map(|d| d.message.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "logic reads the inout `p0`; tri-state logic on an inout is not supported",
            "logic reads the inout `p1`; tri-state logic on an inout is not supported"
        ]
    );
    assert!(e.iter().all(|d| d.code().as_str() != "RTL0282"), "{e:#?}");
}

/// Sides of different widths, or a side with bits on a pad wire and bits on none, are `RTL0282`.
#[test]
fn an_assignment_that_is_no_bit_by_bit_connection_of_pad_wires_is_an_error() {
    // y[1:0] = p0: widths differ.
    let mut b = ExBuilder::new();
    let (mut m, _i, y, _p1, p0) = two_pads(&mut b, true);
    let (ly, r0) = (m.refv(y), m.refv(p0));
    m.assign(ly, r0);
    let top = m.done();
    let d = only(&b.finish(&[top]));
    assert_eq!(d.code().as_str(), "RTL0282", "{d:#?}");
    assert_eq!(
        d.message,
        "the assignment to `y` from `p0` joins 2 bits to 1 bit and some bits are on a pad wire; a connection of pad wires has the same width on both sides"
    );
    // y = {p1, a}: `a` is on no pad wire.
    let mut b = ExBuilder::new();
    let t2 = b.bits(2, false, false);
    let t1 = b.bits(1, false, false);
    let (mut m, _i, y, p1, _p0) = two_pads(&mut b, true);
    let a = m.var("a", VarKind::Wire, t1);
    let (ly, r1, ra) = (m.refv(y), m.refv(p1), m.refv(a));
    let cat = m.expr(Expr::Concat {
        items: vec![r1, ra],
        ty: t2,
        span: span(),
    });
    m.assign(ly, cat);
    let top = m.done();
    let e = lower_boxes(&b.finish(&[top])).unwrap_err();
    let d = e
        .iter()
        .find(|d| d.code().as_str() == "RTL0282")
        .unwrap_or_else(|| panic!("{e:#?}"));
    assert_eq!(
        d.message,
        "the assignment to `y` from `p1` joins bits of a pad wire to bits that are on no pad wire; a connection of pad wires is on pad wires only"
    );
}

/// The errors of `ex` that are no note, as (code, message), sorted.
fn errors(ex: &Exchange) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = lower_boxes(ex)
        .unwrap_err()
        .into_iter()
        .filter(|d| d.code().as_str() != "RTL0279")
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect();
    v.sort();
    v
}

/// A declaration assignment is a connection too, and has the same errors.
#[test]
fn a_declaration_assignment_of_pad_wires_of_other_width_is_an_error() {
    let mut b = ExBuilder::new();
    let (t2, t1) = (b.bits(2, false, false), b.bits(1, false, false));
    let (mut m, _i, _y, _p1, p0) = two_pads(&mut b, true);
    let w = m.var("w", VarKind::Wire, t2);
    let r0 = m.refv(p0);
    m.set_init(w, r0);
    let _ = t1;
    let top = m.done();
    let e = errors(&b.finish(&[top]));
    assert_eq!(
        e,
        [(
            "RTL0282".to_owned(),
            "the declaration assignment to `w` from `p0` joins 2 bits to 1 bit and some bits are on a pad wire; a connection of pad wires has the same width on both sides".to_owned()
        )]
    );
}

/// A pad wire with two pad cells on two nets, and 1-bit ports.
fn pads_p_and_q(b: &mut ExBuilder) -> (ModBuilder<'_>, u32, u32, u32, u32) {
    let pc = padc(b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let i = m.input("i", t1);
    let y = m.output("y", t1);
    let (p, q) = (m.var("p", VarKind::Wire, t1), m.var("q", VarKind::Wire, t1));
    for (n, v) in [("cp", p), ("cq", q)] {
        let (ri, rv) = (m.refv(i), m.refv(v));
        m.inst(n, pc, &[Some(ri), Some(rv)]);
    }
    (m, i, y, p, q)
}

/// A connection is directional: its left side has one driver. Two connections, a declaration
/// assignment and a connection, and a cell output and a connection on one net are `RTL0202`.
#[test]
fn the_target_of_a_connection_has_one_driver() {
    // `assign y = p; assign y = q;`
    let mut b = ExBuilder::new();
    let (mut m, _i, y, p, q) = pads_p_and_q(&mut b);
    for v in [p, q] {
        let (ly, rv) = (m.refv(y), m.refv(v));
        m.assign(ly, rv);
    }
    let top = m.done();
    let e = errors(&b.finish(&[top]));
    assert!(
        e.iter().any(|(c, m)| c == "RTL0202"
            && m == "bit 0 of `y` has more than one driver: the assignment to `y` from `p` joins pad wires, and another source drives it"),
        "{e:#?}"
    );
    // `output y = p; assign y = x;`
    let mut b = ExBuilder::new();
    let (mut m, i, y, p, _q) = pads_p_and_q(&mut b);
    let rp = m.refv(p);
    m.set_init(y, rp);
    let (ly, ri) = (m.refv(y), m.refv(i));
    m.assign(ly, ri);
    let top = m.done();
    let e = errors(&b.finish(&[top]));
    assert!(e.iter().any(|(c, _)| c == "RTL0202"), "{e:#?}");
    // `assign q = p;` and the output of a cell on `q`.
    let mut b = ExBuilder::new();
    let dc = drvc(&mut b);
    let t1 = b.bits(1, false, false);
    let pc = padc(&mut b);
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let (p, q) = (m.var("p", VarKind::Wire, t1), m.var("q", VarKind::Wire, t1));
    let (ra, rp) = (m.refv(a), m.refv(p));
    m.inst("cp", pc, &[Some(ra), Some(rp)]);
    let (ra, rq) = (m.refv(a), m.refv(q));
    m.inst("d", dc, &[Some(ra), Some(rq)]);
    let (lq, rp) = (m.refv(q), m.refv(p));
    m.assign(lq, rp);
    let top = m.done();
    let e = errors(&b.finish(&[top]));
    assert!(
        e.iter()
            .any(|(c, m)| c == "RTL0202" && m.contains("bit 0 of `q`")),
        "{e:#?}"
    );
}

/// An assignment between the wires of two pad cells shorts two pads: `RTL0283`.
#[test]
fn an_assignment_between_two_pad_wires_is_an_error() {
    let mut b = ExBuilder::new();
    let (mut m, _i, _y, p, q) = pads_p_and_q(&mut b);
    let (lq, rp) = (m.refv(q), m.refv(p));
    m.assign(lq, rp);
    let top = m.done();
    let e = errors(&b.finish(&[top]));
    assert_eq!(
        e,
        [(
            "RTL0283".to_owned(),
            "the assignment to `q` from `p` joins two wires that each have an `inout` pin of an instance; a connection of pad wires may not short two pads".to_owned()
        )]
    );
}

/// The wire of a net that is no port is named after the net that has the pin, whatever the
/// order of the declarations.
#[test]
fn a_wire_with_no_port_is_named_after_the_net_with_the_pin() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let i = m.input("i", t1);
    let a = m.var("a", VarKind::Wire, t1);
    let p = m.var("p", VarKind::Wire, t1);
    let (ri, rp) = (m.refv(i), m.refv(p));
    m.inst("u", pc, &[Some(ri), Some(rp)]);
    let (la, rp) = (m.refv(a), m.refv(p));
    m.assign(la, rp);
    let top = m.done();
    let l = ok(&b.finish(&[top]));
    has_line(&l, "attach \"p\" pin \"u\" \"PAD\" 0..1");
}

/// The pad port of a callee that its body reaches through an assignment is an `inout` pin of
/// its caller, so the port of the caller is a pad port too.
#[test]
fn a_pad_port_through_an_assignment_in_a_callee_is_an_inout_pin_of_the_caller() {
    let mut b = ExBuilder::new();
    let pc = padc(&mut b);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("wrap");
    let pad = m.input("pad", t1);
    let ie = m.input("ie", t1);
    let w = m.var("w", VarKind::Wire, t1);
    let (lw, rpad) = (m.refv(w), m.refv(pad));
    m.assign(lw, rpad);
    let (rie, rw) = (m.refv(ie), m.refv(w));
    m.inst("u_pad", pc, &[Some(rie), Some(rw)]);
    let wrap = m.done();
    let mut m = b.module("top");
    let tck = m.input("tck", t1);
    let en = m.input("en", t1);
    let (ren, rtck) = (m.refv(en), m.refv(tck));
    m.inst("w", wrap, &[Some(rtck), Some(ren)]);
    let top = m.done();
    let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_clean(&l);
    has_line(
        &l,
        "attach \"pad\" port \"pad\" 0..1, pin \"u_pad\" \"PAD\" 0..1",
    );
    has_line(
        &l,
        "attach \"tck\" port \"tck\" 0..1, pin \"w\" \"pad\" 0..1",
    );
    assert_eq!(pad_notes(&l).len(), 2);
}

/// A constant select that is no bit of its net is dropped by the left side and reads x on the
/// right: such an assignment is not a connection, and the pad wire in it is read by logic.
#[test]
fn an_assignment_with_an_invalid_select_is_no_connection() {
    let mut b = ExBuilder::new();
    let (t2, t4) = (b.bits(2, false, false), b.bits(4, false, false));
    let (mut m, _i, y, _p1, p0) = two_pads(&mut b, true);
    let w = m.var("w", VarKind::Wire, t4);
    let lhs = {
        let (ry, w5) = (bit(&mut m, y, 2, 0, false), bit(&mut m, w, 4, 5, false));
        m.expr(Expr::Concat {
            items: vec![ry, w5],
            ty: t2,
            span: span(),
        })
    };
    let rhs = {
        let (w6, rp) = (bit(&mut m, w, 4, 6, false), m.refv(p0));
        m.expr(Expr::Concat {
            items: vec![w6, rp],
            ty: t2,
            span: span(),
        })
    };
    m.assign(lhs, rhs);
    let top = m.done();
    let e = errors(&b.finish(&[top]));
    assert!(
        e.iter().any(|(c, m)| c == "RTL0272" && m.contains("`p0`")),
        "{e:#?}"
    );
    assert!(e.iter().all(|(c, _)| c != "RTL0282"), "{e:#?}");
}

/// `assign y = p;` and a pin on `y` give the same attach list, also for a bus.
#[test]
fn an_assignment_and_a_direct_connection_give_the_same_attach_list() {
    let lines = |assign: bool| {
        let mut b = ExBuilder::new();
        let pv = padv(&mut b);
        let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
        let mut m = b.module("top");
        let i = m.input("i", t1);
        let y = m.output("y", t2);
        let ri = m.refv(i);
        if assign {
            let p = m.var("p", VarKind::Wire, t2);
            let rp = m.refv(p);
            m.inst("u", pv, &[Some(ri), Some(rp)]);
            let (ly, rp) = (m.refv(y), m.refv(p));
            m.assign(ly, rp);
        } else {
            let ry = m.refv(y);
            m.inst("u", pv, &[Some(ri), Some(ry)]);
        }
        let top = m.done();
        let l = lower_boxes(&b.finish(&[top])).unwrap_or_else(|d| panic!("{d:#?}"));
        text(&l)
            .lines()
            .filter(|l| l.trim().starts_with("attach") || l.trim().starts_with("inout \"y\""))
            .map(|l| l.trim().to_owned())
            .collect::<Vec<_>>()
    };
    let (a, d) = (lines(true), lines(false));
    assert_eq!(a, d);
    assert_eq!(
        a,
        [
            "inout \"y\" : i2",
            "attach \"y\" port \"y\" 0..2, pin \"u\" \"PAD\" 0..2"
        ]
    );
}
