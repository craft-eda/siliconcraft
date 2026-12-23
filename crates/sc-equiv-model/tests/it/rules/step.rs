//! One step of the two designs: the undefined bits of gold as free inputs, and the lists of what
//! there is to compare.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::trivially_copy_pass_by_ref,
    clippy::unwrap_used,
    reason = "small test harness"
)]

use std::collections::BTreeSet;

use sc_equiv_model::aig::aig::Node;
use sc_equiv_model::aig::{Aig, Lit};
use sc_equiv_model::blast::fill::Kind;
use sc_equiv_model::ir::{Base, Bits4, Dir, Edge, Level, Op, Port};
use sc_equiv_model::ir::{DeclName, Model, SelectForm};
use sc_equiv_model::miter::{MiterSpec, RegBitRef};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;
use sc_equiv_model::step::{Step, one_step};

use super::arith::Rng;
use super::rails::graph;
use super::seq::{B, model};

type Res = Result<(), String>;

fn none() -> BTreeSet<RegBitRef> {
    BTreeSet::new()
}

fn spec(clock: bool) -> MiterSpec {
    MiterSpec {
        clock: if clock {
            ClockSpec::One {
                port: "clk".to_owned(),
                edge: Edge::Pos,
            }
        } else {
            ClockSpec::None
        },
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
    }
}

/// The values of all variables for the value of each input and latch.
fn eval(aig: &Aig, of: &mut dyn FnMut(u32) -> bool) -> Vec<bool> {
    let mut v = vec![false; aig.num_vars() as usize + 1];
    for k in 1..=aig.num_vars() {
        v[k as usize] = match aig.node(k) {
            Some(Node::And(a, b)) => at(&v, a) && at(&v, b),
            _ => of(k),
        };
    }
    v
}

fn at(v: &[bool], l: Lit) -> bool {
    v[l.var() as usize] != l.is_negated()
}

/// Every value and every "undefined" literal of the step for `free` as the values of the inputs
/// and registers by name, and `fill` for the undefined bits.
fn claims(
    s: &Step,
    fill: &mut dyn FnMut() -> bool,
    free: &dyn Fn(u32) -> bool,
) -> Vec<(bool, bool)> {
    let is_fill: BTreeSet<u32> = s.fills.bits.iter().map(|b| b.var.var()).collect();
    let v = eval(&s.aig, &mut |k| {
        if is_fill.contains(&k) {
            fill()
        } else {
            free(k)
        }
    });
    s.compares
        .iter()
        .map(|c| (at(&v, c.gold), at(&v, c.undefined)))
        .chain(s.gold.iter().map(|g| (at(&v, g.next), at(&v, g.undefined))))
        .collect()
}

/// A random graph with a register on one of its results, which the graph reads.
fn design(rng: &mut Rng) -> Model {
    let n = 3 + rng.next() % 8;
    let (mut b, ins, _) = graph(rng, n);
    let clk = b.input("clk", 1);
    for (i, s) in ins[1..].iter().enumerate() {
        b.0.ports.push(Port {
            name: DeclName::parse(&format!("i{i}")).unwrap(),
            dir: Dir::In,
            sig: *s,
        });
    }
    // The first input of the graph is the output of a register.
    let last = b.0.nodes.last().unwrap().out;
    let w = b.0.sigs[last.index()].width;
    let d = if w == 2 {
        last
    } else {
        b.node(Op::Concat, &[last, last], 2)
    };
    let (r, q) = b.reg(clk, d, 2);
    b.0.sigs.pop();
    let _ = q;
    b.0.regs[r].q = ins[0];
    b.output("y", d);
    model(vec![b.0])
}

