//! The checker on designs with several clocks: what the design says about its clocks, claims about every set of
//! edges, and the reset phase without an order.

use sc_equiv_cert::cones::design::{Design, What};
use sc_equiv_cert::cones::file::{
    Cell, Certificate, Choices, Claims, Compare, Compared, Entry, Fact, FileError, Register,
};
use sc_equiv_cert::cones::logic::{FALSE, Lit, Name};
use sc_equiv_cert::cones::order::{Ask, Claim, Edges, Question, Role, settle};
use sc_equiv_cert::cones::{Options, Refusal, Stats, check};

use crate::Dpll;
use crate::cones::G;

fn mux(g: &mut G, s: Lit, t: Lit, e: Lit) -> Lit {
    let (a, b) = (g.and(s, t), g.and(s ^ 1, e));
    g.and(a ^ 1, b ^ 1) ^ 1
}

/// The inputs of [`one_register`]: the data, the reset and the edges of two clocks.
const D: u32 = 0;
const RST: u32 = 1;
const T0: u32 = 2;
const T1: u32 = 3;

/// How a register of [`one_register`] is made.
#[derive(Clone, Copy)]
struct Flop {
    clock: u32,
    /// Whether the reset needs no edge.
    asynchronous: bool,
}

const SYNC: Flop = Flop {
    clock: 0,
    asynchronous: false,
};
const ASYNC: Flop = Flop {
    clock: 0,
    asynchronous: true,
};

/// A register of gold (latch 0) and its flop (latch 1), both with a reset to 0. The output is 0 while the
/// reset is active, so it does not show how the reset acts.
fn one_register(gold: Flop, netlist: Flop) -> (G, Claims) {
    let mut g = G::new(4, 2);
    let rst = G::input(RST);
    let mut outputs = [0; 2];
    for (k, f) in [(0, gold), (1, netlist)] {
        let q = g.latch(k);
        let edge = G::input([T0, T1][f.clock as usize]);
        let next = if f.asynchronous {
            let load = mux(&mut g, edge, G::input(D), q);
            g.and(load, rst ^ 1)
        } else {
            let load = g.and(G::input(D), rst ^ 1);
            mux(&mut g, edge, load, q)
        };
        g.0.latches[k as usize].next = next;
        g.0.latches[k as usize].reset = q;
        outputs[k as usize] = g.and(q, rst ^ 1);
    }
    let claims = Claims {
        reset_steps: 1,
        ports: vec![1],
        register_bits: 1,
        resets: vec![(rst, true)],
        compares: vec![Compare {
            kind: Compared::Output(0),
            gold: outputs[0],
            undefined: 0,
            netlist: outputs[1],
        }],
        registers: vec![Register {
            latch: 0,
            undefined: 0,
            has_init: false,
        }],
        clocks: vec![G::input(T0), G::input(T1)],
        clocked: vec![(0, gold.clock), (1, netlist.clock)],
        ..Claims::default()
    };
    (g, claims)
}

fn to(latch: u32) -> Certificate {
    Certificate {
        map: vec![Some(Entry::Latch(latch, false))],
        ..Certificate::default()
    }
}

fn run((g, claims): (G, Claims), cert: &Certificate) -> Result<Stats, Refusal> {
    let design = Design::new(g.0, claims).unwrap_or_else(|e| panic!("{e}"));
    let opts = Options {
        threads: 1,
        ..Options::default()
    };
    check(&design, cert, &Dpll::default(), &opts)
}

