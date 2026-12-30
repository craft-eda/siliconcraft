//! Rule checks of clocks that go through wiring and inverters, to a pin of a cell and to an output port.
//!
//! The waves come from a simulation of half cycles that is written here: a net has its value while the
//! clock is low and while it is high, a latch is transparent while its enable is active, and a process on
//! an edge runs when the value of its net changes (IEEE 1800-2023 9.4.2, Table 9-2). It knows nothing of phases
//! and gate edges, which are the rules under test.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::type_complexity,
    clippy::trivially_copy_pass_by_ref,
    clippy::unwrap_used,
    reason = "test code: the checks take the one-byte rule set by reference like the other rule files"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use sc_equiv_model::aig::{Lit, Trace, eval};
use sc_equiv_model::ir::{
    Bit4, Bits4, CellTarget, ClockGate, Conn, Dir, Edge, Inst, InstTarget, Latch, Level, Model, Op,
    RegName, SelectForm, SigId, net_inst_name,
};
use sc_equiv_model::miter::MiterSpec;
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockPort, ClockSpec, clock_nets_with};
use sc_equiv_model::step::{Step, one_step};

use super::seq::{B, BOTH, Res, codes, expect_nums, model, run};

fn one(edge: Edge) -> ClockSpec {
    ClockSpec::One {
        port: "clk".to_owned(),
        edge,
    }
}

fn both_edges() -> ClockSpec {
    ClockSpec::Several(vec![ClockPort {
        port: "clk".to_owned(),
        pos: true,
        neg: true,
    }])
}

/// A clock gate as a node, with `en` as its enable.
fn gate(b: &mut B, clk: SigId, en: SigId) -> SigId {
    let te = b.konst(Bits4::repeat(Bit4::Zero, 1));
    let gclk = b.sig(1);
    b.0.clock_gates.push(ClockGate { clk, en, te, gclk });
    gclk
}

/// A clock gate as a latch and an `and`.
fn latch_gate(b: &mut B, clk: SigId, en: SigId) -> SigId {
    let q = b.sig(1);
    b.0.latches.push(Latch {
        name: RegName(vec![]),
        en: clk,
        en_level: Level::Low,
        d: en,
        q,
    });
    b.node(Op::And, &[clk, q], 1)
}

/// A register that starts at 0 and changes at each edge of `clk`.
fn toggle(b: &mut B, clk: SigId, edge: Edge) -> SigId {
    let q = b.sig(1);
    let d = b.node(Op::Not, &[q], 1);
    let (r, _) = b.reg(clk, d, 1);
    let reg = &mut b.0.regs[r];
    (reg.q, reg.edge) = (q, edge);
    reg.init = Some(Bits4::from_u64(1, 0));
    q
}

