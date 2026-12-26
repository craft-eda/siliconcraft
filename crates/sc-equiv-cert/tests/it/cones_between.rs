//! The checker on designs with one clock and an asynchronous reset: any number of steps without an edge can come
//! before each edge of the reset phase. Each design here is right when every step has the edge.

use sc_equiv_cert::cones::design::{Design, What};
use sc_equiv_cert::cones::file::{
    Cell, Certificate, Claims, Compare, Compared, Entry, Fact, FileError, Register,
};
use sc_equiv_cert::cones::logic::{FALSE, Lit, TRUE};
use sc_equiv_cert::cones::{Options, Refusal, Stats, check};

use crate::Dpll;
use crate::cones::G;

/// The inputs: the reset, the edge, and the output of a cell that is not modelled.
const RST: u32 = 0;
const EDGE: u32 = 1;
const OUT: u32 = 2;

fn mux(g: &mut G, s: Lit, t: Lit, e: Lit) -> Lit {
    let (a, b) = (g.and(s, t), g.and(s ^ 1, e));
    g.and(a ^ 1, b ^ 1) ^ 1
}

/// A design of `pairs` register bits of gold, latches 0, 1 and so on, with the flops of the netlist after
/// them, and one compared bit: an output, or with `pin` the input of a cell.
struct Pairs {
    g: G,
    pairs: u32,
}

impl Pairs {
    fn new(pairs: u32) -> Pairs {
        let mut g = G::new(3, 2 * pairs as usize);
        for k in 0..2 * pairs {
            g.0.latches[k as usize].reset = g.latch(k);
        }
        Pairs { g, pairs }
    }

    /// The flop of register bit `k` on a side: 0 is gold.
    fn q(&self, side: u32, k: u32) -> Lit {
        self.g.latch(side * self.pairs + k)
    }

    /// The register bit takes `load` at an edge, and `value` when `set` is 1, without one too.
    fn asynchronous(&mut self, side: u32, k: u32, (set, value): (Lit, bool), load: Lit) {
        let q = self.q(side, k);
        let next = mux(&mut self.g, G::input(EDGE), load, q);
        let next = mux(&mut self.g, set, Lit::from(value), next);
        self.g.0.latches[(side * self.pairs + k) as usize].next = next;
    }

    /// The register bit takes `load` at an edge.
    fn synchronous(&mut self, side: u32, k: u32, load: Lit) {
        let q = self.q(side, k);
        let next = mux(&mut self.g, G::input(EDGE), load, q);
        self.g.0.latches[(side * self.pairs + k) as usize].next = next;
    }

    fn start(&mut self, k: u32, [gold, netlist]: [Lit; 2]) {
        self.g.0.latches[k as usize].reset = gold;
        self.g.0.latches[(self.pairs + k) as usize].reset = netlist;
    }

    /// Runs the checker with a reset phase of `steps` edges; the compared bit is register bit `shown`.
    fn run(self, steps: u32, shown: u32, pin: bool) -> Result<Stats, Refusal> {
        let has_init = |k: u32| self.g.0.latches[k as usize].reset <= TRUE;
        let compare = |kind| Compare {
            kind,
            gold: self.q(0, shown),
            undefined: FALSE,
            netlist: self.q(1, shown),
        };
        let mut claims = Claims {
            reset_steps: steps,
            ports: vec![1],
            register_bits: u64::from(self.pairs),
            resets: vec![(G::input(RST), true)],
            compares: vec![compare(Compared::Output(0))],
            registers: { 0..self.pairs }
                .map(|latch| Register {
                    latch,
                    undefined: FALSE,
                    has_init: has_init(latch),
                })
                .collect(),
            clocks: vec![G::input(EDGE)],
            clocked: (0..2 * self.pairs).map(|l| (l, 0)).collect(),
            ..Claims::default()
        };
        if pin {
            claims.pin_bits = 1;
            claims.compares.push(compare(Compared::Pin));
            claims.cells.push(Cell {
                inputs: vec![1],
                outputs: vec![G::input(OUT)],
            });
        }
        let cert = Certificate {
            map: { self.pairs..2 * self.pairs }
                .map(|l| Some(Entry::Latch(l, false)))
                .collect(),
            ..Certificate::default()
        };
        decide(self.g, claims, &cert)
    }
}

fn decide(g: G, claims: Claims, cert: &Certificate) -> Result<Stats, Refusal> {
    let design = Design::new(g.0, claims).unwrap_or_else(|e| panic!("{e}"));
    let opts = Options {
        threads: 1,
        ..Options::default()
    };
    check(&design, cert, &Dpll::default(), &opts)
}

fn registers(r: Result<Stats, Refusal>) -> Vec<What> {
    match r {
        Err(Refusal::Reset(_, w)) => w,
        other => panic!("{other:?}"),
    }
}

