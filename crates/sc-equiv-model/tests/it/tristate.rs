//! Tests of three-state drivers: the drive of a net, the resolution of several drivers
//! (IEEE 1800-2023 6.6.1, Table 6-2), the refusal of a z in logic (IEEE 1364.1-2002 5.5) and the
//! two bads of a port that either side can leave undriven. Values are read by running the AIG.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::assert_is_empty,
    clippy::similar_names,
    clippy::case_sensitive_file_extension_comparisons,
    reason = "test code: a failed unwrap is the failure, and the builders use short names"
)]
use crate::rules;

use std::collections::BTreeMap;

use rules::seq::{B, model};
use sc_equiv_model::aig::{Aig, AigBuilder, Init, Trace, eval};
use sc_equiv_model::blast::{self, Encoding, Refusal, XLit};
use sc_equiv_model::ir::net_inst_name;
use sc_equiv_model::ir::{
    Base, Bit4, Bits4, CellTarget, Conn, Dir, Inst, InstTarget, Model, Module, Op, SelectForm,
    SigId,
};
use sc_equiv_model::miter::{MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;

/// What one bit shows: its value, whether it is x, and whether it is driven (`None`: no drive).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Seen {
    v: bool,
    x: bool,
    driven: Option<bool>,
    unknown_drive: bool,
}

/// Blasts `m` in the dual encoding with the inputs of its ports as AIG inputs, runs one step on
/// `values` (port name, value) and reads the bits of `out`.
fn run(m: &Module, values: &[(&str, u64)], out: SigId) -> Result<Vec<Seen>, Refusal> {
    let mut aig = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    let mut names = Vec::new();
    for p in m.ports.iter().filter(|p| p.dir == Dir::In) {
        let w = m.sigs[p.sig.index()].width;
        let bits = (0..w)
            .map(|i| {
                names.push((p.name.to_string(), i));
                XLit::defined(aig.input(format!("{}[{i}]", p.name)))
            })
            .collect();
        inputs.insert(p.sig, bits);
    }
    let (b, _) = blast::comb_with_z(
        m,
        Encoding::Dual,
        &Rules::exact(),
        &mut aig,
        &inputs,
        &BTreeMap::new(),
    )?;
    let bits = b.sigs[&out].clone();
    let drives = b.drives.get(&out).cloned();
    for (i, x) in bits.iter().enumerate() {
        aig.bad(format!("v{i}"), x.v);
        aig.bad(format!("x{i}"), x.x);
        if let Some(d) = &drives {
            aig.bad(format!("dv{i}"), d[i].v);
            aig.bad(format!("dx{i}"), d[i].x);
        }
    }
    let aig = aig.finish().unwrap();
    let row = names
        .iter()
        .map(|(n, i)| values.iter().any(|(k, v)| k == n && v >> i & 1 == 1))
        .collect();
    let ev = eval(
        &aig,
        &Trace {
            init: vec![],
            steps: vec![row],
        },
    );
    let mut k = 0;
    let mut next = || {
        k += 1;
        ev.bad_at(k - 1, 0)
    };
    Ok((0..bits.len())
        .map(|_| {
            let (v, x) = (next(), next());
            let mut unknown_drive = false;
            let driven = drives.as_ref().map(|_| {
                let (dv, dx) = (next(), next());
                assert!(!(dv && dx), "driven and unknown at once");
                unknown_drive = dx;
                dv
            });
            Seen {
                v,
                x,
                driven,
                unknown_drive,
            }
        })
        .collect())
}

fn val(s: &[Seen]) -> u64 {
    s.iter()
        .enumerate()
        .fold(0, |a, (i, b)| a | u64::from(b.v) << i)
}

/// `n` three-state drivers (inputs `e<k>` and `d<k>`, 4 bits) resolved onto one net `y`.
fn bus(n: usize) -> (Module, SigId) {
    let mut b = B::new("top");
    let mut nets = Vec::new();
    for k in 0..n {
        let e = b.input(&format!("e{k}"), 1);
        let d = b.input(&format!("d{k}"), 4);
        nets.push(b.node(Op::Tristate { en: e, d }, &[], 4));
    }
    let y = if n == 1 {
        nets[0]
    } else {
        b.node(Op::Resolve, &nets, 4)
    };
    b.output("y", y);
    (b.0, y)
}