/// Two gated clocks, the clock and two bits of data in one vector, which goes through a second vector, an
/// extension, a replication and part-selects of one and of two bits. Each register is on the clock at its
/// own place (IEEE 1800-2023 11.4.12, 11.4.12.1, 11.5.1), and the data comes out as it went in.
pub fn check_a_vector_carries_its_clocks(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let en = b.input("en", 2);
    let d = b.input("d", 2);
    let [e0, e1] = [0, 1].map(|lo| b.node(Op::Slice { lo, width: 1 }, &[en], 1));
    let (g0, g1) = (gate(&mut b, clk, e0), latch_gate(&mut b, clk, e1));
    // Bits 0 to 4: g0, g1, d[0], d[1], clk.
    let first = b.node(Op::Concat, &[clk, d, g1, g0], 5);
    let mut at = |of: SigId, lo: u32, width: u32| b.node(Op::Slice { lo, width }, &[of], width);
    let pair = at(first, 0, 2);
    let data = at(first, 2, 2);
    let last = at(first, 4, 1);
    // Bits 0 to 3: g1, g0, g1, g0, then zeros up to 6.
    let [lo, hi] = [0, 1].map(|lo| b.node(Op::Slice { lo, width: 1 }, &[pair], 1));
    let turned = b.node(Op::Concat, &[lo, hi], 2);
    let twice = b.node(Op::Repl(2), &[turned], 4);
    let wide = Op::Ext {
        signed: false,
        width: 6,
    };
    let wide = b.node(wide, &[twice], 6);
    let mut outs = Vec::new();
    for lo in 0..4 {
        let c = b.node(Op::Slice { lo, width: 1 }, &[wide], 1);
        outs.push(toggle(&mut b, c, Edge::Pos));
    }
    outs.push(toggle(&mut b, last, Edge::Pos));
    outs.push(data);
    for (k, q) in outs.iter().enumerate() {
        b.output(&format!("y{k}"), *q);
    }
    let m = model(vec![b.0]);
    // (en, d) in each step.
    let steps = [(1, 2), (1, 1), (2, 3), (3, 0), (0, 2), (0, 1)];
    let row = |&(e, d): &(u32, u32)| vec![e & 1 == 1, e & 2 == 2, d & 1 == 1, d & 2 == 2];
    let rows: Vec<Vec<bool>> = steps.iter().map(row).collect();
    let count = |mask: u32| {
        let mut q = 0;
        let mut out = Vec::new();
        for (e, _) in steps {
            out.push(Some(q));
            q ^= u64::from(e & mask != 0 || mask == 0);
        }
        out
    };
    for enc in BOTH {
        let got = run(&m, &one(Edge::Pos), enc, rules, &rows, &[], &outs)?;
        for (k, mask) in [2, 1, 2, 1, 0].into_iter().enumerate() {
            expect_nums(&format!("register {k}, {enc:?}"), &got, k, &count(mask))?;
        }
        let data: Vec<Option<u64>> = steps.iter().map(|s| Some(u64::from(s.1))).collect();
        expect_nums(&format!("the data, {enc:?}"), &got, 5, &data)?;
    }
    Ok(())
}

/// What a clock goes through.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum On {
    /// `~` of a vector with the clock in it.
    Not,
    /// `!`.
    LogNot,
    Latch,
    Node,
}

impl On {
    fn is_gate(self) -> bool {
        matches!(self, On::Latch | On::Node)
    }
}

/// A register on `edge` behind `way`. Gate `k` of the way has bit `k` of `en` as its enable.
fn behind(way: &[On], edge: Edge) -> (Model, SigId) {
    let mut b = B::new("top");
    let mut clk = b.input("clk", 1);
    let en = b.input("en", 3);
    for (k, on) in (0..).zip(way) {
        let e = b.node(Op::Slice { lo: k, width: 1 }, &[en], 1);
        clk = match on {
            On::Not => {
                let v = b.node(Op::Concat, &[e, clk, e], 3);
                let n = b.node(Op::Not, &[v], 3);
                b.node(Op::Slice { lo: 1, width: 1 }, &[n], 1)
            }
            On::LogNot => b.node(Op::LogNot, &[clk], 1),
            On::Latch => {
                let out = latch_gate(&mut b, clk, e);
                b.0.latches.last_mut().unwrap().name = RegName::parse(&format!("way{k}")).unwrap();
                out
            }
            On::Node => gate(&mut b, clk, e),
        };
    }
    let q = toggle(&mut b, clk, edge);
    b.output("q", q);
    (model(vec![b.0]), q)
}

/// The nets of a way: what its latches hold and the value at its end.
struct Waves {
    way: Vec<On>,
    latches: [bool; 3],
    net: bool,
}

impl Waves {
    /// Lets the nets settle for a level of the clock and the enables. Whether the end changes.
    fn settle(&mut self, clk: bool, en: u32) -> bool {
        let mut x = clk;
        for (k, on) in self.way.iter().enumerate() {
            if on.is_gate() {
                if !x {
                    self.latches[k] = en >> k & 1 == 1;
                }
                x &= self.latches[k];
            } else {
                x = !x;
            }
        }
        let before = std::mem::replace(&mut self.net, x);
        before != x
    }
}