/// Bit 0 starts at 0 on both sides, and the reset sets it without an edge. Bit 1 takes bit 0 and bit 2 while
/// the reset is active, and bit 2, which has no start of its own, is cleared at an edge. With an edge in
/// every step bit 1 is 0 after the first. After a pulse of the reset before it, it is bit 2.
#[test]
fn a_flop_that_the_reset_sets_before_the_edge() {
    let design = || {
        let mut d = Pairs::new(3);
        let rst = G::input(RST);
        d.start(0, [FALSE, FALSE]);
        // Bit 2 of gold has another start than the flop: gold has an initial value.
        d.start(2, [FALSE, d.q(1, 2)]);
        for side in [0, 1] {
            let q = [0, 1, 2].map(|k| d.q(side, k));
            d.asynchronous(side, 0, (rst, true), q[0]);
            let both = d.g.and(q[0], q[2]);
            let load = mux(&mut d.g, rst, both, q[1]);
            d.synchronous(side, 1, load);
            let load = d.g.and(q[2], rst ^ 1);
            d.synchronous(side, 2, load);
        }
        d
    };
    assert_eq!(registers(design().run(1, 1, false)), [What::Register(1)]);
    let ok = design().run(2, 1, false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(ok.points, 4);
}

/// The two sides of bit 0 start at 0 and 1, and the reset sets both without an edge. Bit 1 takes bit 0 and bit 2,
/// which start at 1 in gold and at 0 in the netlist: 0 on both sides, but after a pulse of the reset.
#[test]
fn a_register_bit_of_gold_that_the_reset_sets_before_the_edge() {
    let design = || {
        let mut d = Pairs::new(3);
        let rst = G::input(RST);
        d.start(0, [FALSE, TRUE]);
        d.start(2, [TRUE, FALSE]);
        for side in [0, 1] {
            let q = [0, 1, 2].map(|k| d.q(side, k));
            d.asynchronous(side, 0, (rst, true), q[0]);
            let both = d.g.and(q[0], q[2]);
            let load = mux(&mut d.g, rst, both, q[1]);
            d.synchronous(side, 1, load);
            let load = d.g.and(q[2], rst ^ 1);
            d.synchronous(side, 2, load);
        }
        d
    };
    assert_eq!(registers(design().run(1, 1, false)), [What::Register(1)]);
    design().run(2, 1, false).unwrap_or_else(|e| panic!("{e}"));
}

/// Bit 0 is right at the start, and bit 1, which sets it without an edge, is not. So a cell that reads bit 0
/// can see a difference before the first edge.
#[test]
fn a_member_that_a_step_without_an_edge_breaks() {
    let design = |own: bool| {
        let mut d = Pairs::new(2);
        let rst = G::input(RST);
        d.start(0, [FALSE, FALSE]);
        d.start(1, [FALSE, d.q(1, 1)]);
        for side in [0, 1] {
            let q = [0, 1].map(|k| d.q(side, k));
            let set = if own { FALSE } else { q[1] };
            let load = d.g.and(q[0], rst ^ 1);
            d.asynchronous(side, 0, (set, true), load);
            let load = d.g.and(q[1], rst ^ 1);
            d.synchronous(side, 1, load);
        }
        d
    };
    let e = design(false).run(3, 0, true).err();
    assert_eq!(e, Some(Refusal::Pin(0, What::Compare(1))));
    design(true)
        .run(3, 0, true)
        .unwrap_or_else(|e| panic!("{e}"));
}

/// Two facts of the netlist: flop 1 is 0 after the reset, and flop 0, which it sets without an edge, is 0 too. Flop
/// 0 starts at 0, but flop 1 does not, so the fact about flop 0 does not hold before the first edge either.
#[test]
fn a_fact_that_a_step_without_an_edge_breaks() {
    let run = |start: Lit| {
        let mut g = G::new(3, 2);
        let (rst, edge) = (G::input(RST), G::input(EDGE));
        let q = [0, 1].map(|k| g.latch(k));
        let load = g.and(q[0], rst ^ 1);
        let load = mux(&mut g, edge, load, q[0]);
        g.0.latches[0].next = mux(&mut g, q[1], TRUE, load);
        let load = g.and(q[1], rst ^ 1);
        g.0.latches[1].next = mux(&mut g, edge, load, q[1]);
        g.0.latches[0].reset = FALSE;
        g.0.latches[1].reset = if start <= TRUE { start } else { q[1] };
        let compare = |kind| Compare {
            kind,
            gold: FALSE,
            undefined: FALSE,
            netlist: q[0],
        };
        let claims = Claims {
            reset_steps: 3,
            ports: vec![1],
            pin_bits: 1,
            resets: vec![(rst, true)],
            compares: vec![compare(Compared::Output(0)), compare(Compared::Pin)],
            cells: vec![Cell {
                inputs: vec![1],
                outputs: vec![G::input(OUT)],
            }],
            clocks: vec![edge],
            clocked: vec![(0, 0), (1, 0)],
            ..Claims::default()
        };
        let fact = |l: u32| Fact {
            flops: vec![l],
            values: vec![vec![Some(false)]],
        };
        let cert = Certificate {
            facts: vec![fact(0), fact(1)],
            ..Certificate::default()
        };
        decide(g, claims, &cert)
    };
    run(FALSE).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(run(2).err(), Some(Refusal::Pin(0, What::Compare(1))));
}

/// Bit 0 sets bit 1 without an edge, and bit 1 sets bit 2: two steps without an edge break bit 2.
#[test]
fn a_chain_of_steps_without_an_edge() {
    let mut d = Pairs::new(3);
    let rst = G::input(RST);
    d.start(0, [FALSE, d.q(1, 0)]);
    d.start(1, [FALSE, FALSE]);
    d.start(2, [FALSE, FALSE]);
    for side in [0, 1] {
        let q = [0, 1, 2].map(|k| d.q(side, k));
        let load = q.map(|q| d.g.and(q, rst ^ 1));
        d.synchronous(side, 0, load[0]);
        d.asynchronous(side, 1, (q[0], true), load[1]);
        d.asynchronous(side, 2, (q[1], true), load[2]);
    }
    let e = d.run(4, 2, true).err();
    assert_eq!(e, Some(Refusal::Pin(0, What::Compare(1))));
}

/// Bit 4 is 1 from the first edge on and sets bit 0 without an edge, so between the first edge and the second
/// bit 0 goes from 0 to 1. Bit 1 takes bit 0 and bit 2, which is not equal on the two sides until the
/// second edge.
#[test]
fn a_change_between_the_first_edge_and_the_second() {
    let design = || {
        let mut d = Pairs::new(5);
        let rst = G::input(RST);
        d.start(3, [FALSE, d.q(1, 3)]);
        d.start(4, [FALSE, FALSE]);
        for side in [0, 1] {
            let q = [0, 1, 2, 3, 4].map(|k| d.q(side, k));
            let load = d.g.and(q[0], rst ^ 1);
            d.asynchronous(side, 0, (q[4], true), load);
            let both = d.g.and(q[0], q[2]);
            let load = mux(&mut d.g, rst, both, q[1]);
            d.synchronous(side, 1, load);
            let load = mux(&mut d.g, rst, q[3], q[2]);
            d.synchronous(side, 2, load);
            let load = d.g.and(q[3], rst ^ 1);
            d.synchronous(side, 3, load);
            let load = d.g.and(q[4] ^ 1, rst ^ 1) ^ 1;
            d.synchronous(side, 4, load);
        }
        d
    };
    assert_eq!(registers(design().run(2, 1, false)), [What::Register(1)]);
    design().run(3, 1, false).unwrap_or_else(|e| panic!("{e}"));
}

/// A flop of the netlist that stands for another one: both start at 0, and flops that are not equal before the
/// first edge set them without one.
#[test]
fn an_entry_of_a_flop_that_a_step_without_an_edge_breaks() {
    // Gold has latches 0 and 1. The netlist has latches 2 and 3 for them, and 4 and 5, which stand for these.
    let mut g = G::new(3, 6);
    let (rst, edge) = (G::input(RST), G::input(EDGE));
    for (own, set) in [(0, 1), (2, 3), (4, 5)] {
        let (q, s) = (g.latch(own), g.latch(set));
        let load = g.and(q, rst ^ 1);
        let next = mux(&mut g, edge, load, q);
        g.0.latches[own as usize].next = mux(&mut g, s, TRUE, next);
        g.0.latches[own as usize].reset = FALSE;
        let load = g.and(s, rst ^ 1);
        g.0.latches[set as usize].next = mux(&mut g, edge, load, s);
        g.0.latches[set as usize].reset = s;
    }
    let compare = |kind| Compare {
        kind,
        gold: g.latch(0),
        undefined: FALSE,
        netlist: g.latch(4),
    };
    let register = |latch, has_init| Register {
        latch,
        undefined: FALSE,
        has_init,
    };
    let claims = Claims {
        reset_steps: 3,
        ports: vec![1],
        pin_bits: 1,
        register_bits: 2,
        resets: vec![(rst, true)],
        compares: vec![compare(Compared::Output(0)), compare(Compared::Pin)],
        registers: vec![register(0, true), register(1, false)],
        cells: vec![Cell {
            inputs: vec![1],
            outputs: vec![G::input(OUT)],
        }],
        clocks: vec![edge],
        clocked: (0..6).map(|l| (l, 0)).collect(),
        ..Claims::default()
    };
    let to = |l| Entry::Latch(l, false);
    let cert = Certificate {
        map: vec![Some(to(2)), Some(to(3))],
        flops: vec![(4, to(2)), (5, to(3))],
        ..Certificate::default()
    };
    let e = decide(g, claims, &cert).err();
    assert_eq!(e, Some(Refusal::Pin(0, What::Compare(1))));
}

/// The same with a copy of the flop for bit 0 in the netlist, latch 6, which stands for it: when the flop gets
/// another value, so does the copy, and bit 1 of the netlist reads the copy. In the right design bit 0 has
/// no asynchronous reset, so it is 0 up to the first edge, whatever comes before.
#[test]
fn a_copy_goes_with_the_flop_that_it_stands_for() {
    let run = |asynchronous: bool| {
        let mut g = G::new(3, 7);
        let (rst, edge) = (G::input(RST), G::input(EDGE));
        for [own, read, load] in [[0, 0, 1], [3, 6, 4], [6, 6, 6]] {
            let q = g.latch(own);
            g.0.latches[own as usize].reset = FALSE;
            // The reset sets it, at the edge or without one.
            let set = g.and(rst ^ 1, q ^ 1) ^ 1;
            g.0.latches[own as usize].next = if asynchronous {
                set
            } else {
                mux(&mut g, edge, set, q)
            };
            if load == 6 {
                continue;
            }
            let (one, two) = (g.latch(load), g.latch(load + 1));
            let both = g.and(g.latch(read), two);
            let next = mux(&mut g, rst, both, one);
            g.0.latches[load as usize].next = mux(&mut g, edge, next, one);
            g.0.latches[load as usize].reset = one;
            let clear = g.and(two, rst ^ 1);
            g.0.latches[load as usize + 1].next = mux(&mut g, edge, clear, two);
            g.0.latches[load as usize + 1].reset = if own == 0 { FALSE } else { two };
        }
        let register = |latch, has_init| Register {
            latch,
            undefined: FALSE,
            has_init,
        };
        let claims = Claims {
            reset_steps: 1,
            ports: vec![1],
            register_bits: 3,
            resets: vec![(rst, true)],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold: g.latch(1),
                undefined: FALSE,
                netlist: g.latch(4),
            }],
            registers: vec![register(0, true), register(1, false), register(2, true)],
            clocks: vec![edge],
            clocked: (0..7).map(|l| (l, 0)).collect(),
            ..Claims::default()
        };
        let to = |l| Entry::Latch(l, false);
        let cert = Certificate {
            map: vec![Some(to(3)), Some(to(4)), Some(to(5))],
            flops: vec![(6, to(3))],
            ..Certificate::default()
        };
        decide(g, claims, &cert)
    };
    run(false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(registers(run(true)), [What::Register(1)]);
}