#[test]
fn single_driver_enabled_value() {
    let (m, y) = bus(1);
    let on = run(&m, &[("e0", 1), ("d0", 0xa)], y).unwrap();
    assert_eq!(val(&on), 0xa);
    assert!(on.iter().all(|b| !b.x && b.driven == Some(true)));
    let off = run(&m, &[("e0", 0), ("d0", 0xa)], y).unwrap();
    assert!(off.iter().all(|b| b.driven == Some(false)));
}

#[test]
fn two_drivers_conflict_is_x_6_6_1() {
    // Table 6-2: both driven with different values give x; the same value gives the value;
    // one driven gives its value; none gives not driven.
    let (m, y) = bus(2);
    let r = |e0, e1, d0, d1| run(&m, &[("e0", e0), ("e1", e1), ("d0", d0), ("d1", d1)], y).unwrap();
    // d0 = 0b1010, d1 = 0b0110: bits 0 and 1 agree, bits 2 and 3 differ.
    let both = r(1, 1, 0b1010, 0b0110);
    assert_eq!(
        both.iter().map(|b| b.x).collect::<Vec<_>>(),
        vec![false, false, true, true]
    );
    assert_eq!(val(&both) & 0b11, 0b10);
    assert!(both.iter().all(|b| b.driven == Some(true)));
    let one = r(1, 0, 0b1010, 0b0110);
    assert_eq!(val(&one), 0b1010);
    assert!(one.iter().all(|b| !b.x && b.driven == Some(true)));
    let other = r(0, 1, 0b1010, 0b0110);
    assert_eq!(val(&other), 0b0110);
    // None driven: not driven, and the value is x (an undriven net reads x, not z).
    let none = r(0, 0, 0b1010, 0b0110);
    assert!(none.iter().all(|b| b.driven == Some(false) && b.x));
}

#[test]
fn no_driver_is_z_reads_x_in_operator() {
    // An operator that reads a net a three-state driver drives is refused (EQV0311), also
    // through a resolution, a slice and a concatenation.
    for shape in 0..4 {
        let (m, y) = bus(if shape == 1 { 2 } else { 1 });
        let mut b = B(m);
        let src = match shape {
            2 => b.node(Op::Slice { lo: 0, width: 2 }, &[y], 2),
            3 => b.node(Op::Concat, &[y, y], 8),
            _ => y,
        };
        let w = b.0.sigs[src.index()].width;
        let n = b.node(Op::Not, &[src], w);
        b.output("n", n);
        let r = run(&b.0, &[], n).unwrap_err();
        assert!(
            matches!(r, Refusal::ZOperand { .. }),
            "shape {shape}: {r:?}"
        );
        assert_eq!(r.diagnostic("top").unwrap().code().as_str(), "EQV0311");
    }
}

#[test]
fn z_passes_net_copy_and_port() {
    // A full slice, a concatenation and an extension keep the drive of the net.
    let (m, y) = bus(1);
    let mut b = B(m);
    let copy = b.node(Op::Slice { lo: 0, width: 4 }, &[y], 4);
    let cat = b.node(Op::Concat, &[y, y], 8);
    let ext = b.node(
        Op::Ext {
            signed: false,
            width: 6,
        },
        &[y],
        6,
    );
    for (sig, w) in [(copy, 4usize), (cat, 8), (ext, 6)] {
        let off = run(&b.0, &[("e0", 0), ("d0", 3)], sig).unwrap();
        assert_eq!(off.len(), w);
        let driven: Vec<_> = off.iter().map(|s| s.driven.unwrap()).collect();
        // The bits of the net are not driven; the zero fill of the extension is.
        let want: Vec<_> = (0..w).map(|i| sig == ext && i >= 4).collect();
        assert_eq!(driven, want);
    }
}

#[test]
fn continuous_variable_copy_keeps_drive() {
    // A port that copies a net is compared with the net's drive: the miter has the enable bad
    // for it, and it does not fire against an impl with the same enable.
    let side = || {
        let (m, y) = bus(1);
        let mut b = B(m);
        let copy = b.node(Op::Slice { lo: 0, width: 4 }, &[y], 4);
        b.output("rd", copy);
        model(vec![b.0])
    };
    let m = build(&side(), &side(), &none(), &Rules::exact()).unwrap();
    let names = bad_names(&m.model);
    assert!(names.contains(&"rd[2].en".to_owned()), "{names:?}");
    assert!(fired(&m.model, &[]).is_empty());
}