/// The values of the register `q` of `m` before each step of `trace` and after the last one, on both sides of a
/// step of `m` against itself. A trace has the edge of each half cycle with the enables, and `held` says what
/// each gate holds at the start.
fn follow(
    m: &Model,
    trace: &[(bool, u32)],
    held: &[(String, bool)],
    rules: &Rules,
) -> Result<[Vec<bool>; 2], String> {
    let s = step_of(m, m, rules).map_err(|d| format!("{d:?}"))?;
    let edge = |rises: bool| if rises { "posedge clk" } else { "negedge clk" };
    let first = s.clocks.events.first().map(ToString::to_string);
    // Without an input for the edge every step is the one that is used.
    let is_step = |rises: bool| !s.ticks.is_empty() || first.as_deref() == Some(edge(rises));
    let row = |&(rises, en): &(bool, u32)| {
        let of = |n: &str| match n {
            "en[0]" => en & 1 == 1,
            "en[1]" => en & 2 == 2,
            "en[2]" => en & 4 == 4,
            n => n == edge(rises),
        };
        is_step(rises).then(|| s.aig.inputs().map(|(n, _)| of(n)).collect::<Vec<bool>>())
    };
    let mut steps: Vec<Vec<bool>> = trace.iter().filter_map(row).collect();
    steps.push(vec![false; s.aig.num_inputs()]);
    let name = |v: u32| {
        let mut names = s.names.iter();
        names.find_map(|(id, _, n)| (s.aig.latches()[id.index()].var == v).then_some(n.to_owned()))
    };
    let init = s.aig.latches().iter().map(|l| {
        let name = name(l.var).unwrap_or_default();
        held.iter().any(|(n, v)| *v && *n == name)
    });
    let trace = Trace {
        init: init.collect(),
        steps,
    };
    let ev = eval(&s.aig, &trace);
    // The register of the way comes first.
    let of = |l: Lit| (0..trace.steps.len()).map(|t| ev.value(t, l)).collect();
    Ok([of(s.gold[0].latch), of(s.imp[0])])
}