/// The fact says that flop 2 is 1, and it starts at 0. While it is 0 it sets the flop of the netlist without an
/// edge, and gold has no such reset. Its value is a constant before the first edge, and the claim of the
/// register says nothing about it all the same.
#[test]
fn a_constant_that_a_fact_rules_out() {
    let run = |start: Lit| {
        let mut g = G::new(3, 3);
        let (rst, edge) = (G::input(RST), G::input(EDGE));
        let q = [0, 1, 2].map(|k| g.latch(k));
        for k in [0, 1] {
            let load = g.and(q[k], rst ^ 1);
            let next = mux(&mut g, edge, load, q[k]);
            g.0.latches[k].next = if k == 0 {
                next
            } else {
                mux(&mut g, q[2] ^ 1, TRUE, next)
            };
            g.0.latches[k].reset = FALSE;
        }
        g.0.latches[2].next = mux(&mut g, edge, TRUE, q[2]);
        g.0.latches[2].reset = start;
        let compare = |kind| Compare {
            kind,
            gold: q[0],
            undefined: FALSE,
            netlist: q[1],
        };
        let claims = Claims {
            reset_steps: 3,
            ports: vec![1],
            pin_bits: 1,
            register_bits: 1,
            resets: vec![(rst, true)],
            compares: vec![compare(Compared::Output(0)), compare(Compared::Pin)],
            registers: vec![Register {
                latch: 0,
                undefined: FALSE,
                has_init: true,
            }],
            cells: vec![Cell {
                inputs: vec![1],
                outputs: vec![G::input(OUT)],
            }],
            clocks: vec![edge],
            clocked: vec![(0, 0), (1, 0), (2, 0)],
            ..Claims::default()
        };
        let cert = Certificate {
            map: vec![Some(Entry::Latch(1, false))],
            facts: vec![Fact {
                flops: vec![2],
                values: vec![vec![Some(true)]],
            }],
            ..Certificate::default()
        };
        decide(g, claims, &cert)
    };
    run(TRUE).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(run(FALSE).err(), Some(Refusal::Pin(0, What::Compare(1))));
}

