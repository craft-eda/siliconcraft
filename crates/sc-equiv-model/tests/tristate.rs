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
mod rules;

use std::collections::BTreeMap;

use rules::seq::{B, model};
use sc_equiv_model::aig::{Aig, AigBuilder, Init, Trace, eval};
use sc_equiv_model::blast::{self, Encoding, Refusal, XLit};
use sc_equiv_model::ir::{Dir, Model, Module, Op, SigId};
use sc_equiv_model::miter::{MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;

/// What one bit shows: its value, whether it is x, and whether it is driven (`None`: no drive).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Seen {
    v: bool,
    x: bool,
    driven: Option<bool>,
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
            let driven = drives.as_ref().map(|_| {
                let (dv, dx) = (next(), next());
                assert!(!(dv && dx), "driven and unknown at once");
                dv
            });
            Seen { v, x, driven }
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