/// Every way of at most three inverters and gates, with a register on each edge at its end, against the
/// simulation. The closing edge of a gate waits for the enable that the latch holds, and a gate on the inverse of a
/// gated clock opens there.
pub fn check_inverters_and_gates_follow_the_waves(rules: &Rules) -> Res {
    let mut ways: Vec<Vec<On>> = vec![Vec::new()];
    for k in 0..ways.len() + 84 {
        let Some(way) = ways.get(k).filter(|w| w.len() < 3).cloned() else {
            continue;
        };
        for on in [On::Not, On::LogNot, On::Latch, On::Node] {
            ways.push([way.clone(), vec![on]].concat());
        }
    }
    let mut late = 0;
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut draw = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for (way, edge) in ways.iter().flat_map(|w| [(w, Edge::Pos), (w, Edge::Neg)]) {
        let what = format!("{way:?} {edge:?}");
        let (m, q) = behind(way, edge);
        let gates: u32 = (0..)
            .zip(way)
            .map(|(k, on)| u32::from(on.is_gate()) << k)
            .sum();
        // A run with one edge has no register for what a gate holds.
        let of =
            [Edge::Pos, Edge::Neg].map(|e| codes(clock_nets_with(&m, &one(e), rules)).is_empty());
        let mut is_late = false;
        for _ in 0..24 {
            let r = draw();
            let mut w = Waves {
                way: way.clone(),
                latches: [0, 1, 2].map(|k| r >> k & 1 == 1),
                net: false,
            };
            let (mut clk, mut en) = (r >> 3 & 1 == 1, draw() as u32 & 7);
            w.settle(clk, en);
            let nodes = |k: usize| way[..k].iter().filter(|on| **on == On::Node).count();
            let name = |k: usize| match way[k] {
                On::Node => format!("gate{}_enable", nodes(k)),
                _ => format!("way{k}"),
            };
            let held: Vec<_> = (0..way.len()).map(|k| (name(k), w.latches[k])).collect();
            let mut reg = false;
            let mut naive = [false; 2];
            let (mut trace, mut want) = (Vec::new(), vec![reg]);
            let mut single: [(Vec<Vec<bool>>, Vec<Option<u64>>); 2] = Default::default();
            let fires = |w: &Waves| w.net == (edge == Edge::Pos);
            for _ in 0..28 {
                en = draw() as u32 & 7;
                reg ^= w.settle(clk, en) && fires(&w);
                let k = usize::from(clk);
                single[k].0.push((0..3).map(|k| en >> k & 1 == 1).collect());
                single[k].1.push(Some(u64::from(reg)));
                is_late |= reg != naive[k] && !of[k];
                naive[k] ^= en & gates == gates;
                trace.push((!clk, en));
                clk = !clk;
                reg ^= w.settle(clk, en) && fires(&w);
                want.push(reg);
            }
            let got = follow(&m, &trace, &held, rules)?;
            // With one event the steps are the edges that are used.
            let one_edge: Vec<bool> = { trace.iter().zip(&want) }
                .filter(|(t, _)| of[usize::from(!t.0)])
                .map(|(_, v)| *v)
                .chain([reg])
                .collect();
            let want = if of.contains(&true) { one_edge } else { want };
            for got in got {
                if got != want {
                    return Err(format!("{what}: {got:?}, not {want:?}"));
                }
            }
            for (k, (steps, want)) in single.iter().enumerate().filter(|x| of[x.0]) {
                let spec = one(if k == 1 { Edge::Neg } else { Edge::Pos });
                for enc in BOTH {
                    let got = run(&m, &spec, enc, rules, steps, &[], &[q])?;
                    expect_nums(&format!("{what}, {enc:?}"), &got, 0, want)?;
                }
            }
        }
        late += u32::from(is_late && of == [false; 2]);
    }
    // The 15 ways without a gate have two edges with one enable. Of the 70 with one, the 8 with an inverter between two
    // gates have none, and the others one.
    if (ways.len(), late) != (85, 78) {
        return Err(format!(
            "{} ways, {late} read what a gate holds",
            ways.len()
        ));
    }
    Ok(())
}

/// A bit of a random network: what drives it, and its value for each of the eight values of the clocks `a` and
/// `b` and the data `d`, in this order from the lowest bit of the index.
type Bit = (SigId, u8);

/// One more node of a random network over `pool`. Its table is made here, from the tables of the operators in
/// IEEE 1800-2023 11.4.7, 11.4.8, 11.4.11 and 12.5, and not by the code under test.
fn more(b: &mut B, pool: &[Bit], draw: &mut impl FnMut(usize) -> usize) -> Bit {
    let mut pick = |n: usize| -> Vec<Bit> { (0..n).map(|_| pool[draw(pool.len())]).collect() };
    let [x, y, z, w] = pick(4)[..] else {
        unreachable!()
    };
    match draw(10) {
        0 => (b.node(Op::And, &[x.0, y.0], 1), x.1 & y.1),
        1 => (b.node(Op::Or, &[x.0, y.0], 1), x.1 | y.1),
        2 => (b.node(Op::Xor, &[x.0, y.0], 1), x.1 ^ y.1),
        3 => (b.node(Op::Xnor, &[x.0, y.0], 1), !(x.1 ^ y.1)),
        4 => (b.node(Op::LogAnd, &[x.0, y.0], 1), x.1 & y.1),
        5 => (b.node(Op::LogOr, &[x.0, y.0], 1), x.1 | y.1),
        6 => (b.node(Op::Not, &[x.0], 1), !x.1),
        7 | 8 => {
            let table = x.1 & y.1 | !x.1 & z.1;
            let form = SelectForm::Cond;
            (b.node(Op::Mux { form }, &[x.0, y.0, z.0], 1), table)
        }
        _ => {
            // `case ({x, y}) 2'b1?: z; 2'b01: w; default: x`, the first label with a wildcard in some.
            let is_wild = draw(2) == 0;
            let sel = b.node(Op::Concat, &[x.0, y.0], 2);
            let labels = [2, 1].map(|v| b.konst(Bits4::from_u64(2, v)));
            let wild = if is_wild {
                vec![vec![true, false], vec![false, false]]
            } else {
                vec![]
            };
            let args = [sel, labels[0], z.0, labels[1], w.0, x.0];
            let first = if is_wild { x.1 } else { x.1 & !y.1 };
            let second = !x.1 & y.1;
            let rest = !(first | second);
            let table = first & z.1 | second & w.1 | rest & x.1;
            let form = SelectForm::Case;
            (b.node(Op::Select { form, wild }, &args, 1), table)
        }
    }
}