/// Flop 4 has an entry that no claim reads, so nothing proves it. The input `a` sets the flop without an edge,
/// and flop 3 takes whether it differs from flop 5, which has `a` at the edge. With an edge in every step they
/// are equal from the first one on. A pulse of `a` after it makes them differ, and flop 1 keeps its
/// wrong start.
#[test]
fn an_entry_that_no_claim_reads_says_nothing() {
    let run = |entry: Option<Entry>, steps: u32| {
        let mut g = G::new(4, 6);
        let [rst, edge, d, a] = [0, 1, 2, 3].map(G::input);
        let [q, e, c, j, x, y] = [0, 1, 2, 3, 4, 5].map(|k| g.latch(k));
        for k in 0..6 {
            g.0.latches[k as usize].reset = g.latch(k);
        }
        let load = g.and(rst ^ 1, d);
        let differ = mux(&mut g, c, e ^ 1, e);
        let wrong = g.and(differ, j);
        let start = mux(&mut g, rst, wrong, d);
        let [x_now, y_now] = [x, y].map(|q| g.and(q, a ^ 1));
        let apart = mux(&mut g, x_now, y_now ^ 1, y_now);
        for (k, l, q) in [
            (0, load, q),
            (1, start, e),
            (2, load, c),
            (3, apart, j),
            (5, a, y),
        ] {
            g.0.latches[k].next = mux(&mut g, edge, l, q);
        }
        let next = mux(&mut g, edge, FALSE, x);
        g.0.latches[4].next = mux(&mut g, a, TRUE, next);
        let claims = Claims {
            reset_steps: steps,
            ports: vec![1],
            register_bits: 1,
            resets: vec![(rst, true)],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold: q,
                undefined: FALSE,
                netlist: e,
            }],
            registers: vec![Register {
                latch: 0,
                undefined: FALSE,
                has_init: false,
            }],
            clocks: vec![edge],
            clocked: (0..6).map(|l| (l, 0)).collect(),
            ..Claims::default()
        };
        let to = |l| Entry::Latch(l, false);
        let mut cert = Certificate {
            map: vec![Some(to(1))],
            flops: vec![(2, to(1))],
            ..Certificate::default()
        };
        cert.flops.extend(entry.map(|e| (4, e)));
        decide(g, claims, &cert)
    };
    let entries = [
        None,
        Some(Entry::Constant(false)),
        Some(Entry::Latch(5, false)),
    ];
    for entry in entries {
        for steps in [3, 6] {
            let open = registers(run(entry, steps));
            assert_eq!(open, [What::Register(0), What::Flop(2)], "{entry:?}");
        }
    }
}

