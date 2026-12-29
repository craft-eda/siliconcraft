//! An encoding that keeps the bits of the ports only (`Shared::ports_only`) against the one that keeps all:
//! the graph, the ports, the registers and the undefined bits are the same.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a failed unwrap is the failure, and the builders use short names"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_equiv_model::aig::AigBuilder;
use sc_equiv_model::blast::Encoding;
use sc_equiv_model::ir::{
    Base, Bit4, Bits4, DeclName, Dir, Edge, Model, Module, ModuleId, Node, Op, Port, Reg, RegName,
    SelectForm, Sig, SigId,
};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockSpec, Encoded, Shared, clock_nets, one_clock_shared};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(0x1405_7B7E_F767_814F);
        ((self.0 >> 33) % n as u64) as usize
    }
    fn coin(&mut self) -> bool {
        self.below(2) == 1
    }
}

struct B(Module);

impl B {
    fn sig(&mut self, width: u32) -> SigId {
        self.0.sigs.push(Sig { width, name: None });
        SigId(u32::try_from(self.0.sigs.len() - 1).unwrap())
    }
    fn port(&mut self, name: &str, dir: Dir, sig: SigId) {
        let name = DeclName::parse(name).unwrap();
        self.0.ports.push(Port { name, dir, sig });
    }
    fn node(&mut self, op: Op, args: &[SigId], width: u32) -> SigId {
        let out = self.sig(width);
        let args = args.to_vec();
        self.0.nodes.push(Node { op, args, out });
        out
    }
}

/// The width of an array: far above the widest wiring that is made at once.
const WIDE: u32 = 1200;

/// Writes of elements of arrays, reads of them and other wiring of wide words, with constants that are x and a
/// read behind every row, all read by a register and two ports.
fn design(rng: &mut Rng) -> Model {
    let module = Module {
        name: "t".to_owned(),
        ports: vec![],
        sigs: vec![],
        nodes: vec![],
        regs: vec![],
        latches: vec![],
        clock_gates: vec![],
        insts: vec![],
    };
    let mut b = B(module);
    let clk = b.sig(1);
    b.port("clk", Dir::In, clk);
    let (a, i, e) = (b.sig(WIDE), b.sig(4), b.sig(32));
    b.port("a", Dir::In, a);
    b.port("i", Dir::In, i);
    b.port("e", Dir::In, e);
    let q = b.sig(WIDE);
    let x = b.node(Op::Const(Bits4::repeat(Bit4::X, WIDE)), &[], WIDE);
    let mut wide = vec![a, q, x];
    let mut small = vec![e];
    let mut last = q;
    for k in 0..4 + rng.below(20) {
        let from = wide[rng.below(wide.len())];
        let from = if rng.coin() { last } else { from };
        let key = b.node(Op::Const(Bits4::from_u64(4, k as u64 % 16)), &[], 4);
        let hit = b.node(Op::Eq, &[i, key], 1);
        let new = small[rng.below(small.len())];
        let out = match rng.below(8) {
            0..=2 => {
                // `from` with element `at` of 32 bits in place of its own.
                let at = u32::try_from(rng.below(36)).unwrap() * 32;
                let top = WIDE - at - 32;
                let low = (at > 0).then(|| b.node(Op::Slice { lo: 0, width: at }, &[from], at));
                let lo = at + 32;
                let high = b.node(Op::Slice { lo, width: top }, &[from], top);
                let parts: Vec<SigId> = [high, new].into_iter().chain(low).collect();
                b.node(Op::Concat, &parts, WIDE)
            }
            3 => b.node(Op::Not, &[from], WIDE),
            4 => {
                let half = b.node(Op::Slice { lo: 7, width: 600 }, &[from], 600);
                if rng.coin() {
                    b.node(Op::Repl(2), &[half], WIDE)
                } else {
                    let signed = rng.coin();
                    b.node(
                        Op::Ext {
                            signed,
                            width: WIDE,
                        },
                        &[half],
                        WIDE,
                    )
                }
            }
            5 => {
                let at = u32::try_from(rng.below(30)).unwrap() * 32;
                let base = Base::Up;
                let (op, args) = if rng.coin() {
                    (Op::Slice { lo: at, width: 32 }, vec![from])
                } else {
                    (Op::DynSlice { width: 32, base }, vec![from, e])
                };
                small.push(b.node(op, &args, 32));
                continue;
            }
            _ => wide[rng.below(wide.len())],
        };
        let form = if rng.coin() {
            SelectForm::Cond
        } else {
            SelectForm::If
        };
        last = b.node(Op::Mux { form }, &[hit, out, from], WIDE);
        wide.extend([out, last]);
    }
    b.0.regs.push(Reg {
        name: RegName(vec![]),
        clk,
        edge: Edge::Pos,
        d: last,
        en: None,
        sync_rst: None,
        async_rst: None,
        init: None,
        q,
    });
    // One port is wiring that no node reads.
    let out = wide[rng.below(wide.len())];
    let half = b.node(Op::Slice { lo: 3, width: 900 }, &[out], 900);
    b.port("y", Dir::Out, half);
    let one = small[rng.below(small.len())];
    b.port("z", Dir::Out, one);
    Model {
        modules: vec![b.0],
        top: ModuleId(0),
        wires: BTreeMap::new(),
    }
}

#[test]
fn an_encoding_of_the_ports_has_the_graph_of_the_whole_one() {
    let mut rng = Rng(0x706f_7274);
    let mut undefined = 0;
    for round in 0..60 {
        let m = design(&mut rng);
        let clock = ClockSpec::One {
            port: "clk".to_owned(),
            edge: Edge::Pos,
        };
        let nets = clock_nets(&m, &clock).unwrap();
        for enc in [Encoding::Dual, Encoding::Two] {
            let encode = |shared: Shared| {
                let (mut shared, mut aig) = (shared, AigBuilder::new());
                let out = one_clock_shared(&m, &nets, enc, &Rules::exact(), &mut aig, &mut shared);
                (out.unwrap(), aig.finish().unwrap(), shared.take_fills())
            };
            let one_step = || Shared::one_step(BTreeSet::new());
            let (all, graph, fills) = encode(one_step());
            let (few, small, same) = encode(one_step().ports_only());
            assert!(graph == small, "round {round} {enc:?}: another graph");
            assert!(fills == same, "round {round} {enc:?}: other undefined bits");
            undefined += fills.places.iter().filter(|p| p.rows.len() > 1).count();
            let regs = |e: &Encoded| format!("{:?}", e.regs);
            assert_eq!(regs(&all), regs(&few), "round {round} {enc:?}");
            for p in &m.modules[0].ports {
                assert_eq!(
                    all.sigs.get(&p.sig),
                    few.sigs.get(&p.sig),
                    "round {round} {}",
                    p.name
                );
            }
            assert!(few.all.is_empty() && !all.all.is_empty());
        }
    }
    assert!(undefined > 20, "{undefined} undefined bits with rows");
}
