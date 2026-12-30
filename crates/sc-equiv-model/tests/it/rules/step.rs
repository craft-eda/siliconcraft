//! One step of the two designs: the undefined bits of gold as free inputs, and the lists of what
//! there is to compare.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::trivially_copy_pass_by_ref,
    clippy::unwrap_used,
    reason = "small test harness"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_equiv_model::aig::aig::Node as Gate;
use sc_equiv_model::aig::{Aig, AigBuilder, Lit};
use sc_equiv_model::blast::fill::{Bit, Kind};
use sc_equiv_model::blast::fuse::shapes;
use sc_equiv_model::blast::{Encoding, Refusal, XLit, comb_fused};
use sc_equiv_model::ir::{Base, Bits4, Dir, Edge, Level, Node, Op, Port, SigId};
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
        clock_pairs: None,
    }
}

/// The values of all variables for the value of each input and latch.
fn eval(aig: &Aig, of: &mut dyn FnMut(u32) -> bool) -> Vec<bool> {
    let mut v = vec![false; aig.num_vars() as usize + 1];
    for k in 1..=aig.num_vars() {
        v[k as usize] = match aig.node(k) {
            Some(Gate::And(a, b)) => at(&v, a) && at(&v, b),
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
    let (mut free, mut hidden, mut seen, mut refused) = (0u32, 0u32, [0u32; 5], 0u32);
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
                Kind::Arith => 4,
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

/// A random graph with inputs `i0` to `i2` and outputs `y0` to `y3`: its last two nodes, a sum with a product,
/// which is built as one, and the low bit of a product of which nothing else is read.
fn combinational(rng: &mut Rng) -> (B, Vec<SigId>, Vec<SigId>) {
    let n = 3 + rng.next() % 10;
    let (mut b, ins, _) = graph(rng, n);
    for (i, s) in ins.iter().enumerate() {
        b.0.ports.push(Port {
            name: DeclName::parse(&format!("i{i}")).unwrap(),
            dir: Dir::In,
            sig: *s,
        });
    }
    let mut last: Vec<SigId> = b.0.nodes.iter().rev().take(2).map(|n| n.out).collect();
    // A sum with a product, built as one, and a product of which one bit is read.
    let wide = |n: &&Node| b.0.sigs[n.out.index()].width == 2;
    let words: Vec<SigId> = b.0.nodes.iter().filter(wide).map(|n| n.out).collect();
    let mut any = || words[(rng.next() % words.len() as u64) as usize];
    let of = [any(), any(), any(), any()];
    let product = b.node(Op::Mul, &of[..2], 2);
    let sum = b.node(Op::Sub, &[of[2], product], 2);
    let cut = b.node(Op::Mul, &of[2..], 2);
    let low = b.node(Op::Slice { lo: 0, width: 1 }, &[cut], 1);
    last.extend([sum, low]);
    for (k, s) in last.iter().enumerate() {
        b.output(&format!("y{k}"), *s);
    }
    (b, ins, last)
}

/// The encoding with the free inputs against the one without them, for every value of the module
/// inputs: the x rails are the same, and so are the value rails where the x rail is 0. The free inputs take
/// all values when there are few, else 0, 1 and random ones.
pub fn check_fills_against_none(rules: &Rules) -> Res {
    let mut rng = Rng(0x6e6f_6e65);
    let (mut free, mut arith, mut hidden, mut all) = (0u32, 0u32, 0u32, 0u32);
    let (mut fused, mut cuts) = (0u32, 0u32);
    for round in 0..3000 {
        let (b, ins, last) = combinational(&mut rng);
        // One step refuses this op.
        if b.0.nodes.iter().any(|n| n.op == Op::TwoState) {
            continue;
        }
        let sums = shapes(&b.0).len() as u32;
        let m = model(vec![b.0]);
        let Ok(s) = one_step(&m, &m, &spec(false), rules, &none()) else {
            continue;
        };
        let mut aig = AigBuilder::new();
        let mut inputs = BTreeMap::new();
        for (i, sig) in ins.iter().enumerate() {
            let w = m.modules[0].sigs[sig.index()].width;
            let bit = |b: u32| {
                if w == 1 {
                    format!("i{i}")
                } else {
                    format!("i{i}[{b}]")
                }
            };
            let bits = (0..w).map(|b| XLit::defined(aig.input(bit(b)))).collect();
            inputs.insert(*sig, bits);
        }
        let none = comb_fused(&m.modules[0], Encoding::Dual, rules, &mut aig, &inputs, &[]);
        // One step drops a node that nothing reads before it looks at the labels.
        let none = match none {
            Err(Refusal::LabelXz { .. }) => continue,
            none => none.map_err(|e| format!("graph {round}: {e}"))?,
        };
        let want: Vec<XLit> = { last.iter() }
            .flat_map(|s| none.sigs[s].iter().copied())
            .collect();
        for x in &want {
            aig.output("o", x.v);
        }
        let plain = aig.finish().unwrap();
        let is_fill: BTreeMap<u32, usize> = { s.fills.bits.iter().map(|b| b.var.var()) }
            .zip(0..)
            .collect();
        let of_arith = |b: &&Bit| s.fills.places[b.place as usize].kind == Kind::Arith;
        let has_x = |k: usize| want[want.len() - k].x != Lit::FALSE;
        fused += u32::from(sums > 0 && has_x(2));
        cuts += u32::from(has_x(1));
        arith += s.fills.bits.iter().filter(of_arith).count() as u32;
        free += is_fill.len() as u32;
        let few = is_fill.len() <= 6;
        all += u32::from(few);
        let names = |aig: &Aig| -> BTreeMap<u32, String> {
            aig.inputs().map(|(n, v)| (v, n.to_owned())).collect()
        };
        let (here, there) = (names(&s.aig), names(&plain));
        assert_eq!(s.compares.len(), want.len());
        for key in 0..32u32 {
            let input = |name: &str| {
                let at = ["i0[0]", "i0[1]", "i1[0]", "i1[1]", "i2"];
                at.iter()
                    .position(|n| *n == name)
                    .is_some_and(|k| key >> k & 1 == 1)
            };
            let v0 = eval(&plain, &mut |k| input(&there[&k]));
            for draw in 0..if few { 1u64 << is_fill.len() } else { 32 } {
                let word = match draw {
                    _ if few => draw,
                    0 => 0,
                    1 => u64::MAX,
                    _ => rng.next(),
                };
                let v = eval(&s.aig, &mut |k| match is_fill.get(&k) {
                    Some(b) => word >> (b % 64) & 1 == 1,
                    None => input(&here[&k]),
                });
                for (k, (c, w)) in s.compares.iter().zip(&want).enumerate() {
                    let (a, b) = (
                        (at(&v, c.gold), at(&v, c.undefined)),
                        (at(&v0, w.v), at(&v0, w.x)),
                    );
                    if a.1 != b.1 || (!a.1 && a.0 != b.0) {
                        return Err(format!(
                            "graph {round} {:?}: bit {k} is {a:?}, and {b:?} without the free inputs",
                            m.modules[0].nodes.iter().map(|n| &n.op).collect::<Vec<_>>()
                        ));
                    }
                    hidden += u32::from(a.0 != b.0);
                }
            }
        }
    }
    if free < 5000 || arith < 1000 || hidden < 1000 || fused < 500 || cuts < 500 || all < 500 {
        return Err(format!(
            "{free} undefined bits, {arith} of arithmetic, {hidden} values that they change, \
             {fused} sums and {cuts} cut products with an x, {all} modules with every value"
        ));
    }
    Ok(())
}

#[test]
fn free_inputs_change_no_x_rail_and_no_defined_value() {
    assert_eq!(check_fills_against_none(&Rules::exact()), Ok(()));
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

/// A free value of gold has no form in one step.
#[test]
fn a_free_value_of_gold_is_refused() {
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