/// Flop 3 is 0 after the first edge, and flops 4 and 5 are the complement of what it was and what it was. Without an
/// edge flop 3 at 0 clears flop 5; with `sets` flop 5 is the complement and gets set. So whatever steps without an
/// edge come after the first edge, flop 5 is not what it was with flop 4 at 1, and flop 1 is right after two
/// edges. With any value for flop 5 it would not be.
#[test]
fn a_flop_that_a_step_without_an_edge_only_clears_or_sets() {
    let run = |sets: bool, steps: u32| {
        let mut g = G::new(3, 6);
        let [rst, edge, d] = [0, 1, 2].map(G::input);
        let [gold, e, c, r, s, q] = [0, 1, 2, 3, 4, 5].map(|k| g.latch(k));
        for k in 0..6 {
            g.0.latches[k as usize].reset = g.latch(k);
        }
        let flip = Lit::from(sets);
        let load = g.and(rst ^ 1, d);
        let differ = mux(&mut g, c, e ^ 1, e);
        let both = g.and(q ^ flip, s);
        let wrong = g.and(differ, both);
        let start = mux(&mut g, rst, wrong, d);
        for (k, l, q) in [
            (0, load, gold),
            (1, start, e),
            (2, load, c),
            (3, rst ^ 1, r),
            (4, r ^ 1, s),
        ] {
            g.0.latches[k].next = mux(&mut g, edge, l, q);
        }
        let next = mux(&mut g, edge, TRUE, q ^ flip);
        g.0.latches[5].next = g.and(r, next) ^ flip;
        let claims = Claims {
            reset_steps: steps,
            ports: vec![1],
            register_bits: 1,
            resets: vec![(rst, true)],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold,
                undefined: FALSE,
                netlist: e,
            }],
            registers: vec![Register {
                latch: 0,
                undefined: FALSE,
                has_init: false,
            }],
            clocks: vec![edge],
            clocked: (0..6).map(|l| (l, 0)).collect(),
            ..Claims::default()
        };
        let to = |l| Entry::Latch(l, false);
        let cert = Certificate {
            map: vec![Some(to(1))],
            flops: vec![(2, to(1))],
            ..Certificate::default()
        };
        decide(g, claims, &cert)
    };
    for sets in [false, true] {
        let open = registers(run(sets, 1));
        assert_eq!(open, [What::Register(0), What::Flop(2)]);
        run(sets, 2).unwrap_or_else(|e| panic!("{sets}: {e}"));
    }
}