/// An undefined bit changes no "undefined" literal and no defined value, whatever it holds: the
/// gates that keep it there are what lets the check choose any function for it.
pub fn check_fills(rules: &Rules) -> Res {
    let mut rng = Rng(0x6669_6c6c);
    let (mut free, mut hidden, mut seen, mut refused) = (0u32, 0u32, [0u32; 4], 0u32);
    for round in 0..4000 {
        let m = design(&mut rng);
        if m.modules[0].nodes.iter().any(|n| n.op == Op::TwoState) {
            let e = one_step(&m, &m, &spec(true), rules, &none()).unwrap_err();
            assert_eq!(e[0].code().as_str(), "EQV0320", "{e:?}");
            refused += 1;
            continue;
        }
        // An x that reaches a label is refused.
        let Ok(s) = one_step(&m, &m, &spec(true), rules, &none()) else {
            continue;
        };
        free += s.fills.bits.len() as u32;
        for p in &s.fills.places {
            seen[match p.kind {
                Kind::Read => 0,
                Kind::Slice => 1,
                Kind::Arm => 2,
                Kind::Const => 3,
            }] += 1;
        }
        for _ in 0..16 {
            let key = rng.next();
            let value =
                move |k: u32| Rng(key ^ u64::from(k).wrapping_mul(0x9E37_79B9)).next() % 2 == 1;
            let zero = claims(&s, &mut || false, &value);
            for draw in 0..4 {
                let other = claims(&s, &mut || draw == 0 || rng.next() % 2 == 1, &value);
                for (k, (a, b)) in zero.iter().zip(&other).enumerate() {
                    if a.1 != b.1 || (!a.1 && a.0 != b.0) {
                        return Err(format!(
                            "graph {round} {:?}: claim {k} is {a:?} with every undefined bit 0 \
                             and {b:?} with other values",
                            m.modules[0].nodes.iter().map(|n| &n.op).collect::<Vec<_>>()
                        ));
                    }
                    hidden += u32::from(a.0 != b.0);
                }
            }
        }
    }
    // A chain of reads needs its own design, see `an_array_read_keeps_its_rows`.
    if free < 5000 || hidden < 1000 || refused < 100 || seen[1..].iter().any(|n| *n < 200) {
        return Err(format!(
            "{free} undefined bits, {hidden} values that they change, places {seen:?}"
        ));
    }
    Ok(())
}

#[test]
fn an_undefined_bit_reaches_no_defined_bit() {
    assert_eq!(check_fills(&Rules::exact()), Ok(()));
}

/// `y = i == 0 ? a : i == 1 ? b : i == 2 ? c : x`: the read of an array of three rows.
#[test]
fn an_array_read_keeps_its_rows() {
    let mut b = B::new("t");
    let i = b.input("i", 2);
    let rows = [b.input("a", 2), b.input("b", 2), b.input("c", 2)];
    let mut y = b.konst(Bits4::repeat(sc_equiv_model::ir::Bit4::X, 2));
    for (k, r) in rows.iter().enumerate().rev() {
        let key = b.konst(Bits4::from_u64(2, k as u64));
        let hit = b.node(Op::Eq, &[i, key], 1);
        let form = SelectForm::Cond;
        y = b.node(Op::Mux { form }, &[hit, *r, y], 2);
    }
    b.output("y", y);
    let m = model(vec![b.0]);
    let s = one_step(&m, &m, &spec(false), &Rules::exact(), &none()).unwrap();
    let input = |name: &str| {
        let v = s.aig.inputs().find(|(n, _)| *n == name).unwrap().1;
        Lit::new(v, false)
    };
    let read = s
        .fills
        .places
        .iter()
        .find(|p| p.kind == Kind::Read)
        .unwrap();
    assert_eq!(read.idx, [input("i[0]"), input("i[1]")]);
    let mut keys: Vec<u64> = read.rows.iter().map(|r| r.0).collect();
    keys.sort_unstable();
    assert_eq!(keys, [0, 1, 2]);
    for (k, name) in ["a", "b", "c"].iter().enumerate() {
        let row = read.rows.iter().find(|r| r.0 == k as u64).unwrap();
        assert_eq!(
            row.1,
            [input(&format!("{name}[0]")), input(&format!("{name}[1]"))]
        );
    }
    // Every undefined bit is made after what its place reads.
    for b in &s.fills.bits {
        let p = &s.fills.places[b.place as usize];
        let reads = p.idx.iter().chain(p.rows.iter().flat_map(|r| &r.1));
        assert!(reads.map(|l| l.var()).all(|v| v < b.var.var()));
    }
}