#[test]
fn undriven_output_is_x_not_z() {
    // All drivers off: not driven, and the value is x.
    let (m, y) = bus(2);
    let none = run(&m, &[], y).unwrap();
    assert!(none.iter().all(|b| b.x && b.driven == Some(false)));
}

fn none() -> MiterSpec {
    MiterSpec {
        clock: ClockSpec::None,
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    }
}

fn bad_names(a: &Aig) -> Vec<String> {
    a.bads().iter().map(|(n, _)| n.clone()).collect()
}

/// The names of the bads that fire in step 0 with the inputs in `set` at 1.
fn fired(a: &Aig, set: &[(&str, bool)]) -> Vec<String> {
    let init = a
        .latches()
        .iter()
        .map(|l| matches!(l.init, Init::One))
        .collect();
    let row = a
        .inputs()
        .map(|(n, _)| set.iter().any(|(k, v)| *k == n && *v))
        .collect();
    let ev = eval(
        a,
        &Trace {
            init,
            steps: vec![row],
        },
    );
    a.bads()
        .iter()
        .enumerate()
        .filter(|(i, _)| ev.bad_at(*i, 0))
        .map(|(_, (n, _))| n.clone())
        .collect()
}

/// A top with `y = tristate(e, d)` (2 bits) used in the given way.
fn imp_side(shape: &str) -> Model {
    let mut b = B::new("top");
    let e = b.input("e", 1);
    let d = b.input("d", 2);
    let t = b.node(Op::Tristate { en: e, d }, &[], 2);
    match shape {
        "direct" => b.output("y", t),
        "concat" => {
            let c = b.node(Op::Concat, &[t, t], 4);
            let s = b.node(Op::Slice { lo: 1, width: 2 }, &[c], 2);
            b.output("y", s);
        }
        "inverted" => {
            let ne = b.node(Op::Not, &[e], 1);
            let t2 = b.node(Op::Tristate { en: ne, d }, &[], 2);
            b.output("y", t2);
        }
        _ => b.output("y", d),
    }
    model(vec![b.0])
}

#[test]
fn impl_enable_through_concat_and_slice() {
    // Gold is the plain driver; impl reads it through a concatenation and a slice. The enable
    // is the driver's enable on both sides, so the enable bad never fires.
    let m = build(
        &imp_side("direct"),
        &imp_side("concat"),
        &none(),
        &Rules::exact(),
    )
    .unwrap();
    assert!(bad_names(&m.model).contains(&"y[0].en".to_owned()));
    for e in [true, false] {
        let f = fired(&m.model, &[("e", e)]);
        assert!(f.iter().all(|n| !n.ends_with(".en")), "e={e}: {f:?}");
    }
}

#[test]
fn impl_enable_is_1_without_tristate() {
    // Gold drives with an enable, impl has none: impl's enable is 1, so the enable bad fires
    // when gold's drive is known and 0.
    let m = build(
        &imp_side("direct"),
        &imp_side("plain"),
        &none(),
        &Rules::exact(),
    )
    .unwrap();
    let f = fired(&m.model, &[("e", false)]);
    assert!(f.contains(&"y[0].en".to_owned()), "{f:?}");
    assert!(fired(&m.model, &[("e", true)]).is_empty());
}

#[test]
fn port_compares_enable_and_value() {
    let m = build(
        &imp_side("direct"),
        &imp_side("direct"),
        &none(),
        &Rules::exact(),
    )
    .unwrap();
    assert_eq!(
        bad_names(&m.model),
        vec!["y[0].en", "y[0]", "y[1].en", "y[1]"]
    );
    assert_eq!(bad_names(&m.cover), bad_names(&m.model));
    assert_eq!(m.outputs.len(), 4);
    // Same enable, inverted data: only the value bads fire, and only while gold is driven.
    let mut b = B::new("top");
    let e = b.input("e", 1);
    let d = b.input("d", 2);
    let nd = b.node(Op::Not, &[d], 2);
    let t = b.node(Op::Tristate { en: e, d: nd }, &[], 2);
    b.output("y", t);
    let inv = model(vec![b.0]);
    let m = build(&imp_side("direct"), &inv, &none(), &Rules::exact()).unwrap();
    assert_eq!(fired(&m.model, &[("e", true)]), vec!["y[0]", "y[1]"]);
    assert!(fired(&m.model, &[("e", false)]).is_empty());
}