fn open(r: Result<Stats, Refusal>) -> Vec<What> {
    match r {
        Err(Refusal::Open(_, w)) => w,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_flop_needs_the_clock_of_its_register() {
    let ok = run(one_register(SYNC, SYNC), &to(1)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((ok.points, ok.needs), (2, vec![0, 0]));
    let other = Flop { clock: 1, ..SYNC };
    let w = open(run(one_register(SYNC, other), &to(1)));
    assert_eq!(w, [What::Register(0)]);
}

/// The two next values are one function in a step with an edge. Without one only the asynchronous reset acts.
#[test]
fn a_synchronous_reset_is_no_asynchronous_one() {
    run(one_register(ASYNC, ASYNC), &to(1)).unwrap_or_else(|e| panic!("{e}"));
    for (a, b) in [(ASYNC, SYNC), (SYNC, ASYNC)] {
        let w = open(run(one_register(a, b), &to(1)));
        assert_eq!(w, [What::Register(0)]);
    }
}

#[test]
fn the_design_has_to_say_which_clock_a_latch_is_on() {
    let refused = |change: &dyn Fn(&mut Claims)| {
        let (g, mut claims) = one_register(SYNC, SYNC);
        change(&mut claims);
        match Design::new(g.0, claims) {
            Err(FileError::Claims(why)) => why,
            other => panic!("{other:?}"),
        }
    };
    let own = "is no input of its own";
    let edge = |n: usize| format!("the edge of clock {n} {own}");
    assert_eq!(refused(&|c| c.clocks[1] = c.clocks[0]), edge(1));
    assert_eq!(refused(&|c| c.clocks[1] ^= 1), edge(1));
    assert_eq!(refused(&|c| c.clocks[1] = G::input(RST)), edge(1));
    assert_eq!(refused(&|c| c.clocks[0] = c.compares[0].gold), edge(0));
    assert_eq!(refused(&|c| c.undefined = vec![G::input(T1)]), edge(1));
    let none = "latch 1 is on no clock";
    assert_eq!(refused(&|c| c.clocked.truncate(1)), none);
    let two = "latch 1 is on no clock, or on two";
    assert_eq!(refused(&|c| c.clocked.push((1, 0))), two);
    assert_eq!(refused(&|c| c.clocked[1].1 = 2), two);
    assert_eq!(
        refused(&|c| c.clocked[1].1 = 1),
        "latch 1 reads the edge of a clock that it is not on"
    );
    // The own edge and another one.
    let (mut g, claims) = one_register(SYNC, SYNC);
    let next = g.0.latches[1].next;
    g.0.latches[1].next = g.and(next, G::input(T1));
    let e = Design::new(g.0, claims).err();
    let why = "latch 1 reads the edge of a clock that it is not on".to_owned();
    assert_eq!(e, Some(FileError::Claims(why)));
    assert_eq!(
        refused(&|c| c.registers[0].undefined = G::input(T1)),
        "latch 0 reads the edge of a clock that it is not on"
    );
    assert_eq!(
        refused(&|c| c.clocks.clear()),
        "a latch is on a clock, and there is none"
    );
    for of in [0, 1, 2] {
        let why = refused(&|c| {
            let c = &mut c.compares[0];
            *[&mut c.gold, &mut c.undefined, &mut c.netlist][of] = G::input(T0);
        });
        assert_eq!(why, "a compared bit reads the edge of a clock");
    }
}

#[test]
fn the_list_of_the_clocks_is_read_back() {
    let (_, claims) = one_register(SYNC, SYNC);
    let mut text = Vec::new();
    claims.write(&mut text).unwrap_or_else(|e| panic!("{e}"));
    let text = String::from_utf8_lossy(&text).into_owned();
    assert!(
        text.contains("\nclock 6\nclock 8\nclocked 0 0\nclocked 1 0\nend"),
        "{text}"
    );
    let read = Claims::read(text.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(read, claims);
    let bad = text.replace("clocked 1 0", "clocked 1");
    assert!(Claims::read(bad.as_bytes()).is_err());
}

/// Gold can choose an undefined bit by its state and inputs. The edges of the step are neither.
#[test]
fn a_chosen_value_reads_no_edge() {
    let (g, mut claims) = one_register(SYNC, SYNC);
    // The data stands for an undefined bit that nothing of the netlist reads.
    let mut g = g;
    g.0.latches[1].next = g.latch(1);
    claims.undefined = vec![G::input(D)];
    let with = |leaf: Name| {
        let (mut h, _) = one_register(SYNC, SYNC);
        h.0.clone_from(&g.0);
        let cert = Certificate {
            choices: Choices {
                leaves: vec![leaf],
                gates: vec![],
                bits: vec![(D, 2)],
            },
            ..to(1)
        };
        run((h, claims.clone()), &cert)
    };
    assert!(matches!(with(Name::Input(RST, 0)), Err(Refusal::Open(..))));
    match with(Name::Input(T0, 0)) {
        Err(Refusal::File(FileError::Certificate(why))) => {
            assert!(why.contains("leaf 0 of the choices"), "{why}");
        }
        other => panic!("{other:?}"),
    }
}

/// A register that is 0 at the start of gold only and keeps its value: the reset takes both to 0 with
/// an edge of their clock.
fn set_by_the_reset(steps: u32) -> (G, Claims) {
    let (mut g, mut claims) = one_register(SYNC, SYNC);
    for k in [0, 1] {
        let q = g.latch(k);
        let keep = g.and(q, G::input(RST) ^ 1);
        g.0.latches[k as usize].next = mux(&mut g, G::input(T0), keep, q);
    }
    g.0.latches[0].reset = FALSE;
    claims.registers[0].has_init = true;
    claims.reset_steps = steps;
    (g, claims)
}

#[test]
fn the_reset_phase_needs_an_edge_of_the_clock() {
    let ok = run(set_by_the_reset(1), &to(1)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(ok.needs, [1, 0]);
    let e = run(set_by_the_reset(0), &to(1)).err();
    assert_eq!(e, Some(Refusal::Reset(1, vec![What::Register(0)])));
    // Without the level of the reset nothing makes the two equal.
    let (g, mut claims) = set_by_the_reset(3);
    claims.resets.clear();
    let e = run((g, claims), &to(1)).err();
    assert_eq!(e, Some(Refusal::Reset(1, vec![What::Register(0)])));
}

/// A flop of the netlist with an entry has any start of its own. After the reset the two are equal, but
/// a cell reads them before it.
#[test]
fn a_flop_with_an_entry_is_not_equal_before_its_edge() {
    let design = |with_cell: bool| {
        let mut g = G::new(4, 3);
        let [rst, edge, out, other] = [0, 1, 2, 3].map(G::input);
        for k in 0..3 {
            let q = g.latch(k);
            let keep = g.and(q, rst ^ 1);
            let next = mux(&mut g, edge, keep, q);
            g.0.latches[k as usize].next = next;
            g.0.latches[k as usize].reset = q;
        }
        let compare = |kind, g: &G| Compare {
            kind,
            gold: g.latch(0),
            undefined: 0,
            netlist: g.latch(2),
        };
        let mut claims = Claims {
            reset_steps: 1,
            ports: vec![1],
            register_bits: 1,
            resets: vec![(rst, true)],
            compares: vec![compare(Compared::Output(0), &g)],
            registers: vec![Register {
                latch: 0,
                undefined: 0,
                has_init: false,
            }],
            clocks: vec![edge, other],
            clocked: vec![(0, 0), (1, 0), (2, 0)],
            ..Claims::default()
        };
        if with_cell {
            claims.pin_bits = 1;
            claims.compares.push(compare(Compared::Pin, &g));
            claims.cells.push(Cell {
                inputs: vec![1],
                outputs: vec![out],
            });
        }
        (g, claims)
    };
    let cert = Certificate {
        flops: vec![(2, Entry::Latch(1, false))],
        ..to(1)
    };
    let ok = run(design(false), &cert).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((ok.points, ok.needs), (3, vec![1, 0]));
    let e = run(design(true), &cert).err();
    assert_eq!(e, Some(Refusal::Pins(What::Compare(1))));
}

/// The reset takes the flop to 0, where it stays. The fact says so, and the netlist shows the flop where gold
/// has 0. Before the first edge the fact does not hold, and a cell that reads the flop sees it.
#[test]
fn a_fact_waits_for_the_edge_of_its_flops() {
    let design = |with_cell: bool, with_reset: bool| {
        let mut g = G::new(4, 1);
        let [rst, edge, out, other] = [0, 1, 2, 3].map(G::input);
        let f = g.latch(0);
        let keep = g.and(f, rst ^ 1);
        g.0.latches[0].next = mux(&mut g, edge, keep, f);
        g.0.latches[0].reset = f;
        let compare = |kind| Compare {
            kind,
            gold: FALSE,
            undefined: 0,
            netlist: f,
        };
        let mut claims = Claims {
            reset_steps: 1,
            ports: vec![1],
            compares: vec![compare(Compared::Output(0))],
            clocks: vec![edge, other],
            clocked: vec![(0, 0)],
            ..Claims::default()
        };
        if with_reset {
            claims.resets = vec![(rst, true)];
        }
        if with_cell {
            claims.pin_bits = 1;
            claims.compares.push(compare(Compared::Pin));
            claims.cells.push(Cell {
                inputs: vec![1],
                outputs: vec![out],
            });
        }
        (g, claims)
    };
    let cert = Certificate {
        facts: vec![Fact {
            flops: vec![0],
            values: vec![vec![Some(false)]],
        }],
        ..Certificate::default()
    };
    let ok = run(design(false, true), &cert).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((ok.points, ok.on_facts, ok.needs), (2, 2, vec![1, 0]));
    let e = run(design(false, false), &cert).err();
    assert_eq!(e, Some(Refusal::Reset(1, vec![What::Fact(0)])));
    let e = run(design(true, true), &cert).err();
    assert_eq!(e, Some(Refusal::Pins(What::Compare(1))));
}

// ---------------------------------------------------------------------- the rule

/// A claim of a model of the phase: the clock whose edge makes it anew, or every step, and the
/// members that it reads. A member is right after such a step when all of these are right before it.
/// After any other step it is right when it was, and all of `keeps` were.
#[derive(Clone, Debug)]
struct Node {
    role: Role,
    clock: Option<u32>,
    reads: Vec<usize>,
    keeps: Vec<usize>,
    start: bool,
}

struct Nodes(Vec<Node>);

impl Nodes {
    fn claims(&self) -> Vec<Claim> {
        let of = |n: &Node| Claim {
            role: n.role,
            edges: n.clock.map_or(Edges::Many, Edges::One),
            start: n.start,
            proved: true,
        };
        self.0.iter().map(of).collect()
    }

    /// Whether node `k` is right after a step from the state `now` with the edges `edges`.
    fn after(&self, k: usize, now: &[bool], edges: u32) -> bool {
        let n = &self.0[k];
        let made = n.clock.is_none_or(|c| edges >> c & 1 == 1);
        if made {
            n.reads.iter().all(|r| now[*r])
        } else {
            now[k] && n.keeps.iter().all(|r| now[*r])
        }
    }

    /// The members that are right in every state after the phase, and whether a pin is wrong in some step.
    /// It goes through all orders.
    fn exact(&self, clocks: u32, steps: u32) -> (Vec<bool>, bool) {
        let member = |k: &usize| self.0[*k].role == Role::Member;
        let mut seen = std::collections::BTreeSet::new();
        let start: Vec<bool> = self.0.iter().map(|n| n.start).collect();
        let mut stack = vec![(start, vec![0u32; clocks as usize])];
        let (mut holds, mut wrong) = (vec![true; self.0.len()], false);
        while let Some(at) = stack.pop() {
            if !seen.insert(at.clone()) {
                continue;
            }
            let (now, counts) = at;
            if counts.iter().all(|c| *c >= steps) {
                for k in (0..now.len()).filter(member) {
                    holds[k] &= now[k];
                }
                continue;
            }
            for (k, n) in self.0.iter().enumerate() {
                wrong |= n.role == Role::Pin && !self.after(k, &now, u32::MAX);
            }
            for edges in 0..1u32 << clocks {
                let next = (0..now.len()).map(|k| member(&k) && self.after(k, &now, edges));
                let count = |(c, n): (usize, &u32)| (n + (edges >> c & 1)).min(steps);
                let counts = counts.iter().enumerate().map(count).collect();
                stack.push((next.collect(), counts));
            }
        }
        (holds, wrong)
    }
}

impl Ask for Nodes {
    type Error = ();

    fn reads_outside(&mut self, inside: &[bool]) -> Vec<bool> {
        let reads = |n: &Node| n.reads.iter().chain(&n.keeps).any(|r| !inside[*r]);
        self.0.iter().map(reads).collect()
    }

    /// The worst case: every member outside is wrong.
    fn ask(&mut self, q: &Question<'_>) -> Result<Vec<bool>, ()> {
        let edges: Vec<u32> = match q.edge {
            Some(c) => vec![1 << c],
            None => vec![0, u32::MAX],
        };
        let holds = |k: &usize| edges.iter().all(|e| self.after(*k, q.inside, *e));
        Ok(q.claims.iter().map(holds).collect())
    }
}

fn member(clock: u32, reads: &[usize], start: bool) -> Node {
    Node {
        role: Role::Member,
        clock: Some(clock),
        reads: reads.to_vec(),
        keeps: vec![],
        start,
    }
}

fn after(nodes: Vec<Node>, steps: u32, most: u32) -> (Vec<usize>, Vec<usize>, Vec<u32>) {
    let mut n = Nodes(nodes);
    let claims = n.claims();
    let s = settle(&claims, (2, steps, most), &mut n).unwrap_or_else(|()| panic!("no answer"));
    (s.open, s.pins, s.needs)
}

/// A chain on one clock is right after as many edges as it is long. One that goes to another clock is
/// never right for sure: all edges of its clock can come first.
#[test]
fn a_chain_counts_inside_one_clock_only() {
    let same = || vec![member(0, &[], false), member(0, &[0], false)];
    assert_eq!(after(same(), 2, 2), (vec![], vec![], vec![2, 0]));
    assert_eq!(after(same(), 1, 1), (vec![1], vec![], vec![1, 0]));
    assert_eq!(after(same(), 1, 9), (vec![1], vec![], vec![2, 0]));
    let across = || vec![member(1, &[], false), member(0, &[0], false)];
    assert_eq!(after(across(), 7, 99), (vec![1], vec![], vec![0, 1]));
    let mut n = Nodes(across());
    let claims = n.claims();
    let s = settle(&claims, (2, 7, 99), &mut n);
    assert_eq!(s.map(|s| s.never), Ok(vec![1]));
    let (holds, _) = Nodes(across()).exact(2, 7);
    assert_eq!(holds, [true, false]);
}

/// A member that any step makes right, by an asynchronous reset for example, is right before the second
/// edge of every clock. Without a phase it is not right, and a phase of one edge each is enough.
#[test]
fn a_chain_can_wait_for_a_step() {
    let mut nodes = vec![member(1, &[], false), member(0, &[0], false)];
    nodes[0].clock = None;
    let run = |steps, most| {
        let mut n = Nodes(nodes.clone());
        let claims = n.claims();
        settle(&claims, (2, steps, most), &mut n).unwrap_or_else(|()| panic!("no answer"))
    };
    for (steps, open) in [(1, vec![1]), (2, vec![])] {
        assert_eq!(run(steps, steps).open, open);
        let holds = Nodes(nodes.clone()).exact(2, steps).0;
        assert_eq!(holds, [true, open.is_empty()]);
    }
    let s = run(0, 9);
    assert_eq!((s.open, s.needs, s.never), (vec![0, 1], vec![2, 1], vec![]));
    let s = run(0, 0);
    assert_eq!((s.open, s.never), (vec![0, 1], vec![0, 1]));
}

/// A member that is right at the start and reads one that is not can become wrong, and so can those
/// that read it.
#[test]
fn a_right_start_has_to_stay() {
    let nodes = vec![
        member(1, &[1], true),
        member(0, &[], false),
        member(0, &[0], true),
    ];
    assert_eq!(Nodes(nodes.clone()).exact(2, 1).0, [false, true, false]);
    assert_eq!(after(nodes, 1, 1).0, [0, 2]);
}

/// An edge makes the first member right, and a step without one can make it wrong again: an asynchronous
/// reset that comes from the second one, for example.
#[test]
fn a_member_that_does_not_stay_right_is_open() {
    let mut nodes = vec![member(0, &[], false), member(1, &[1], false)];
    nodes[0].keeps = vec![1];
    assert_eq!(Nodes(nodes.clone()).exact(2, 1).0, [false, false]);
    assert_eq!(after(nodes, 1, 1).0, [0, 1]);
}

#[test]
fn a_pin_has_to_hold_in_every_step() {
    let pin = |reads: &[usize]| Node {
        role: Role::Pin,
        clock: None,
        reads: reads.to_vec(),
        keeps: vec![],
        start: false,
    };
    let nodes = |start| vec![member(0, &[], start), pin(&[0])];
    assert_eq!(after(nodes(true), 1, 1).1, [] as [usize; 0]);
    assert_eq!(after(nodes(false), 1, 1).1, [1]);
    // Without a phase there is no step before the member holds, and it does not.
    assert_eq!(after(nodes(false), 0, 0), (vec![0], vec![], vec![0, 0]));
}

/// Random members against all orders of the edges. What is not called open is right after the phase.
#[test]
fn a_member_that_is_not_open_is_right_after_every_order() {
    let mut at = 1u64;
    let mut below = |n: u64| {
        at = at
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (at >> 33) % n
    };
    // Right by the exact answer, those of them that are open, wrong, and the runs with a wrong pin.
    let (mut right, mut open, mut wrong, mut pins, mut later) = (0, 0, 0, 0, 0);
    for case in 0..4000 {
        let n = 2 + below(4);
        let nodes: Vec<Node> = (0..n)
            .map(|k| {
                let mut some = |one_in: u64| -> Vec<usize> {
                    { 0..n }
                        .filter(|_| below(one_in) == 0)
                        .filter_map(|r| usize::try_from(r).ok())
                        .collect()
                };
                let (reads, keeps) = (some(4), some(12));
                let is_pin = k == n - 1 && below(3) == 0;
                Node {
                    role: if is_pin { Role::Pin } else { Role::Member },
                    clock: (below(5) > 0 && !is_pin).then(|| u32::try_from(below(2)).unwrap_or(0)),
                    reads,
                    keeps,
                    start: below(2) == 0,
                }
            })
            .collect();
        // No claim is about a pin.
        let is_pin = |k: usize| nodes[k].role == Role::Pin;
        let mut nodes = Nodes(
            nodes
                .clone()
                .into_iter()
                .map(|mut n| {
                    n.reads.retain(|r| !is_pin(*r));
                    n.keeps.retain(|r| !is_pin(*r));
                    n
                })
                .collect(),
        );
        let steps = 1 + u32::try_from(below(3)).unwrap_or(0);
        let (holds, bad) = nodes.exact(2, steps);
        let claims = nodes.claims();
        let s = settle(&claims, (2, steps, steps), &mut nodes);
        let s = s.unwrap_or_else(|()| panic!("no answer"));
        assert_eq!(bad, !s.pins.is_empty(), "case {case}: {:?}", nodes.0);
        pins += u32::from(bad);
        if bad {
            continue;
        }
        later += u32::from(s.needs.iter().any(|k| *k > 1));
        for (k, holds) in holds
            .iter()
            .enumerate()
            .filter(|x| claims[x.0].role == Role::Member)
        {
            let is_open = s.open.contains(&k);
            assert!(
                is_open || *holds,
                "case {case}: member {k} of {:?}",
                nodes.0
            );
            right += u32::from(*holds);
            open += u32::from(*holds && is_open);
            wrong += u32::from(!holds);
        }
    }
    println!("right {right} open {open} wrong {wrong} pins {pins} later {later}");
    assert!(right > 1000 && wrong > 500 && pins > 100 && later > 50);
    // What the rule misses: a member that several steps on both clocks make right in every order.
    assert!(open * 20 < right, "{open} of {right}");
}