/// Flops 4 and 5 take the same at an edge, so they are equal after it: flop 3, which is 0 from the first one on,
/// or while the input `a` is 1 the value 0, or with `loads` the input `d`. Flop 5 takes the second one without an
/// edge too. Then flop 4 is 1 with flop 5 at 0, and flop 1 keeps its wrong start: up to the third edge, or
/// with `loads` for ever.
#[test]
fn a_flop_that_an_input_changes_between_two_edges() {
    let run = |loads: bool, steps: u32| {
        let mut g = G::new(4, 6);
        let [rst, edge, d, a] = [0, 1, 2, 3].map(G::input);
        let [gold, e, c, r, s, q] = [0, 1, 2, 3, 4, 5].map(|k| g.latch(k));
        for k in 0..6 {
            g.0.latches[k as usize].reset = g.latch(k);
        }
        let load = g.and(rst ^ 1, d);
        let differ = mux(&mut g, c, e ^ 1, e);
        let apart = g.and(s, q ^ 1);
        let wrong = g.and(differ, apart);
        let start = mux(&mut g, rst, wrong, d);
        let given = if loads { d } else { FALSE };
        let both = mux(&mut g, a, given, r);
        for (k, l, q) in [
            (0, load, gold),
            (1, start, e),
            (2, load, c),
            (3, rst ^ 1, r),
            (4, both, s),
        ] {
            g.0.latches[k].next = mux(&mut g, edge, l, q);
        }
        let next = mux(&mut g, edge, r, q);
        g.0.latches[5].next = mux(&mut g, a, given, next);
        let claims = Claims {
            reset_steps: steps,
            ports: vec![1],
            register_bits: 1,
            resets: vec![(rst, true)],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold,
                undefined: FALSE,
                netlist: e,
            }],
            registers: vec![Register {
                latch: 0,
                undefined: FALSE,
                has_init: false,
            }],
            clocks: vec![edge],
            clocked: (0..6).map(|l| (l, 0)).collect(),
            ..Claims::default()
        };
        let to = |l| Entry::Latch(l, false);
        let cert = Certificate {
            map: vec![Some(to(1))],
            flops: vec![(2, to(1))],
            ..Certificate::default()
        };
        decide(g, claims, &cert)
    };
    for loads in [false, true] {
        let open = registers(run(loads, 2));
        assert_eq!(open, [What::Register(0), What::Flop(2)], "{loads}");
        assert_eq!(run(loads, 3).is_ok(), !loads);
    }
}

/// Latch 8 stands for latch 4, and both start at 0. Latches 9 and 5, which are not equal before the first edge, set
/// them without one. Latch 7 collects latch 8 with latch 6, which starts at 1, and gold collects the same
/// with a start at 0. So after a step without an edge the netlist collects a 1 at the first edge and keeps it.
#[test]
fn a_copy_that_is_read_after_a_step_without_an_edge_broke_it() {
    let mut g = G::new(3, 10);
    let (rst, edge) = (G::input(RST), G::input(EDGE));
    // The own bit, the one that sets it, the start, and what collects them, with the bit that it reads.
    for (own, set) in [(0, 1), (4, 5), (8, 9)] {
        let (q, s) = (g.latch(own), g.latch(set));
        let load = g.and(q, rst ^ 1);
        let next = mux(&mut g, edge, load, q);
        g.0.latches[own as usize].next = mux(&mut g, s, TRUE, next);
        let load = g.and(s, rst ^ 1);
        g.0.latches[set as usize].next = mux(&mut g, edge, load, s);
        g.0.latches[set as usize].reset = s;
    }
    for (read, start, all, first) in [(0, 2, 3, FALSE), (8, 6, 7, TRUE)] {
        let (q, s, m) = (g.latch(read), g.latch(start), g.latch(all));
        let load = g.and(s, rst ^ 1);
        g.0.latches[start as usize].next = mux(&mut g, edge, load, s);
        g.0.latches[start as usize].reset = first;
        let both = g.and(q, s);
        let load = g.and(m ^ 1, both ^ 1) ^ 1;
        g.0.latches[all as usize].next = mux(&mut g, edge, load, m);
    }
    let register = |latch, has_init| Register {
        latch,
        undefined: FALSE,
        has_init,
    };
    let claims = Claims {
        reset_steps: 2,
        ports: vec![1],
        register_bits: 4,
        resets: vec![(rst, true)],
        compares: vec![Compare {
            kind: Compared::Output(0),
            gold: g.latch(3),
            undefined: FALSE,
            netlist: g.latch(7),
        }],
        registers: vec![
            register(0, true),
            register(1, false),
            register(2, true),
            register(3, true),
        ],
        clocks: vec![edge],
        clocked: (0..10).map(|l| (l, 0)).collect(),
        ..Claims::default()
    };
    let to = |l| Entry::Latch(l, false);
    let cert = Certificate {
        map: [4, 5, 6, 7].map(|l| Some(to(l))).to_vec(),
        flops: vec![(8, to(4)), (9, to(5))],
        ..Certificate::default()
    };
    assert_eq!(registers(decide(g, claims, &cert)), [What::Register(3)]);
}