#[test]
fn impl_enable_inverted_differs() {
    let m = build(
        &imp_side("direct"),
        &imp_side("inverted"),
        &none(),
        &Rules::exact(),
    )
    .unwrap();
    for e in [true, false] {
        let f = fired(&m.model, &[("e", e)]);
        assert!(f.contains(&"y[0].en".to_owned()), "e={e}: {f:?}");
    }
}

#[test]
fn mixed_plain_and_tristate_is_eqv0333() {
    let mut b = B::new("top");
    let e = b.input("e", 1);
    let d = b.input("d", 4);
    let p = b.input("p", 4);
    let t = b.node(Op::Tristate { en: e, d }, &[], 4);
    let r = b.node(Op::Resolve, &[t, p], 4);
    b.output("y", r);
    let m = model(vec![b.0]);
    let err = build(&m, &m, &none(), &Rules::exact()).unwrap_err();
    assert!(!err.is_empty());
    assert!(
        err.iter().all(|d| d.code().as_str() == "EQV0333"),
        "{err:?}"
    );
}

// ---- soundness guards ---------------------------------------------------------------------

/// A one-bit tristate net `t` (inputs `e`, `d`) read by `op` as the data operand `at` of its
/// `args`, with the other operands plain inputs.
fn data_read(op: Op, args: &[&str], at: usize) -> Refusal {
    let mut b = B::new("top");
    let e = b.input("e", 1);
    let d = b.input("d", 1);
    let t = b.node(Op::Tristate { en: e, d }, &[], 1);
    let mut ops = Vec::new();
    for (k, name) in args.iter().enumerate() {
        if k == at {
            ops.push(t);
        } else {
            let w = if name.starts_with('w') { 2 } else { 1 };
            ops.push(b.input(name, w));
        }
    }
    let out = b.node(op, &ops, 1);
    b.output("o", out);
    run(&b.0, &[], out).unwrap_err()
}

fn eqv0311(r: &Refusal, op: &str, operand: usize) {
    assert!(
        matches!(r, Refusal::ZOperand { operand: k, .. } if *k == operand),
        "{r:?}"
    );
    let d = r.diagnostic("top").unwrap();
    assert_eq!(d.code().as_str(), "EQV0311");
    assert!(
        d.message.contains(op) && d.message.contains(&format!("operand {operand}")),
        "{}",
        d.message
    );
}

#[test]
fn tristate_net_as_mux_data_is_eqv0311() {
    let mux = Op::Mux {
        form: SelectForm::Cond,
    };
    eqv0311(&data_read(mux.clone(), &["s", "a", "b"], 1), "Mux", 1);
    eqv0311(&data_read(mux, &["s", "a", "b"], 2), "Mux", 2);
}

#[test]
fn tristate_net_as_select_data_is_eqv0311() {
    let sel = || Op::Select {
        form: SelectForm::Case,
        wild: vec![],
    };
    // Selector, label, value, default: the value (2) and the default (3) are data.
    eqv0311(&data_read(sel(), &["s", "l", "v", "dflt"], 2), "Select", 2);
    eqv0311(&data_read(sel(), &["s", "l", "v", "dflt"], 3), "Select", 3);
}

#[test]
fn tristate_net_as_dynslice_data_is_eqv0311() {
    let op = Op::DynSlice {
        width: 1,
        base: Base::Up,
    };
    eqv0311(&data_read(op, &["v", "i"], 0), "DynSlice", 0);
}

#[test]
fn tristate_net_into_a_cell_input_is_eqv0311() {
    let mut b = B::new("top");
    let e = b.input("e", 1);
    let d = b.input("d", 1);
    let t = b.node(Op::Tristate { en: e, d }, &[], 1);
    let o = b.sig(1);
    b.0.insts.push(Inst {
        name: net_inst_name("u").unwrap(),
        target: InstTarget::Cell(CellTarget::new("BUF")),
        conns: vec![
            Conn {
                port: "a".into(),
                dir: Dir::In,
                sig: t,
            },
            Conn {
                port: "y".into(),
                dir: Dir::Out,
                sig: o,
            },
        ],
    });
    b.output("o", o);
    let m = model(vec![b.0]);
    let err = build(&m, &m, &none(), &Rules::exact()).unwrap_err();
    assert!(
        err.iter().any(|d| d.code().as_str() == "EQV0311"
            && d.message.contains("input `a` may be z")
            && d.message.contains('u')),
        "{err:?}"
    );
}