/// A gold register has no x latch, starts at any value without an initial value or for an x in
/// it, and says which next bits are undefined.
#[test]
fn a_gold_register_is_two_valued() {
    use sc_equiv_model::aig::Init;
    use sc_equiv_model::ir::Bit4::{One, X, Zero};
    let mut b = B::new("t");
    let clk = b.input("clk", 1);
    let s = b.input("s", 1);
    let d = b.input("d", 3);
    let x = b.konst(Bits4::new(vec![Zero, X, One]));
    let form = SelectForm::Cond;
    let n = b.node(Op::Mux { form }, &[s, x, d], 3);
    let (r, q) = b.reg(clk, n, 3);
    b.0.regs[r].init = Some(Bits4::new(vec![Zero, One, X]));
    let (_, free) = b.reg(clk, q, 3);
    b.output("y", free);
    let m = model(vec![b.0]);
    let st = one_step(&m, &m, &spec(true), &Rules::exact(), &none()).unwrap();
    assert_eq!(st.aig.latches().len(), 12, "a latch per bit and side");
    let starts: Vec<(Init, bool)> = st.gold.iter().map(|g| (g.start, g.has_init)).collect();
    let open = (Init::Free, false);
    assert_eq!(
        starts,
        [
            (Init::Zero, true),
            (Init::One, true),
            (Init::Free, true),
            open,
            open,
            open
        ]
    );
    let sel = Lit::new(st.aig.inputs().find(|(n, _)| *n == "s").unwrap().1, false);
    for on in [false, true] {
        let v = eval(&st.aig, &mut |k| k == sel.var() && on);
        let undefined: Vec<bool> = st.gold.iter().map(|g| at(&v, g.undefined)).collect();
        // The second register reads the first one, which holds a 0 or a 1.
        assert_eq!(undefined, [false, on, false, false, false, false]);
    }
}

/// The counts of the step against the models: outputs, three-state enables and registers.
#[test]
fn the_step_lists_every_bit() {
    let mut b = B::new("t");
    let clk = b.input("clk", 1);
    let rst = b.input("rst", 1);
    let en = b.input("en", 1);
    let d = b.input("d", 4);
    let (_, q) = b.reg(clk, d, 4);
    let z = b.node(Op::Tristate { en, d: q }, &[], 4);
    b.output("q", q);
    b.output("pad", z);
    let m = model(vec![b.0]);
    let mut sp = spec(true);
    sp.resets = vec![("rst".to_owned(), Level::Low)];
    let s = one_step(&m, &m, &sp, &Rules::exact(), &none()).unwrap();
    let _ = rst;
    assert_eq!(
        s.expected.outputs,
        [("q".to_owned(), 4), ("pad".to_owned(), 4)]
    );
    assert_eq!(
        (s.expected.register_bits, s.gold.len(), s.imp.len()),
        (4, 4, 4)
    );
    let bits: Vec<&str> = s.compares.iter().map(|c| c.bit.as_str()).collect();
    assert_eq!(
        bits,
        [
            "q[0]",
            "q[1]",
            "q[2]",
            "q[3]",
            "pad[0].en",
            "pad[0]",
            "pad[1].en",
            "pad[1]",
            "pad[2].en",
            "pad[2]",
            "pad[3].en",
            "pad[3]"
        ]
    );
    let rst = s.aig.inputs().find(|i| i.0 == "rst").unwrap().1;
    assert_eq!(
        s.resets,
        [("rst".to_owned(), false, Lit::new(rst, false))],
        "a plain input here"
    );
    // An undriven pad compares no value: its enable does.
    let en = s.aig.inputs().find(|(n, _)| *n == "en").unwrap().1;
    let v = eval(&s.aig, &mut |_| false);
    assert!(at(&v, s.compares[5].undefined) && !at(&v, s.compares[4].undefined));
    let v = eval(&s.aig, &mut |k| k == en);
    assert!(!at(&v, s.compares[5].undefined));
}