/// Random networks of clocks, data, constants and an input that the run holds. Where the trace takes the end of one for
/// a clock, the network is that clock, or its inverse, for every value of the clocks and the data.
pub fn check_logic_with_known_operands_is_a_wire(rules: &Rules) -> Res {
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    let mut draw = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 20) as usize % n
    };
    let (mut taken, mut left, mut wires) = (0, 0, 0);
    for case in 0..6000 {
        let held = case % 2 == 1;
        let mut b = B::new("top");
        let mut pool: Vec<Bit> = Vec::new();
        for (name, table) in [
            ("a", 0b1010_1010),
            ("b", 0b1100_1100),
            ("d", 0b1111_0000),
            ("h", if held { 0xff } else { 0 }),
        ] {
            pool.push((b.input(name, 1), table));
        }
        for v in [0, 1] {
            pool.push((
                b.konst(Bits4::from_u64(1, v)),
                if v == 1 { 0xff } else { 0 },
            ));
        }
        for _ in 0..=draw(6) {
            let bit = more(&mut b, &pool, &mut draw);
            pool.push(bit);
        }
        let (clk, table) = *pool.last().unwrap();
        let q = toggle(&mut b, clk, Edge::Pos);
        b.output("q", q);
        let m = model(vec![b.0]);
        let spec = MiterSpec {
            clock: ClockSpec::Several(
                ["a", "b"]
                    .map(|p| ClockPort {
                        port: p.to_owned(),
                        pos: true,
                        neg: true,
                    })
                    .to_vec(),
            ),
            resets: vec![],
            reset_steps: 1,
            start_pairs: vec![],
            constants: vec![("h".to_owned(), held)],
            ignored_outputs: vec![],
            clock_pairs: None,
        };
        let want = [
            ("posedge a", 0b1010_1010),
            ("negedge a", 0b0101_0101),
            ("posedge b", 0b1100_1100),
            ("negedge b", 0b0011_0011),
        ];
        let want = want.iter().find(|w| w.1 == table).map(|w| w.0);
        wires += u32::from(want.is_some());
        match one_step(&m, &m, &spec, rules, &BTreeSet::new()) {
            // What the rule does not follow is a clock that logic makes, with edges of its own.
            Ok(s) if !s.made.is_empty() => {
                if !s.clocks.events.is_empty() {
                    return Err(format!(
                        "case {case}: a made clock has edges of a port: {m:?}"
                    ));
                }
                left += 1;
            }
            Ok(s) => {
                let events: Vec<String> = s.clocks.events.iter().map(ToString::to_string).collect();
                if events.len() != 1 || want != Some(events[0].as_str()) {
                    return Err(format!("case {case}: {events:?}, not {want:?}: {m:?}"));
                }
                taken += 1;
            }
            Err(d) => {
                let of = |c: &str| d.iter().any(|d| d.code().as_str() == c);
                if !["EQV0316", "EQV0317", "EQV0318"].iter().any(|c| of(c)) {
                    return Err(format!("case {case}: {d:?}"));
                }
                left += 1;
            }
        }
    }
    // What is a clock by its table only, `a & a` or `d ? a : a`, need not be followed.
    if taken < 500 || left < 1000 || taken * 3 < wires {
        return Err(format!("{taken} taken, {left} left, {wires} are wires"));
    }
    Ok(())
}