/// A 2-bit port: bit 0 is a driver whose enable is the constant `en0` (x in gold) with data
/// `d0`; bit 1 is a driver with the input enable `e` and data `d1`.
fn two_bit(en0: Bit4, d0: bool, d1: bool) -> Model {
    let mut b = B::new("top");
    let e = b.input("e", 1);
    let en = b.konst(Bits4::new(vec![en0]));
    let a = b.konst(Bits4::from_u64(1, u64::from(d0)));
    let c = b.konst(Bits4::from_u64(1, u64::from(d1)));
    let t0 = b.node(Op::Tristate { en, d: a }, &[], 1);
    let t1 = b.node(Op::Tristate { en: e, d: c }, &[], 1);
    let y = b.node(Op::Concat, &[t1, t0], 2);
    b.output("y", y);
    model(vec![b.0])
}

#[test]
fn x_enable_is_excused_exactly_there() {
    // Gold bit 0 has an x enable; impl drives it with the opposite data. Gold bit 1 is the same
    // driver as impl's except for its data, which differs.
    let gold = two_bit(Bit4::X, true, true);
    let imp = two_bit(Bit4::One, false, false);
    let m = build(&gold, &imp, &none(), &Rules::exact()).unwrap();
    // e = 1: bit 1 is driven in both with different data and is caught; bit 0 is excused in
    // both its enable and its value.
    assert_eq!(fired(&m.model, &[("e", true)]), vec!["y[1]"]);
    // e = 0: bit 1 is off on both sides, so nothing fires; bit 0 stays excused.
    assert_eq!(fired(&m.model, &[("e", false)]), Vec::<String>::new());
    // The same design with a defined enable 1 in gold fires on bit 0.
    let known = build(
        &two_bit(Bit4::One, true, true),
        &imp,
        &none(),
        &Rules::exact(),
    )
    .unwrap();
    assert_eq!(fired(&known.model, &[("e", true)]), vec!["y[0]", "y[1]"]);
}

#[test]
fn x_enable_driver_resolves_to_x_11_4_11_then_6_6_1() {
    // Driver A: enable e0, data 1. Driver B: x enable, data 1. An x enable merges the data
    // with z (Table 11-20), which is x; resolving 1 with x gives x (Table 6-2).
    let build_net = || {
        let mut b = B::new("top");
        let e0 = b.input("e0", 1);
        let en = b.konst(Bits4::new(vec![Bit4::X]));
        let one = b.konst(Bits4::from_u64(1, 1));
        let a = b.node(Op::Tristate { en: e0, d: one }, &[], 1);
        let c = b.node(Op::Tristate { en, d: one }, &[], 1);
        let y = b.node(Op::Resolve, &[a, c], 1);
        b.output("y", y);
        (b.0, y)
    };
    let (m, y) = build_net();
    let on = run(&m, &[("e0", 1)], y).unwrap();
    assert_eq!(
        on,
        vec![Seen {
            v: on[0].v,
            x: true,
            driven: Some(true),
            unknown_drive: false
        }]
    );
    // A off: nobody is sure to drive; the drive is unknown and the value x.
    let off = run(&m, &[("e0", 0)], y).unwrap();
    assert!(off[0].x && off[0].unknown_drive && off[0].driven == Some(false));
}

/// A top with the cell `PAD` (instance `u`) whose input `a` reads `d` (gold) or the driver
/// `tristate(e, d)` (impl, `driver`), through a concatenation when `concat` is set.
fn pad_top(driver: bool, concat: bool) -> Model {
    let mut b = B::new("top");
    let e = b.input("e", 1);
    let d = b.input("d", 1);
    let mut a = if driver {
        b.node(Op::Tristate { en: e, d }, &[], 1)
    } else {
        d
    };
    if concat {
        let c = b.node(Op::Concat, &[d, a], 2);
        a = b.node(Op::Slice { lo: 0, width: 1 }, &[c], 1);
    }
    let o = b.sig(1);
    b.0.insts.push(Inst {
        name: net_inst_name("u").unwrap(),
        target: InstTarget::Cell(CellTarget::new("PAD")),
        conns: vec![
            Conn {
                port: "a".into(),
                dir: Dir::In,
                sig: a,
            },
            Conn {
                port: "y".into(),
                dir: Dir::Out,
                sig: o,
            },
        ],
    });
    b.output("o", o);
    model(vec![b.0])
}