/// Bits 0 of the two sides start at 0, and the reset sets them without an edge. Bits 1 start at 0 in gold and at 1
/// in the netlist and are cleared at the first edge. A cell reads both: 0 on both sides at the first edge
/// when every step has one, and equal after it, so the registers and the output are right after one edge. A step
/// without an edge before it gives the cell 0 from gold and 1 from the netlist.
fn seen_by_a_cell(edge_at_the_pin: bool) -> (G, Claims, Certificate) {
    let mut g = G::new(3, 4);
    let (rst, edge) = (G::input(RST), G::input(EDGE));
    let mut pins = [FALSE; 2];
    for (side, start) in [(0, FALSE), (2, TRUE)] {
        let (q, y) = (g.latch(side), g.latch(side + 1));
        g.0.latches[side as usize].next = mux(&mut g, rst, TRUE, q);
        g.0.latches[side as usize].reset = FALSE;
        let load = g.and(y, rst ^ 1);
        g.0.latches[side as usize + 1].next = mux(&mut g, edge, load, y);
        g.0.latches[side as usize + 1].reset = start;
        let seen = g.and(q, y);
        pins[side as usize / 2] = if edge_at_the_pin {
            g.and(seen, edge)
        } else {
            seen
        };
    }
    let compare = |kind, gold, netlist| Compare {
        kind,
        gold,
        undefined: FALSE,
        netlist,
    };
    let register = |latch| Register {
        latch,
        undefined: FALSE,
        has_init: true,
    };
    let claims = Claims {
        reset_steps: 1,
        ports: vec![1],
        pin_bits: 1,
        register_bits: 2,
        resets: vec![(rst, true)],
        compares: vec![
            compare(Compared::Output(0), g.latch(0), g.latch(2)),
            compare(Compared::Pin, pins[0], pins[1]),
        ],
        registers: vec![register(0), register(1)],
        cells: vec![Cell {
            inputs: vec![1],
            outputs: vec![G::input(OUT)],
        }],
        clocks: vec![edge],
        clocked: (0..4).map(|l| (l, 0)).collect(),
        ..Claims::default()
    };
    let to = |l| Some(Entry::Latch(l, false));
    let cert = Certificate {
        map: vec![to(2), to(3)],
        ..Certificate::default()
    };
    (g, claims, cert)
}

/// Only a step without an edge makes the pin differ. Everything else holds after the one edge of the phase.
#[test]
fn a_pin_that_differs_only_before_the_first_edge() {
    let (g, claims, cert) = seen_by_a_cell(false);
    let e = decide(g, claims, &cert).err();
    assert_eq!(e, Some(Refusal::Pin(0, What::Compare(1))));
}

/// The phase asks about a pin in a step with the edge, so no pin may read it.
#[test]
fn a_pin_that_reads_the_edge_of_the_one_clock_is_refused() {
    let (g, claims, _) = seen_by_a_cell(true);
    let e = Design::new(g.0, claims).err();
    let why = "a compared bit reads the edge of a clock".to_owned();
    assert_eq!(e, Some(FileError::Claims(why)));
}

fn open(r: Result<Stats, Refusal>) -> Vec<What> {
    match r {
        Err(Refusal::Open(_, w)) => w,
        other => panic!("{other:?}"),
    }
}

/// The claim of a register bit is two, with the edge and without it. A synchronous reset in place of an
/// asynchronous one is wrong without it, and other data is wrong with it. The claim is open in both cases.
#[test]
fn a_claim_is_about_a_step_with_the_edge_and_about_one_without() {
    let run = |asynchronous: bool, same_data: bool| {
        let mut d = Pairs::new(1);
        let (rst, data) = (G::input(RST), G::input(OUT));
        for side in [0, 1] {
            let load = d.g.and(data ^ Lit::from(side == 1 && !same_data), rst ^ 1);
            if side == 0 || asynchronous {
                d.asynchronous(side, 0, (rst, false), load);
            } else {
                d.synchronous(side, 0, load);
            }
        }
        d.run(1, 0, false)
    };
    run(true, true).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(open(run(false, true)), [What::Register(0)]);
    assert_eq!(open(run(true, false)), [What::Register(0)]);
}