/// A cell `u0` with a clock pin and an output port `c`, both on one clock: behind a gate with the enable `en`
/// or not, and inverted or not.
pub fn shown(gated: Option<Level>, inverted: bool) -> Model {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let mut on = clk;
    if let Some(level) = gated {
        // A gate that opens when the clock falls sits between two inverters.
        if level == Level::Low {
            on = b.node(Op::Not, &[on], 1);
        }
        on = gate(&mut b, on, en);
        if level == Level::Low {
            on = b.node(Op::Not, &[on], 1);
        }
    }
    if inverted {
        on = b.node(Op::Not, &[on], 1);
    }
    let o = b.sig(1);
    let mut target = CellTarget::new("MEM").with_dep("o", &[]);
    target.clock_pins = Arc::from(["ck".to_owned()]);
    let conn = |port: &str, dir, sig| Conn {
        port: port.to_owned(),
        dir,
        sig,
    };
    b.0.insts.push(Inst {
        name: net_inst_name("u0").unwrap(),
        target: InstTarget::Cell(target),
        conns: vec![conn("ck", Dir::In, on), conn("o", Dir::Out, o)],
    });
    b.output("y", o);
    let two = b.node(Op::Concat, &[on, en], 2);
    b.output("c", two);
    model(vec![b.0])
}

/// One step of two models of [`shown`].
pub fn step_of(g: &Model, i: &Model, rules: &Rules) -> Result<Step, Vec<(String, String)>> {
    let spec = MiterSpec {
        clock: both_edges(),
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    };
    one_step(g, i, &spec, rules, &BTreeSet::new()).map_err(|d| {
        let of = |d: sc_api::diag::Diagnostic| (d.code().as_str().to_owned(), d.message);
        d.into_iter().map(of).collect()
    })
}

/// A gated clock at a pin and at a port against the clock itself: both are compared bits with the enable on the
/// side of the gate and 1 on the other one, and the cell rests on the one of its pin.
pub fn check_a_gated_pin_and_port_have_a_claim(rules: &Rules) -> Res {
    let (free, gated) = (shown(None, false), shown(Some(Level::High), false));
    for (g, i) in [(&gated, &free), (&free, &gated), (&gated, &gated)] {
        let s = step_of(g, i, rules).map_err(|d| format!("{d:?}"))?;
        let names: Vec<&str> = s.compares.iter().map(|c| c.bit.as_str()).collect();
        if names != ["y", "c[0]", "c[1]", "inst:u0.ck"] || s.expected.cell_input_bits != 1 {
            return Err(format!("compared: {names:?}, {:?}", s.expected));
        }
        if s.boxes[0].inputs != [3] {
            return Err(format!("the cell rests on {:?}", s.boxes[0].inputs));
        }
        for en in [false, true] {
            let inputs = s.aig.inputs().map(|(n, _)| en && n == "en");
            let trace = Trace {
                init: vec![],
                steps: vec![inputs.collect()],
            };
            let ev = eval(&s.aig, &trace);
            let is = |l: Lit| ev.value(0, l);
            for c in &s.compares[2..] {
                let want = [g, i].map(|m| en || m.modules[0].clock_gates.is_empty());
                let got = [is(c.gold), is(c.imp)];
                if got != want || is(c.undefined) {
                    return Err(format!("{} with en = {en}: {got:?}, not {want:?}", c.bit));
                }
            }
        }
    }
    let s = step_of(&free, &free, rules).map_err(|d| format!("{d:?}"))?;
    if s.compares.len() != 3 || s.expected.cell_input_bits != 0 {
        return Err("a pin on the clock itself is no compared bit".to_owned());
    }
    Ok(())
}