#[test]
fn impl_tristate_into_a_cell_input_reads_free_when_off() {
    for concat in [false, true] {
        let gold = pad_top(false, concat);
        let imp = pad_top(true, concat);
        let m = build(&gold, &imp, &none(), &Rules::exact())
            .unwrap_or_else(|d| panic!("concat={concat}: {d:?}"));
        let pad = "inst:u.a".to_owned();
        // On: the pad reads d, the bad stays quiet for both values of d.
        assert!(!fired(&m.model, &[("e", true), ("d", true)]).contains(&pad));
        assert!(!fired(&m.model, &[("e", true)]).contains(&pad));
        // Off: the pad reads a free value, which differs from d for some choice of it. With
        // the free input at 0 and d = 1 the bad fires; with the free input at 1 and d = 0 too.
        assert!(fired(&m.model, &[("d", true)]).contains(&pad));
        let free = m
            .model
            .inputs()
            .map(|(n, _)| n.to_owned())
            .find(|n| n.starts_with("free"))
            .unwrap();
        assert!(fired(&m.model, &[(free.as_str(), true)]).contains(&pad));
        // The free value is not shared with gold: a miter of gold with itself has none.
        let same = build(&gold, &gold, &none(), &Rules::exact()).unwrap();
        assert!(same.model.inputs().all(|(n, _)| !n.starts_with("free")));
    }
}

#[test]
fn gold_tristate_into_a_cell_input_stays_eqv0311() {
    let gold = pad_top(true, false);
    let imp = pad_top(false, false);
    let err = build(&gold, &imp, &none(), &Rules::exact()).unwrap_err();
    assert!(
        err.iter().any(|d| d.code().as_str() == "EQV0311"
            && d.message.starts_with("gold:")
            && d.message.contains("input `a` may be z")),
        "{err:?}"
    );
}

// ---- undriven nets -------------------------------------------------------------------------

#[test]
fn undriven_has_a_known_zero_drive_and_reads_x() {
    let mut b = B::new("top");
    let u = b.node(Op::Undriven, &[], 4);
    let c = b.node(Op::Slice { lo: 1, width: 2 }, &[u], 2);
    b.output("y", c);
    let r = run(&b.0, &[], c).unwrap();
    assert_eq!(r.len(), 2);
    assert!(
        r.iter()
            .all(|s| s.x && s.driven == Some(false) && !s.unknown_drive)
    );
}

#[test]
fn undriven_in_a_resolution_is_a_driver_that_is_never_on() {
    let mut b = B::new("top");
    let e = b.input("e", 1);
    let d = b.input("d", 4);
    let t = b.node(Op::Tristate { en: e, d }, &[], 4);
    let u = b.node(Op::Undriven, &[], 4);
    let r = b.node(Op::Resolve, &[u, t], 4);
    b.output("y", r);
    let on = run(&b.0, &[("e", 1), ("d", 5)], r).unwrap();
    assert!(on.iter().all(|s| !s.x && s.driven == Some(true)));
    assert_eq!(val(&on), 5);
    let off = run(&b.0, &[("e", 0), ("d", 5)], r).unwrap();
    assert!(off.iter().all(|s| s.x && s.driven == Some(false)));
}

#[test]
fn undriven_read_by_data_and_enable_is_x_without_a_refusal() {
    // A mux and a select read it as data, a driver as enable and data, an adder as an operand.
    let mut b = B::new("top");
    let s = b.input("s", 1);
    let a = b.input("a", 1);
    let u = b.node(Op::Undriven, &[], 1);
    let mux = b.node(
        Op::Mux {
            form: SelectForm::Cond,
        },
        &[s, u, a],
        1,
    );
    b.output("m", mux);
    let m = run(&b.0, &[("s", 1), ("a", 1)], mux).unwrap();
    assert!(m[0].x && m[0].driven.is_none_or(|d| d));
    let t = b.node(Op::Tristate { en: u, d: u }, &[], 1);
    b.output("t", t);
    let r = run(&b.0, &[], t).unwrap();
    assert!(r[0].x);
    let add = b.node(Op::Add, &[u, a], 1);
    b.output("p", add);
    assert!(run(&b.0, &[("a", 1)], add).unwrap()[0].x);
}

#[test]
fn a_driver_net_as_mux_data_is_still_refused() {
    let mux = Op::Mux {
        form: SelectForm::Cond,
    };
    eqv0311(&data_read(mux, &["s", "a", "b"], 1), "Mux", 1);
}