/// The same for the entry of a flop, and for a fact: each is kept at an edge and broken without one.
#[test]
fn an_entry_and_a_fact_that_a_step_without_an_edge_does_not_keep() {
    // Latch 0 is gold. Latch 1 stands for it, latch 2 for latch 1, and the output shows latch 2.
    let entry = |right: bool| {
        let mut g = G::new(3, 3);
        let (rst, edge, d) = (G::input(RST), G::input(EDGE), G::input(OUT));
        for k in [0, 1, 2] {
            let q = g.latch(k);
            let load = g.and(d, rst ^ 1);
            let next = mux(&mut g, edge, load, q);
            let clear = if k == 2 && !right { FALSE } else { rst };
            g.0.latches[k as usize].next = g.and(next, clear ^ 1);
            g.0.latches[k as usize].reset = q;
        }
        let claims = Claims {
            reset_steps: 1,
            ports: vec![1],
            register_bits: 1,
            resets: vec![(rst, true)],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold: g.latch(0),
                undefined: FALSE,
                netlist: g.latch(2),
            }],
            registers: vec![Register {
                latch: 0,
                undefined: FALSE,
                has_init: false,
            }],
            clocks: vec![edge],
            clocked: (0..3).map(|l| (l, 0)).collect(),
            ..Claims::default()
        };
        let cert = Certificate {
            map: vec![Some(Entry::Latch(1, false))],
            flops: vec![(2, Entry::Latch(1, false))],
            ..Certificate::default()
        };
        decide(g, claims, &cert)
    };
    entry(true).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(open(entry(false)), [What::Flop(2)]);
    // The fact says that latch 0 is 0. It loads 0 at an edge, and the input sets it without one.
    let fact = |set: bool| {
        let mut g = G::new(3, 1);
        let (edge, d) = (G::input(EDGE), G::input(OUT));
        let q = g.latch(0);
        let rest = if set { g.and(q ^ 1, d ^ 1) ^ 1 } else { q };
        g.0.latches[0].next = mux(&mut g, edge, FALSE, rest);
        g.0.latches[0].reset = FALSE;
        let claims = Claims {
            reset_steps: 1,
            ports: vec![1],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold: FALSE,
                undefined: FALSE,
                netlist: q,
            }],
            clocks: vec![edge],
            clocked: vec![(0, 0)],
            ..Claims::default()
        };
        let cert = Certificate {
            facts: vec![Fact {
                flops: vec![0],
                values: vec![vec![Some(false)]],
            }],
            ..Certificate::default()
        };
        decide(g, claims, &cert)
    };
    fact(false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(open(fact(true)), [What::Fact(0)]);
}

/// Flop 2 sets the flop of the netlist in a step without an edge only, and a fact says that it is 0. So the claim
/// about a step without an edge rests on the fact, and the one about a step with it does not. Flop 2 starts at 1
/// and is cleared at the first edge: a step without an edge before it makes the two sides differ.
#[test]
fn a_fact_that_only_the_claim_without_the_edge_needs() {
    let run = |start: Lit| {
        let mut g = G::new(3, 3);
        let (rst, edge) = (G::input(RST), G::input(EDGE));
        let q = [0, 1, 2].map(|k| g.latch(k));
        for k in [0, 1] {
            let load = g.and(q[k], rst ^ 1);
            let kept = if k == 0 {
                q[0]
            } else {
                g.and(q[1] ^ 1, q[2] ^ 1) ^ 1
            };
            g.0.latches[k].next = mux(&mut g, edge, load, kept);
            g.0.latches[k].reset = FALSE;
        }
        g.0.latches[2].next = mux(&mut g, edge, FALSE, q[2]);
        g.0.latches[2].reset = start;
        let compare = |kind| Compare {
            kind,
            gold: q[0],
            undefined: FALSE,
            netlist: q[1],
        };
        let claims = Claims {
            reset_steps: 2,
            ports: vec![1],
            pin_bits: 1,
            register_bits: 1,
            resets: vec![(rst, true)],
            compares: vec![compare(Compared::Output(0)), compare(Compared::Pin)],
            registers: vec![Register {
                latch: 0,
                undefined: FALSE,
                has_init: true,
            }],
            cells: vec![Cell {
                inputs: vec![1],
                outputs: vec![G::input(OUT)],
            }],
            clocks: vec![edge],
            clocked: vec![(0, 0), (1, 0), (2, 0)],
            ..Claims::default()
        };
        let cert = Certificate {
            map: vec![Some(Entry::Latch(1, false))],
            facts: vec![Fact {
                flops: vec![2],
                values: vec![vec![Some(false)]],
            }],
            ..Certificate::default()
        };
        decide(g, claims, &cert)
    };
    let ok = run(FALSE).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(ok.on_facts, 2);
    assert_eq!(run(TRUE).err(), Some(Refusal::Pin(0, What::Compare(1))));
}