/// A slice whose index can leave the value: the undefined bit is read outside only.
#[test]
fn a_slice_is_defined_inside_the_value() {
    let mut b = B::new("t");
    let i = b.input("i", 2);
    let a = b.input("a", 3);
    let base = Base::Up;
    let y = b.node(Op::DynSlice { width: 1, base }, &[a, i], 1);
    b.output("y", y);
    let m = model(vec![b.0]);
    let s = one_step(&m, &m, &spec(false), &Rules::exact(), &none()).unwrap();
    assert_eq!(s.fills.bits.len(), 1);
    let names: Vec<(String, u32)> = s.aig.inputs().map(|(n, v)| (n.to_owned(), v)).collect();
    for k in 0..32u32 {
        let of = |fill: bool| {
            let v = eval(
                &s.aig,
                &mut |v| match names.iter().find(|x| x.1 == v).unwrap().0.as_str() {
                    "i[0]" => k & 1 == 1,
                    "i[1]" => k >> 1 & 1 == 1,
                    "a[0]" => k >> 2 & 1 == 1,
                    "a[1]" => k >> 3 & 1 == 1,
                    "a[2]" => k >> 4 & 1 == 1,
                    _ => fill,
                },
            );
            (at(&v, s.compares[0].gold), at(&v, s.compares[0].undefined))
        };
        let outside = k & 3 == 3;
        let bit = !outside && k >> (2 + (k & 3)) & 1 == 1;
        assert_eq!(of(false), (bit, outside));
        assert_eq!(of(true), (bit || outside, outside));
    }
}

/// A free value and side conditions of gold have no form in one step.
#[test]
fn a_free_value_and_a_side_condition_are_refused() {
    let mut b = B::new("t");
    let a = b.input("a", 1);
    let f = b.node(Op::Free, &[], 1);
    let y = b.node(Op::And, &[a, f], 1);
    b.output("y", y);
    let m = model(vec![b.0]);
    let plain = {
        let mut b = B::new("t");
        let a = b.input("a", 1);
        b.output("y", a);
        model(vec![b.0])
    };
    let run = |g: &Model| one_step(g, &plain, &spec(false), &Rules::exact(), &none());
    let e = run(&m).unwrap_err();
    assert_eq!(e[0].code().as_str(), "EQV0320");
    assert!(e[0].message.contains("the op Free"), "{}", e[0].message);
    let mut side = plain.clone();
    side.side_conditions
        .push(sc_equiv_model::ir::SideCondition {
            module: sc_equiv_model::ir::ModuleId(0),
            sig: a,
            refusal: e[0].clone(),
        });
    let e = run(&side).unwrap_err();
    assert_eq!(e[0].code().as_str(), "EQV0320");
    assert!(e[0].message.contains("side conditions"), "{}", e[0].message);
    // The implementation reads a free value as every value, so it is allowed there.
    assert!(one_step(&plain, &m, &spec(false), &Rules::exact(), &none()).is_ok());
}

/// A bit that always stores an x reads as x when the caller says so.
#[test]
fn a_stuck_register_bit_reads_as_x() {
    let mut b = B::new("t");
    let clk = b.input("clk", 1);
    let x = b.konst(Bits4::repeat(sc_equiv_model::ir::Bit4::X, 1));
    let (_, q) = b.reg(clk, x, 1);
    let y = b.node(Op::Not, &[q], 1);
    b.output("y", y);
    let m = model(vec![b.0]);
    let undefined = |stuck: BTreeSet<RegBitRef>| {
        let s = one_step(&m, &m, &spec(true), &Rules::exact(), &stuck).unwrap();
        (s.gold[0].undefined, s.compares[0].undefined)
    };
    assert_eq!(undefined(none()), (Lit::TRUE, Lit::FALSE));
    let bit = RegBitRef { reg: 0, bit: 0 };
    assert_eq!(undefined([bit].into()), (Lit::TRUE, Lit::TRUE));
}
