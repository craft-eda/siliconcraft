//! The checker of a proof by cones on designs and proofs that are written by hand: each rule, each part
//! of the design and of the certificate, with a seeded error that has to be refused.
//!
//! `sc-equiv` runs the same checker on random modules with random errors against the exact answer
//! (`tests/it/cones_random.rs` there).

use sc_equiv_cert::aiger::{Aig, Latch};
use sc_equiv_cert::cones::design::{Design, What};
use sc_equiv_cert::cones::file::{
    Adder, Cell, Certificate, Choices, Claims, Compare, Compared, Cut, Entry, FileError, Linear,
    Parity, Register, Rule, Section, Step, Word,
};
use sc_equiv_cert::cones::logic::{Lit, Name, TRUE};
use sc_equiv_cert::cones::{Options, Refusal, Stats, check};
use sc_equiv_cert::solver::{Answer, Cnf, SolveError, Solver};

use crate::Dpll;

// ---------------------------------------------------------------------- the builders

/// A graph of ANDs over `inputs` inputs and `latches` latches.
pub(crate) struct G(pub(crate) Aig);

impl G {
    pub(crate) fn new(inputs: u32, latches: usize) -> G {
        G(Aig {
            inputs,
            latches: vec![Latch { next: 0, reset: 0 }; latches],
            ..Aig::default()
        })
    }
    pub(crate) fn input(k: u32) -> Lit {
        2 * (1 + k)
    }
    pub(crate) fn latch(&self, k: u32) -> Lit {
        2 * (self.0.first_latch() + k)
    }
    pub(crate) fn and(&mut self, a: Lit, b: Lit) -> Lit {
        self.0.ands.push([a, b]);
        2 * self.0.maxvar()
    }
    pub(crate) fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        let (p, q) = (self.and(a, b ^ 1), self.and(a ^ 1, b));
        self.and(p ^ 1, q ^ 1) ^ 1
    }
}

/// A section under construction.
#[derive(Default)]
pub(crate) struct S(pub(crate) Section);

impl S {
    pub(crate) fn leaves(names: &[Name]) -> S {
        S(Section {
            leaves: names.to_vec(),
            ..Section::default()
        })
    }
    pub(crate) fn inputs(n: u32) -> S {
        S::leaves(&(0..n).map(|k| Name::Input(k, 0)).collect::<Vec<_>>())
    }
    pub(crate) fn leaf(k: u32) -> Lit {
        2 * (1 + k)
    }
    pub(crate) fn gate(&mut self, xor: bool, a: Lit, b: Lit) -> Lit {
        self.0.gates.push((xor, [a, b]));
        2 * u32::try_from(self.0.leaves.len() + self.0.gates.len()).unwrap()
    }
    pub(crate) fn and(&mut self, a: Lit, b: Lit) -> Lit {
        self.gate(false, a, b)
    }
    pub(crate) fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        self.gate(true, a, b)
    }
    pub(crate) fn step(&mut self, a: Lit, b: Lit, by: Rule) {
        self.0.steps.push(Step { a, b, by });
    }
}

const fn n(l: Lit) -> u32 {
    l >> 1
}

/// The design with no register whose outputs are the pairs (gold, netlist).
fn outputs(g: G, pairs: &[(Lit, Lit)]) -> Design {
    let compares = pairs.iter().map(|(gold, netlist)| Compare {
        kind: Compared::Output(0),
        gold: *gold,
        undefined: 0,
        netlist: *netlist,
    });
    let claims = Claims {
        undefined: Vec::new(),
        ports: vec![u32::try_from(pairs.len()).unwrap()],
        compares: compares.collect(),
        ..Claims::default()
    };
    Design::new(g.0, claims).unwrap()
}

fn one(section: Section) -> Certificate {
    Certificate {
        choices: Choices::default(),
        map: Vec::new(),
        flops: vec![],
        facts: vec![],
        sections: vec![section],
    }
}

/// The answer of the checker, the same with one thread and with three and after a file.
pub(crate) fn verdict(d: &Design, c: &Certificate) -> Result<Stats, Refusal> {
    let mut file = Vec::new();
    c.write(&mut file).unwrap();
    assert_eq!(Certificate::read(&file[..]).as_ref(), Ok(c));
    let [a, b] = [1, 3].map(|threads| {
        let opts = Options {
            threads,
            ..Options::default()
        };
        check(d, c, &Dpll::default(), &opts)
    });
    assert_eq!(a, b);
    a
}

/// The certificate with one change is refused, and the reason holds `why`.
pub(crate) fn refused(
    d: &Design,
    c: &Certificate,
    why: &str,
    change: impl FnOnce(&mut Certificate),
) {
    let mut wrong = c.clone();
    change(&mut wrong);
    assert_ne!(wrong, *c, "{why}: nothing was changed");
    let e = verdict(d, &wrong).expect_err(why);
    assert!(e.to_string().contains(why), "`{e}` does not say `{why}`");
}

// ---------------------------------------------------------------------- the rules

/// `(a & b) & c & d` against `a & (b & c) & d`: a match over the points, then the structure above it.
fn products() -> (Design, Certificate) {
    let mut g = G::new(4, 0);
    let [a, b, c, d] = [0, 1, 2, 3].map(G::input);
    let p = g.and(a, b);
    let p = g.and(p, c);
    let gold = g.and(p, d);
    let q = g.and(b, c);
    let q = g.and(a, q);
    let netlist = g.and(q, d);
    let mut s = S::inputs(4);
    let [a, b, c, d] = [0, 1, 2, 3].map(S::leaf);
    let p0 = s.and(a, b);
    let p1 = s.and(p0, c);
    let x = s.and(p1, d);
    let q0 = s.and(b, c);
    let q1 = s.and(a, q0);
    let y = s.and(q1, d);
    s.0.cuts.push(Cut {
        points: vec![n(a), n(b), n(c)],
        gates: [vec![n(q0), n(q1)], vec![n(p0), n(p1)]],
    });
    s.step(q1, p1, Rule::Table(0));
    s.step(y, x, Rule::Hash(n(x)));
    (outputs(g, &[(gold, netlist)]), one(s.0))
}

#[test]
fn a_table_and_a_structure_are_repeated() {
    let (d, c) = products();
    let s = verdict(&d, &c).unwrap();
    assert_eq!((s.points, s.folded, s.steps, s.asked), (1, 0, 2, 0));

    // The match is gone, so the structure above it is not equal.
    refused(&d, &c, "step 0 does not follow by Hash", |c| {
        c.sections[0].steps.remove(0);
    });
    // The structure rests on a later step.
    refused(&d, &c, "step 0 does not follow by Hash", |c| {
        c.sections[0].steps.swap(0, 1);
    });
    // Another gate has another structure.
    refused(&d, &c, "step 1 does not follow by Hash", |c| {
        c.sections[0].steps[1].by = Rule::Hash(5);
    });
    refused(&d, &c, "step 1 does not follow by Hash(0)", |c| {
        c.sections[0].steps[1].by = Rule::Hash(0);
    });
    refused(&d, &c, "step 1 does not follow by Hash", |c| {
        c.sections[0].steps[1].a ^= 1;
    });
    // A table that does not say so is left to the solver, and the pair is wrong.
    refused(&d, &c, "the solver refutes step 0", |c| {
        c.sections[0].steps.truncate(1);
        c.sections[0].steps[0].b ^= 1;
    });
    refused(&d, &c, "makes a node equal to its complement", |c| {
        let s = c.sections[0].steps[0];
        c.sections[0].steps.push(Step { b: s.b ^ 1, ..s });
    });
    // The graph of the proof is of another function: its claim is another one.
    refused(&d, &c, "1 claims are not proved: compared bit 0", |c| {
        c.sections[0].gates[3].1 = [S::leaf(1), S::leaf(1)];
        c.sections[0].steps.clear();
    });
    refused(&d, &c, "1 claims are not proved", |c| {
        c.sections[0].leaves[0] = Name::Input(0, 1);
    });
    refused(&d, &c, "1 claims are not proved", |c| c.sections.clear());
    refused(&d, &c, "1 claims are not proved", |c| {
        c.sections[0].reset_step = Some(0);
    });
}

/// A cut that lost a point or a gate proves nothing; the solver decides the pair.
#[test]
fn a_short_cut_goes_to_the_solver() {
    let (d, c) = products();
    for spoil in [
        |c: &mut Cut| _ = c.points.pop(),
        |c: &mut Cut| _ = c.gates[0].remove(0),
        |c: &mut Cut| _ = c.gates[1].remove(0),
        |c: &mut Cut| c.points = vec![1; 7],
    ] {
        let mut c = c.clone();
        spoil(&mut c.sections[0].cuts[0]);
        assert_eq!(verdict(&d, &c).unwrap().asked, 1);
        // The same cut for a pair that is not equal.
        c.sections[0].steps.truncate(1);
        c.sections[0].steps[0].b = S::leaf(0);
        let e = verdict(&d, &c).unwrap_err();
        assert!(e.to_string().contains("refutes step 0"), "{e}");
    }
}

/// A solver that gives no checked answer.
struct Without(Result<Answer, SolveError>);
impl Solver for Without {
    fn solve(&self, _: &Cnf, _: usize) -> Result<Answer, SolveError> {
        self.0.clone()
    }
}

/// Claims by the solver: the first one is needed for the second, and both are in one question.
#[test]
fn a_step_by_the_solver_is_asked() {
    let (d, mut c) = products();
    for s in &mut c.sections[0].steps {
        s.by = Rule::Sat;
    }
    let s = verdict(&d, &c).unwrap();
    assert_eq!((s.asked, s.calls, s.again), (2, 1, 0));
    // The second alone is asked over the leaves, and is right too.
    let mut alone = c.clone();
    alone.sections[0].steps.remove(0);
    assert_eq!(verdict(&d, &alone).unwrap().asked, 1);
    // A wrong claim, first, last, or behind another wrong one.
    for (at, b) in [(0, S::leaf(0)), (1, S::leaf(3)), (1, TRUE)] {
        refused(&d, &c, &format!("the solver refutes step {at}"), |c| {
            c.sections[0].steps[at].b = b;
        });
    }

    let no_proof = SolveError::Tool("lrat-trim did not verify the proof".to_owned());
    for (answer, want) in [
        (Err(no_proof.clone()), Refusal::Solve(no_proof)),
        (
            Err(SolveError::Stopped),
            Refusal::Solve(SolveError::Stopped),
        ),
        (
            Ok(Answer::Sat),
            Refusal::Proof(0, "the solver refutes step 0".to_owned()),
        ),
    ] {
        let r = check(&d, &c, &Without(answer), &Options::default());
        assert_eq!(r, Err(want));
    }
}

/// `((a ^ b) ^ c) ^ e & (f & g)` against `((a ^ c) ^ b) ^ (e & f) & g`, with the products of the two sides
/// left to the solver.
#[test]
fn a_parity_is_added_up() {
    let mut g = G::new(6, 0);
    let [a, b, c, e, f, h] = [0, 1, 2, 3, 4, 5].map(G::input);
    let mut side = |x, y, z, p: [Lit; 3]| {
        let t = g.xor(x, y);
        let t = g.xor(t, z);
        let q = g.and(p[1], p[2]);
        let q = g.and(p[0], q);
        g.xor(t, q)
    };
    let (gold, netlist) = (side(a, b, c, [e, f, h]), side(a, c, b, [h, f, e]));
    let d = outputs(g, &[(gold, netlist)]);

    let mut s = S::inputs(6);
    let [a, b, c, e, f, h] = [0, 1, 2, 3, 4, 5].map(S::leaf);
    let mut side = |x, y, z, p: [Lit; 3]| {
        let t0 = s.xor(x, y);
        let t1 = s.xor(t0, z);
        let q0 = s.and(p[1], p[2]);
        let q1 = s.and(p[0], q0);
        [t0, t1, s.xor(t1, q1), q1]
    };
    let (x, y) = (side(a, b, c, [e, f, h]), side(a, c, b, [h, f, e]));
    let gates = [&x[..3], &y[..3]].concat();
    s.0.parities.push(Parity {
        gates: gates.iter().map(|l| Linear::Xor(n(*l))).collect(),
        rest: vec![[TRUE, x[3]], [TRUE, y[3]]],
    });
    s.step(y[2], x[2], Rule::Parity(0));
    let c = one(s.0);
    let s = verdict(&d, &c).unwrap();
    assert_eq!((s.steps, s.asked), (1, 1));

    refused(&d, &c, "step 0 does not follow by Parity", |c| {
        c.sections[0].parities[0].gates.pop();
    });
    refused(&d, &c, "step 0 does not follow by Parity", |c| {
        c.sections[0].parities[0].rest.pop();
    });
    refused(&d, &c, "step 0 does not follow by Parity", |c| {
        c.sections[0].parities[0].gates[0] = Linear::And(n(x[0]));
    });
    refused(&d, &c, "step 0 does not follow by Parity", |c| {
        c.sections[0].steps[0].b ^= 1;
    });
    // The sum is right for another rest, which is not 0.
    refused(&d, &c, "the solver refutes step 0", |c| {
        c.sections[0].steps[0].b ^= 1;
        c.sections[0].parities[0].rest.push([TRUE, TRUE]);
    });
    // An equation that takes a product out of the rest: the other product alone is not 0.
    refused(&d, &c, "the solver refutes step 0", |c| {
        let s = &mut c.sections[0];
        s.steps[0].b = x[1];
        s.parities[0].rest.remove(0);
        s.parities[0].gates.remove(2);
    });
}

/// The two forms of a multiplexer as an equation, against the values of their gates.
#[test]
fn the_equations_of_a_multiplexer_are_its_function() {
    // `s ? q ^ r : q` is `q ^ s r`, and `s ? !q : q` is `q ^ s`.
    let mut g = G::new(3, 0);
    let [s, q, r] = [0, 1, 2].map(G::input);
    let p = g.xor(q, r);
    let (on, off) = (g.and(s, p), g.and(s ^ 1, q));
    let mux = g.and(on ^ 1, off ^ 1) ^ 1;
    let t = g.and(s, r);
    let want = g.xor(q, t);
    let d = outputs(g, &[(want, mux)]);

    let mut w = S::inputs(3);
    let [s, q, r] = [0, 1, 2].map(S::leaf);
    let p = w.xor(q, r);
    let (on, off) = (w.and(s, p), w.and(s ^ 1, q));
    let mux = w.and(on ^ 1, off ^ 1);
    let t = w.and(s, r);
    let want = w.xor(q, t);
    let equation = Linear::Mux {
        g: n(mux),
        on: n(on),
        off: n(off),
        data: n(p),
    };
    w.0.parities.push(Parity {
        gates: vec![equation, Linear::Xor(n(want)), Linear::And(n(t))],
        rest: vec![],
    });
    w.step(mux ^ 1, want, Rule::Parity(0));
    let c = one(w.0);
    verdict(&d, &c).unwrap();
    for wrong in [
        // The arms change places, the select is another gate, the data is no XOR of an arm.
        Linear::Mux {
            g: n(mux),
            on: n(off),
            off: n(on),
            data: n(p),
        },
        Linear::Mux {
            g: n(mux),
            on: n(t),
            off: n(off),
            data: n(p),
        },
        Linear::Mux {
            g: n(mux),
            on: n(on),
            off: n(off),
            data: n(want),
        },
        Linear::XorOfAnds {
            g: n(mux),
            on: n(on),
            off: n(off),
        },
        Linear::Xor(n(mux)),
    ] {
        refused(&d, &c, "step 0 does not follow by Parity", |c| {
            c.sections[0].parities[0].gates[0] = wrong;
        });
    }
}

/// Two adders of two bits: `s1` and the carry are built apart. The word has the carry of the second as
/// an adder.
fn two_adders() -> (Design, Certificate) {
    let mut g = G::new(4, 0);
    let [a0, a1, b0, b1] = [0, 1, 2, 3].map(G::input);
    let k = g.and(a0, b0);
    let p = g.xor(a1, b1);
    let s1 = g.xor(p, k);
    let (x, y) = (g.and(a1, b1), g.and(p, k));
    let c = g.and(x ^ 1, y ^ 1) ^ 1;
    let q = g.xor(b1, k);
    let t1 = g.xor(a1, q);
    let or = g.and(a1 ^ 1, b1 ^ 1) ^ 1;
    let z = g.and(or, k);
    let e = g.and(x ^ 1, z ^ 1) ^ 1;
    let d = outputs(g, &[(s1, t1), (c, e)]);

    let mut s = S::inputs(4);
    let [a0, a1, b0, b1] = [0, 1, 2, 3].map(S::leaf);
    let s0 = s.xor(a0, b0);
    let k = s.and(a0, b0);
    let p = s.xor(a1, b1);
    let s1 = s.xor(p, k);
    let (x, y) = (s.and(a1, b1), s.and(p, k));
    let c = s.and(x ^ 1, y ^ 1) ^ 1;
    let q = s.xor(b1, k);
    let t1 = s.xor(a1, q);
    let or = s.and(a1 ^ 1, b1 ^ 1) ^ 1;
    let z = s.and(or, k);
    let e = s.and(x ^ 1, z ^ 1) ^ 1;
    let minus_four = [u64::MAX - 3, u64::MAX, u64::MAX, u64::MAX];
    s.0.words.push(Word {
        after: 0,
        bits: vec![[s0, s0], [t1, s1], [e, c]],
        adders: vec![
            Adder {
                carry: false,
                out: s1,
                of: [a1, b1, k],
                gate: n(s1),
                times: [0; 4],
            },
            Adder {
                carry: true,
                out: e,
                of: [a1, b1, k],
                gate: n(e),
                times: [4, 0, 0, 0],
            },
            Adder {
                carry: true,
                out: c,
                of: [a1, b1, k],
                gate: n(c),
                times: minus_four,
            },
        ],
    });
    s.step(t1, s1, Rule::Word(0));
    s.step(e, c, Rule::Word(0));
    (d, one(s.0))
}

#[test]
fn a_word_is_one_integer() {
    let (d, cert) = two_adders();
    let s = verdict(&d, &cert).unwrap();
    assert_eq!((s.steps, s.asked, s.words, s.adders), (2, 0, 1, 3));
    // A leaf, a gate that is no adder, the low bit of the sums and the carry of the second.
    let a0 = S::leaf(0);
    let p = 2 * cert.sections[0].words[0].adders[0].gate - 2;
    let bits = &cert.sections[0].words[0].bits;
    let (s0, e) = (bits[0][0], bits[2][0]);

    let word = |c: &mut Certificate, f: &dyn Fn(&mut Word)| f(&mut c.sections[0].words[0]);
    let not_zero = "are not the difference of its bits";
    // The equation of an adder is 0, so another multiple of it changes nothing.
    let mut more = cert.clone();
    more.sections[0].words[0].adders[1].times[0] = 5;
    verdict(&d, &more).unwrap();
    refused(&d, &cert, not_zero, |c| {
        word(c, &|w| w.adders[1].of[0] ^= 1);
    });
    refused(&d, &cert, not_zero, |c| {
        word(c, &|w| w.adders[1].carry = false);
    });
    refused(&d, &cert, not_zero, |c| {
        word(c, &|w| w.bits[1][0] ^= 1);
        c.sections[0].steps[0].a ^= 1;
    });
    refused(&d, &cert, not_zero, |c| {
        word(c, &|w| _ = w.adders.pop());
        c.sections[0].words[0].bits[2][1] = s0;
        c.sections[0].steps.truncate(1);
    });
    // An equation that is used 0 times is asked too, like any other.
    let no_adder = "of word 0 is none";
    refused(&d, &cert, no_adder, |c| {
        word(c, &|w| w.adders[0].of[2] = a0);
    });
    refused(&d, &cert, no_adder, |c| {
        word(c, &|w| w.adders[0].out ^= 1);
    });
    refused(&d, &cert, "shown by another gate", |c| {
        word(c, &|w| w.adders[0].gate = n(p));
    });
    refused(&d, &cert, "does not follow by Word", |c| {
        c.sections[0].steps[0].b = c.sections[0].steps[1].b;
    });
    refused(&d, &cert, "step 0 does not follow by Word", |c| {
        word(c, &|w| w.after = 1);
    });
    refused(&d, &cert, "with later steps", |c| {
        word(c, &|w| w.after = 3);
        c.sections[0].steps.clear();
    });
    refused(&d, &cert, "without bits, with too many", |c| {
        word(c, &|w| w.bits.resize(257, [0; 2]));
    });
    // A word that says that a carry is a sum of the low bits only: 4 is 0 modulo 4, not modulo 8.
    refused(&d, &cert, not_zero, |c| {
        word(c, &|w| w.bits.push([e, e ^ 1]));
    });
}

// ---------------------------------------------------------------------- registers and the reset phase

const RST: u32 = 0;

/// Gold and the netlist with a register each. `q` loads `(a & b) & c` in one form while the reset is
/// high and `a & q` otherwise, the flop the same in the other form; a cell that is not modelled reads the
/// register, and its output goes to the only output of the design.
fn registers() -> (Aig, Claims, Certificate) {
    // Inputs: the reset, a, b, c, the output of the cell. Latches: gold, the netlist.
    let mut g = G::new(5, 2);
    let [rst, a, b, c, o] = [RST, 1, 2, 3, 4].map(G::input);
    let (q, f) = (g.latch(0), g.latch(1));
    let mut next = |own: Lit, [first, second, last]: [Lit; 3]| {
        let p = g.and(first, second);
        let p = g.and(p, last);
        let e = g.and(a, own);
        let (t, e) = (g.and(rst, p), g.and(rst ^ 1, e));
        g.and(t ^ 1, e ^ 1) ^ 1
    };
    let (gold, netlist) = (next(q, [a, b, c]), next(f, [b, c, a]));
    g.0.latches[0] = Latch {
        next: gold,
        reset: 0,
    };
    // The flop starts at any value.
    g.0.latches[1] = Latch {
        next: netlist,
        reset: f,
    };
    let compare = |kind, gold, netlist| Compare {
        kind,
        gold,
        undefined: 0,
        netlist,
    };
    let claims = Claims {
        undefined: Vec::new(),
        reset_steps: 1,
        ports: vec![1],
        pin_bits: 1,
        register_bits: 1,
        resets: vec![(rst, true)],
        compares: vec![
            compare(Compared::Output(0), o, o),
            compare(Compared::Pin, q ^ 1, f ^ 1),
        ],
        registers: vec![Register {
            latch: 0,
            undefined: 0,
            has_init: false,
        }],
        cells: vec![Cell {
            inputs: vec![1],
            outputs: vec![o],
        }],
        ..Claims::default()
    };
    let proof = |reset_step| {
        let input = |k| Name::Input(k, 0);
        let mut s = S::leaves(&[input(1), input(2), input(3), input(RST), Name::State(1)]);
        s.0.reset_step = reset_step;
        let [a, b, c, rst, f] = [0, 1, 2, 3, 4].map(S::leaf);
        let mut form = |first, second, last| {
            let p = s.and(first, second);
            s.and(p, last)
        };
        let (x, y) = (form(a, b, c), form(b, c, a));
        s.step(y, x, Rule::Sat);
        if reset_step.is_none() {
            let e = s.and(a, f);
            let e = s.and(rst ^ 1, e);
            let (t, u) = (s.and(rst, x), s.and(rst, y));
            let (v, w) = (s.and(t ^ 1, e ^ 1), s.and(u ^ 1, e ^ 1));
            s.step(u, t, Rule::Hash(n(t)));
            s.step(w, v, Rule::Hash(n(v)));
        }
        s.0
    };
    let cert = Certificate {
        choices: Choices::default(),
        map: vec![Some(Entry::Latch(1, false))],
        flops: vec![],
        facts: vec![],
        sections: vec![proof(None), proof(Some(0))],
    };
    // Gold starts at 0 here in some tests, so the first claims of the latch are about its reset value.
    g.0.latches[0].reset = q;
    (g.0, claims, cert)
}

#[test]
fn the_reset_phase_takes_a_register_to_its_flop() {
    let (aig, claims, cert) = registers();
    let d = Design::new(aig.clone(), claims.clone()).unwrap();
    // A register without an initial value starts with its flop: one step decides everything.
    let s = verdict(&d, &cert).unwrap();
    assert_eq!((s.points, s.folded, s.reset_claims), (3, 2, 0));

    // With an initial value it does not, and the pin of the cell shows it in the reset phase.
    let mut c = claims.clone();
    c.registers[0].has_init = true;
    let mut a = aig.clone();
    a.latches[0].reset = 0;
    let e = verdict(&Design::new(a.clone(), c.clone()).unwrap(), &cert);
    assert_eq!(e, Err(Refusal::Pin(0, What::Compare(1))));

    // Without the cell: the register loads the same value in the reset step.
    let q = 2 * a.first_latch();
    c.cells.clear();
    c.pin_bits = 0;
    c.compares.truncate(1);
    c.compares[0].gold = q;
    c.compares[0].netlist = q + 2;
    let d = Design::new(a.clone(), c.clone()).unwrap();
    let s = verdict(&d, &cert).unwrap();
    assert_eq!((s.reset_claims, s.reset_folded, s.calls), (1, 0, 2));

    let after = "not proved after the reset phase for 1 bits or facts: register bit 0";
    refused(&d, &cert, after, |c| _ = c.sections.pop());
    refused(&d, &cert, after, |c| c.sections[1].reset_step = Some(1));
    refused(&d, &cert, after, |c| {
        // The value of `b` in the next step.
        c.sections[1].leaves[1] = Name::Input(2, 1);
    });
    refused(&d, &cert, "section 1: the solver refutes step 0", |c| {
        c.sections[1].steps[0].b ^= 1;
    });
    let open = "1 claims are not proved: register bit 0";
    refused(&d, &cert, open, |c| _ = c.sections.remove(0));
    refused(&d, &cert, "1 claims are not proved: compared bit 0", |c| {
        c.map[0] = None;
    });
    refused(&d, &cert, "2 claims are not proved", |c| {
        c.map[0] = Some(Entry::Latch(1, true));
    });
    refused(&d, &cert, "claims are not proved", |c| {
        c.map[0] = Some(Entry::Constant(false));
    });
    refused(&d, &cert, "no register bit of the netlist", |c| {
        c.map[0] = Some(Entry::Latch(0, false));
    });
    refused(&d, &cert, "no register bit of the netlist", |c| {
        c.map[0] = Some(Entry::Latch(2, false));
    });
    refused(&d, &cert, "the map has 0 entries", |c| c.map.clear());

    // No reset step, or the reset at the other level: then the register loads `a & q`.
    let mut no_steps = c.clone();
    no_steps.reset_steps = 0;
    let e = verdict(&Design::new(a.clone(), no_steps).unwrap(), &cert);
    assert_eq!(e, Err(Refusal::Reset(1, vec![What::Register(0)])));
    let mut other_level = c.clone();
    other_level.resets[0].1 = false;
    let e = verdict(&Design::new(a.clone(), other_level).unwrap(), &cert);
    assert_eq!(e, Err(Refusal::Reset(1, vec![What::Register(0)])));

    // A netlist that keeps its value in the reset step.
    let mut keeps = a;
    let f = q + 2;
    let old = keeps.latches[1].next;
    let mut g = G(keeps);
    let rst = G::input(RST);
    let (t, e) = (g.and(rst, f), g.and(rst ^ 1, old));
    let next = g.and(t ^ 1, e ^ 1) ^ 1;
    g.0.latches[1].next = next;
    keeps = g.0;
    let e = verdict(&Design::new(keeps, c).unwrap(), &cert);
    assert_eq!(e, Err(Refusal::Open(1, vec![What::Register(0)])));
}

/// The rule "paired start": a register bit without an initial value starts at the value of its entry,
/// and only such a bit.
#[test]
fn a_start_is_chosen_only_without_an_initial_value() {
    // Gold: a shift register of `n` bits that loads 0. The netlist has a 0 at the output. The first bit
    // has the reset literal `reset`, or none.
    let shift = |n: u32, steps: u32, has_init: bool, reset: Option<Lit>| {
        let mut g = G::new(0, n as usize);
        for k in 0..n {
            let q = g.latch(k);
            let next = if k == 0 { 0 } else { q - 2 };
            let reset = reset.filter(|_| k == 0).unwrap_or(q);
            g.0.latches[k as usize] = Latch { next, reset };
        }
        let claims = Claims {
            reset_steps: steps,
            ports: vec![1],
            register_bits: u64::from(n),
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold: g.latch(n - 1),
                undefined: 0,
                netlist: 0,
            }],
            registers: (0..n)
                .map(|latch| Register {
                    latch,
                    undefined: 0,
                    has_init: has_init && latch == 0,
                })
                .collect(),
            ..Claims::default()
        };
        let cert = Certificate {
            map: vec![Some(Entry::Constant(false)); n as usize],
            choices: Choices::default(),
            flops: vec![],
            facts: vec![],
            sections: vec![],
        };
        verdict(&Design::new(g.0, claims).unwrap(), &cert)
    };
    for n in 1..=4 {
        for steps in 0..=4 {
            assert!(shift(n, steps, false, None).is_ok());
            assert!(shift(n, steps, true, Some(0)).is_ok());
            // The 1 is in bit `steps` after the phase, or it left the register. The same for an x in an
            // initial value, and for a graph with a start that the list does not know.
            let want = if steps < n {
                Err(Refusal::Reset(1, vec![What::Register(steps)]))
            } else {
                Ok(())
            };
            for (has_init, reset) in [(true, Some(1)), (true, None), (false, Some(1))] {
                let is = shift(n, steps, has_init, reset).map(|_| ());
                assert_eq!(is, want, "{n} {steps} {has_init} {reset:?}");
            }
        }
    }

    // A register that holds its value, on both sides. The flop of the netlist starts at 0.
    let hold = |has_init: bool, reset: Option<Lit>, inverted: bool| {
        let mut g = G::new(0, 2);
        let (q, f) = (g.latch(0), g.latch(1));
        g.0.latches[0] = Latch {
            next: q,
            reset: reset.unwrap_or(q),
        };
        g.0.latches[1] = Latch { next: f, reset: 0 };
        let claims = Claims {
            reset_steps: 3,
            ports: vec![1],
            register_bits: 1,
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold: q,
                undefined: 0,
                netlist: f ^ u32::from(inverted),
            }],
            registers: vec![Register {
                latch: 0,
                undefined: 0,
                has_init,
            }],
            ..Claims::default()
        };
        let cert = Certificate {
            map: vec![Some(Entry::Latch(1, inverted))],
            choices: Choices::default(),
            flops: vec![],
            facts: vec![],
            sections: vec![],
        };
        verdict(&Design::new(g.0, claims).unwrap(), &cert).map(|_| ())
    };
    let no = Err(Refusal::Reset(1, vec![What::Register(0)]));
    for inverted in [false, true] {
        let same = u32::from(inverted);
        assert_eq!(hold(false, None, inverted), Ok(()));
        assert_eq!(hold(true, Some(same), inverted), Ok(()));
        assert_eq!(hold(true, Some(same ^ 1), inverted), no);
        assert_eq!(hold(true, None, inverted), no);
    }
}

/// A flop of the netlist with an entry: the relation is a claim of its own, for a step and for the reset
/// phase, and nothing chooses its start.
#[test]
fn a_flop_with_an_entry_has_its_claims() {
    // Gold: `q <= rst ? 0 : (e ? a : q)`. The netlist has the flop `f` for it and `c`, which is the same
    // or the complement, and reads `c` at the output. `resets` says whether the reset sets `c`,
    // `loads` whether `c` loads at all.
    const RST_AT: u32 = 1;
    const E: u32 = 2;
    let build = |inverted: bool, resets: bool, loads: bool| {
        let mut g = G::new(3, 3);
        let not = u32::from(inverted);
        let [a, rst, e] = [0, RST_AT, E].map(G::input);
        let q = [0, 1, 2].map(|k| g.latch(k));
        for (k, own) in q.into_iter().enumerate() {
            // The data of the copy is the complement.
            let c = if k == 2 { not } else { 0 };
            let (t, h) = (g.and(e, a ^ c), g.and(e ^ 1, own));
            let next = g.and(t ^ 1, h ^ 1) ^ 1;
            let next = match k {
                2 if !loads => own,
                2 if !resets => next,
                2 if inverted => g.and(rst ^ 1, next ^ 1) ^ 1,
                _ => g.and(rst ^ 1, next),
            };
            g.0.latches[k] = Latch { next, reset: own };
        }
        let claims = Claims {
            reset_steps: 2,
            ports: vec![1],
            register_bits: 1,
            resets: vec![(rst, true)],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold: q[0],
                undefined: 0,
                netlist: q[2] ^ not,
            }],
            registers: vec![Register {
                latch: 0,
                undefined: 0,
                has_init: false,
            }],
            ..Claims::default()
        };
        Design::new(g.0, claims).unwrap()
    };
    // For the complement the solver says that the next values are complements.
    let proof = |inverted: bool| {
        let input = |k| Name::Input(k, 0);
        let mut s = S::leaves(&[input(0), input(RST_AT), input(E), Name::State(1)]);
        let [a, rst, e, f] = [0, 1, 2, 3].map(S::leaf);
        let mut load = |c: u32| {
            let (t, h) = (s.and(e, a ^ c), s.and(e ^ 1, f ^ c));
            let n = s.and(t ^ 1, h ^ 1) ^ 1;
            s.and(rst ^ 1, n ^ c)
        };
        let (plain, other) = (load(0), load(1));
        if inverted {
            s.step(other, plain, Rule::Sat);
        }
        s.0
    };
    let cert = |inverted: bool| Certificate {
        choices: Choices::default(),
        map: vec![Some(Entry::Latch(1, false))],
        flops: vec![(2, Entry::Latch(1, inverted))],
        facts: vec![],
        sections: vec![proof(inverted)],
    };
    for inverted in [false, true] {
        let d = build(inverted, true, true);
        let c = cert(inverted);
        // The output, the register bit and the flop.
        assert_eq!(verdict(&d, &c).unwrap().points, 3);
        refused(&d, &c, "claims are not proved: compared bit 0", |c| {
            c.flops.clear();
        });
        refused(&d, &c, "flop 2 of the netlist", |c| {
            c.flops[0].1 = Entry::Latch(1, !inverted);
        });
        refused(&d, &c, "flop 2 of the netlist", |c| {
            c.flops[0].1 = Entry::Constant(false);
        });
        let form = "is no flop of the netlist, or it has two entries";
        refused(&d, &c, form, |c| c.flops[0].0 = 0);
        refused(&d, &c, form, |c| c.flops[0].0 = 3);
        refused(&d, &c, form, |c| c.flops.push((2, Entry::Constant(true))));
        let form = "is no register bit of the netlist, or one with an entry";
        for bad in [0, 2, 3] {
            refused(&d, &c, form, |c| c.flops[0].1 = Entry::Latch(bad, false));
        }
        refused(&d, &c, form, |c| c.flops.push((1, Entry::Latch(2, false))));
        refused(&d, &c, form, |c| c.map[0] = Some(Entry::Latch(2, false)));

        // A flop that never loads: a step from an equal state gives other values.
        let e = verdict(&build(inverted, true, false), &c);
        assert_eq!(e, Err(Refusal::Open(1, vec![What::Flop(2)])));
    }
    // A copy without the reset is another one while the reset is active, in any step.
    let e = verdict(&build(false, false, true), &cert(false));
    assert_eq!(e, Err(Refusal::Open(1, vec![What::Flop(2)])));
}

/// Two flops that hold: a step keeps them equal, and they start at any value each. Only the reset
/// phase shows it.
#[test]
fn flops_that_hold_are_not_equal_by_their_step() {
    let build = |starts: [Option<Lit>; 2], resets: bool| {
        let mut g = G::new(1, 2);
        let rst = G::input(0);
        let f = [g.latch(0), g.latch(1)];
        for k in 0..2 {
            let next = if resets { g.and(rst ^ 1, f[k]) } else { f[k] };
            let reset = starts[k].unwrap_or(f[k]);
            g.0.latches[k] = Latch { next, reset };
        }
        // Gold has a 0 at the output, and the netlist the XOR of the two flops.
        let netlist = g.xor(f[0], f[1]);
        let claims = Claims {
            reset_steps: 3,
            ports: vec![1],
            resets: vec![(rst, true)],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold: 0,
                undefined: 0,
                netlist,
            }],
            ..Claims::default()
        };
        Design::new(g.0, claims).unwrap()
    };
    let cert = |e| Certificate {
        flops: vec![(1, e)],
        ..Certificate::default()
    };
    let same = cert(Entry::Latch(0, false));
    let no = Err(Refusal::Reset(1, vec![What::Flop(1)]));
    let is = |d: &Design, c: &Certificate| verdict(d, c).map(|_| ());
    assert_eq!(is(&build([None, None], false), &same), no);
    assert_eq!(is(&build([Some(0), Some(1)], false), &same), no);
    assert_eq!(is(&build([Some(0), None], false), &same), no);
    assert_eq!(is(&build([Some(1), Some(1)], false), &same), Ok(()));
    assert_eq!(is(&build([None, None], true), &same), Ok(()));
    // The relation to a constant: the output is the other flop, which is not 0.
    let zero = cert(Entry::Constant(false));
    let e = is(&build([Some(0), Some(0)], true), &zero);
    assert_eq!(e, Err(Refusal::Open(1, vec![What::Compare(0)])));
}

/// A reset of the netlist at the wrong level: each side loads its value while its own level is
/// active, so the claims of one step fail; with the claims of one step alone the check would be
/// blind to the phase.
#[test]
fn a_register_that_only_the_reset_sets_needs_its_level() {
    // Gold: `q <= rst ? 0 : q`, with the initial value 1. The netlist is the same with a free start.
    let build = |level: bool| {
        let mut g = G::new(1, 2);
        let rst = G::input(RST);
        let (q, f) = (g.latch(0), g.latch(1));
        let (x, y) = (g.and(rst ^ 1, q), g.and(rst ^ 1, f));
        g.0.latches[0] = Latch { next: x, reset: 1 };
        g.0.latches[1] = Latch { next: y, reset: f };
        let claims = Claims {
            undefined: Vec::new(),
            reset_steps: 2,
            ports: vec![1],
            register_bits: 1,
            resets: vec![(rst, level)],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold: q,
                undefined: 0,
                netlist: f,
            }],
            registers: vec![Register {
                latch: 0,
                undefined: 0,
                has_init: true,
            }],
            ..Claims::default()
        };
        Design::new(g.0, claims).unwrap()
    };
    let cert = Certificate {
        choices: Choices::default(),
        map: vec![Some(Entry::Latch(1, false))],
        flops: vec![],
        facts: vec![],
        sections: vec![],
    };
    // The first reset step takes both to 0, and the second asks nothing.
    let s = verdict(&build(true), &cert).unwrap();
    assert_eq!((s.points, s.folded, s.reset_claims), (2, 2, 1));
    let e = verdict(&build(false), &cert);
    assert_eq!(e, Err(Refusal::Reset(1, vec![What::Register(0)])));
}

/// A bit that is defined and reads the free input of an undefined bit is not proved: the claim is about
/// every value of it.
#[test]
fn an_undefined_bit_that_reaches_a_defined_one_is_open() {
    let build = |undefined: Lit| {
        let mut g = G::new(3, 0);
        let [a, x, free] = [0, 1, 2].map(G::input);
        // Gold: undefined where `x` is 1.
        let (t, e) = (g.and(x, free), g.and(x ^ 1, a));
        let gold = g.and(t ^ 1, e ^ 1) ^ 1;
        let claims = Claims {
            undefined: Vec::new(),
            ports: vec![1],
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold,
                undefined,
                netlist: a,
            }],
            ..Claims::default()
        };
        Design::new(g.0, claims).unwrap()
    };
    let mut s = S::inputs(3);
    let [a, x, free] = [0, 1, 2].map(S::leaf);
    let (t, e) = (s.and(x, free), s.and(x ^ 1, a));
    let gold = s.and(t ^ 1, e ^ 1) ^ 1;
    let (p, q) = (s.and(gold ^ 1, x ^ 1), s.and(a ^ 1, x ^ 1));
    s.step(q, p, Rule::Sat);
    let cert = one(s.0);
    verdict(&build(G::input(1)), &cert).unwrap();
    let e = verdict(&build(0), &cert);
    assert_eq!(e, Err(Refusal::Open(1, vec![What::Compare(0)])));
}

// ---------------------------------------------------------------------- the files

/// Every bit that the models count has its claim, and every number is one of the design.
#[test]
fn a_design_with_a_missing_claim_is_refused() {
    let (aig, claims, _) = registers();
    let bad = |why: &str, change: &dyn Fn(&mut Claims)| {
        let mut c = claims.clone();
        change(&mut c);
        let e = Design::new(aig.clone(), c).expect_err(why);
        assert!(e.to_string().contains(why), "`{e}` does not say `{why}`");
    };
    bad("an output bit of gold is not compared once", &|c| {
        c.compares[0].kind = Compared::Enable;
    });
    bad("an output bit of gold is not compared once", &|c| {
        c.ports.push(2);
    });
    bad("is of no port", &|c| {
        c.compares[0].kind = Compared::Output(1);
    });
    bad("other pin or register bits", &|c| c.pin_bits = 2);
    bad("other pin or register bits", &|c| c.register_bits = 2);
    bad("other pin or register bits", &|c| c.registers.clear());
    bad("is of no cell", &|c| c.cells.clear());
    bad("no pin of its own", &|c| c.cells[0].inputs = vec![0]);
    bad("no pin of its own", &|c| c.cells[0].inputs = vec![1, 1]);
    bad("no input of its own", &|c| c.cells[0].outputs = vec![12]);
    bad("no input of its own", &|c| c.cells[0].outputs[0] ^= 1);
    bad("no latch of its own", &|c| c.registers[0].latch = 2);
    bad("a reset is no input", &|c| c.resets.push(c.resets[0]));
    bad("a literal is not one of the graph", &|c| {
        c.compares[0].gold = 1000;
    });
}

/// The output reads a cell. Asked about the output alone, the checker asks about the input pin of the
/// cell too, and here gold and the netlist feed it different values.
#[test]
fn an_output_of_a_cell_rests_on_its_inputs() {
    let (aig, mut claims, cert) = registers();
    claims.compares[1].netlist ^= 1;
    let d = Design::new(aig, claims).unwrap();
    let want = [true, false];
    let opts = Options {
        want: Some(&want),
        ..Options::default()
    };
    let e = check(&d, &cert, &Dpll::default(), &opts);
    assert_eq!(e, Err(Refusal::Open(1, vec![What::Compare(1)])));
}

/// The two sides read their own latches only.
#[test]
fn a_side_that_reads_the_other_is_refused() {
    let (aig, claims, cert) = registers();
    let q = 2 * aig.first_latch();
    for (gold, netlist) in [(q, q), (q + 2, q + 2)] {
        let mut c = claims.clone();
        (c.compares[0].gold, c.compares[0].netlist) = (gold, netlist);
        let e = verdict(&Design::new(aig.clone(), c).unwrap(), &cert).unwrap_err();
        assert!(e.to_string().contains("of the other"), "{e}");
    }
}

#[test]
fn the_list_of_claims_is_read_back() {
    let (_, claims, _) = registers();
    let mut text = Vec::new();
    claims.write(&mut text).unwrap();
    assert_eq!(Claims::read(&text[..]), Ok(claims));
    let text = String::from_utf8(text).unwrap();
    let read = |t: &str| Claims::read(t.as_bytes()).map(|_| ());
    // Each line but the lists has to be there, and nothing else is known.
    for line in ["sc-cone-claims 1\n", "reset-steps 1\n", "end\n"] {
        assert!(matches!(
            read(&text.replace(line, "")),
            Err(FileError::Claims(_))
        ));
        assert!(read(&text.replace(line, &format!("{line}{line}"))).is_err());
    }
    for (from, to) in [
        ("pin ", "pni "),
        ("register 0 0 0", "register 0 0 2"),
        ("register 0 0 0", "register 0 0"),
        ("cell 1", "cell 9"),
        ("port 1", "port -1"),
    ] {
        assert!(text.contains(from));
        assert!(read(&text.replace(from, to)).is_err(), "{to}");
    }
}

/// Files with changed, dropped and added bytes: a refusal, never a panic, and an accepted one is still
/// right, because the design is.
#[test]
fn a_changed_file_never_panics() {
    let (d, c) = products();
    let mut file = Vec::new();
    c.write(&mut file).unwrap();
    let mut s = 5u64;
    let mut draw = |n: usize| {
        s = s.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
        usize::try_from(s >> 33).unwrap() % n
    };
    let mut read = 0;
    for _ in 0..20_000 {
        let mut f = file.clone();
        for _ in 0..=draw(3) {
            let k = draw(f.len().max(1));
            if f.is_empty() {
                break;
            }
            match draw(4) {
                0 => _ = f.remove(k),
                1 => f.insert(k, u8::try_from(draw(256)).unwrap()),
                2 => f.truncate(k + 1),
                _ => f[k] ^= 1 << draw(8),
            }
        }
        if let Ok(c) = Certificate::read(&f[..]) {
            read += 1;
            let _ = check(&d, &c, &Dpll::default(), &Options::default());
        }
    }
    assert!(read > 100, "{read}");
    // A number in a longer form than it needs, and a count without its entries.
    let long = [&b"sc-cone-cert 1\n"[..], &[0x80, 0x00, 0x00]].concat();
    let e = Certificate::read(&long[..]).unwrap_err().to_string();
    assert!(e.contains("not in its shortest form"), "{e}");
    let count = [&b"sc-cone-cert 1\n"[..], &[0xff; 9], &[1]].concat();
    let e = Certificate::read(&count[..]).unwrap_err().to_string();
    assert!(e.contains("ends early"), "{e}");
}

// ---------------------------------------------------------------------- the choices

/// Inputs of the designs with an undefined bit.
const A: u32 = 0;
const SEL: u32 = 1;
const UNDEFINED: u32 = 2;
const CELL: u32 = 3;
const RESET: u32 = 4;

/// `s ? t : e` as gates that no fold takes apart, not even for `t == e`.
fn mux(g: &mut G, s: Lit, t: Lit, e: Lit) -> Lit {
    let (on, off) = (g.and(s, t), g.and(s ^ 1, e));
    g.and(on ^ 1, off ^ 1) ^ 1
}

/// Gold is `sel ? x : a`. The netlist is `netlist(a, sel, x)`, and the value of x is the input
/// [`UNDEFINED`]. There is a cell without inputs and a reset.
fn with_x(netlist: impl Fn(&mut G, [Lit; 3]) -> Lit) -> (Aig, Claims) {
    let mut g = G::new(5, 2);
    let [a, sel, x] = [A, SEL, UNDEFINED].map(G::input);
    let gold = mux(&mut g, sel, x, a);
    let netlist = netlist(&mut g, [a, sel, x]);
    for k in [0, 1] {
        let own = g.latch(k);
        g.0.latches[k as usize] = Latch {
            next: own,
            reset: own,
        };
    }
    let claims = Claims {
        ports: vec![1],
        register_bits: 1,
        resets: vec![(G::input(RESET), true)],
        compares: vec![Compare {
            kind: Compared::Output(0),
            gold,
            undefined: sel,
            netlist,
        }],
        registers: vec![Register {
            latch: 0,
            undefined: 0,
            has_init: false,
        }],
        cells: vec![Cell {
            inputs: vec![],
            outputs: vec![G::input(CELL)],
        }],
        undefined: vec![x],
        ..Claims::default()
    };
    (g.0, claims)
}

/// The certificate with only the value `leaf` for the input `bit`.
fn choose(bit: u32, leaf: Name) -> Certificate {
    Certificate {
        flops: vec![],
        facts: vec![],
        map: vec![None],
        sections: Vec::new(),
        choices: Choices {
            leaves: vec![leaf],
            gates: Vec::new(),
            bits: vec![(bit, S::leaf(0))],
        },
    }
}

#[test]
fn a_claim_can_rest_on_the_value_of_an_undefined_bit() {
    let (aig, claims) = with_x(|g, [a, sel, _]| mux(g, sel, a, a));
    let d = Design::new(aig, claims).unwrap();
    let c = choose(UNDEFINED, Name::Input(A, 0));
    let s = verdict(&d, &c).unwrap();
    // Both sides are `sel ? a : a` then: no step is needed, and the claim counts as one on a choice.
    assert_eq!((s.points, s.folded, s.chosen, s.steps), (1, 0, 1, 0));
    refused(&d, &c, "1 claims are not proved", |c| {
        c.choices.bits.clear();
    });
    // Any other value is allowed too, but does not show it.
    refused(&d, &c, "1 claims are not proved", |c| {
        c.choices.bits[0].1 ^= 1;
    });
    refused(&d, &c, "1 claims are not proved", |c| {
        c.choices.leaves[0] = Name::State(1);
    });

    // A claim that a section proves for all values does not count.
    let mut free = Certificate {
        flops: vec![],
        facts: vec![],
        map: vec![None],
        sections: vec![S::inputs(3).0],
        choices: Choices::default(),
    };
    let t = &mut S(std::mem::take(&mut free.sections[0]));
    let [a, sel, x] = [A, SEL, UNDEFINED].map(S::leaf);
    let (on, off) = (t.and(sel, x), t.and(sel ^ 1, a));
    let gold = t.and(on ^ 1, off ^ 1) ^ 1;
    let (on, off) = (t.and(sel, a), t.and(sel ^ 1, a));
    let netlist = t.and(on ^ 1, off ^ 1) ^ 1;
    let (p, q) = (t.and(gold ^ 1, sel ^ 1), t.and(netlist ^ 1, sel ^ 1));
    t.step(q, p, Rule::Sat);
    free.sections[0] = std::mem::take(&mut t.0);
    assert_eq!(verdict(&d, &free).unwrap().chosen, 0);
    let mut both = free.clone();
    both.choices = c.choices.clone();
    assert_eq!(verdict(&d, &both).unwrap().chosen, 0);
    // The section is about the other kind of claim.
    refused(&d, &free, "1 claims are not proved", |c| {
        c.sections[0].chosen = true;
    });
}

/// The most important one: a value for an input that is no undefined bit would make a claim about
/// less than all inputs.
/// The flops `f` and `c` take `a` and start at 0, and `c` has the entry `f`. The value of x is `f`, and
/// `c` in its place is refused: when the netlist reads `c`, and when it reads `f` and nothing makes the
/// claim about `c`.
#[test]
fn a_value_that_reads_a_flop_with_an_entry_is_refused() {
    const F: u32 = 1;
    const COPY: u32 = 2;
    for read in [F, COPY] {
        let mut g = G::new(3, 3);
        let [a, sel, x] = [A, SEL, UNDEFINED].map(G::input);
        let gold = mux(&mut g, sel, x, a);
        let flop = g.latch(read);
        let netlist = mux(&mut g, sel, flop, a);
        let own = g.latch(0);
        g.0.latches[0] = Latch {
            next: own,
            reset: own,
        };
        for k in [F, COPY] {
            g.0.latches[k as usize] = Latch { next: a, reset: 0 };
        }
        let claims = Claims {
            reset_steps: 2,
            ports: vec![1],
            register_bits: 1,
            compares: vec![Compare {
                kind: Compared::Output(0),
                gold,
                undefined: 0,
                netlist,
            }],
            registers: vec![Register {
                latch: 0,
                undefined: 0,
                has_init: false,
            }],
            undefined: vec![x],
            ..Claims::default()
        };
        let d = Design::new(g.0, claims).unwrap();
        let mut c = choose(UNDEFINED, Name::State(F));
        c.flops = vec![(COPY, Entry::Latch(F, false))];
        let s = verdict(&d, &c).unwrap();
        assert_eq!((s.points, s.chosen), (1 + u64::from(read == COPY), 1));
        let why = "leaf 0 of the choices is a flop with an entry";
        refused(&d, &c, why, |c| c.choices.leaves[0] = Name::State(COPY));
    }
}

#[test]
fn a_value_for_a_real_input_is_refused() {
    // The netlist is `a ^ i` with a real input `i`: right for `i = 0` only.
    for (bit, name) in [(SEL, "sel"), (CELL, "cell"), (RESET, "reset"), (A, "a")] {
        let (aig, claims) = with_x(|g, [a, _, _]| {
            let other = if bit == A {
                G::input(SEL)
            } else {
                G::input(bit)
            };
            g.xor(a, other)
        });
        let d = Design::new(aig, claims).unwrap();
        for value in [Name::Input(A, 0), Name::State(1)] {
            let mut c = choose(bit, value);
            // The constant 0 makes both sides one.
            c.choices.bits[0].1 = 0;
            c.choices.bits.push((UNDEFINED, S::leaf(0)));
            let e = verdict(&d, &c).expect_err(name).to_string();
            assert!(
                e.contains(&format!(
                    "a value for input {bit}, which is no undefined bit"
                )),
                "{e}"
            );
        }
    }
    let (aig, claims) = with_x(|g, [a, sel, _]| mux(g, sel, a, a));
    let d = Design::new(aig.clone(), claims.clone()).unwrap();
    let c = choose(UNDEFINED, Name::Input(A, 0));
    refused(
        &d,
        &c,
        "a value for input 5, which is no undefined bit",
        |c| {
            c.choices.bits[0].0 = 5;
        },
    );
    // The list of the design names inputs of their own, no reset and no output of a cell.
    for l in [
        G::input(CELL),
        G::input(RESET),
        G::input(UNDEFINED),
        2 * aig.first_latch(),
        0,
        3,
    ] {
        let mut wrong = claims.clone();
        wrong.undefined.push(l);
        let e = Design::new(aig.clone(), wrong)
            .expect_err("a list")
            .to_string();
        assert!(
            e.contains(&format!("the undefined bit {l} is no input of its own")),
            "{e}"
        );
    }
}

/// The netlist has one value for each of its inputs. A value for one that it reads would change it.
#[test]
fn a_value_for_a_bit_that_the_netlist_reads_is_refused() {
    let (aig, claims) = with_x(|g, [a, _, x]| g.xor(a, x));
    let d = Design::new(aig, claims).unwrap();
    let mut c = choose(UNDEFINED, Name::Input(A, 0));
    c.choices.bits[0].1 = 0;
    let e = verdict(&d, &c).unwrap_err().to_string();
    assert!(
        e.contains("a value for input 2, which the netlist reads"),
        "{e}"
    );
}

#[test]
fn a_value_reads_the_netlist_and_the_inputs_only() {
    let (aig, claims) = with_x(|g, [a, sel, _]| mux(g, sel, a, a));
    let d = Design::new(aig, claims).unwrap();
    let c = choose(UNDEFINED, Name::Input(A, 0));
    let why = "leaf 0 of the choices is no register bit of the netlist and no input of the design";
    for leaf in [
        Name::Input(UNDEFINED, 0),
        Name::Input(CELL, 0),
        Name::Input(5, 0),
        Name::Input(A, 1),
        Name::State(0),
        Name::State(2),
        Name::Free(0, 0),
        Name::Start(1),
    ] {
        refused(&d, &c, why, |c| c.choices.leaves[0] = leaf);
    }
    // In memory only; the reader has no such graph.
    let check = |c: &Certificate| check(&d, c, &Dpll::default(), &Options::default());
    let mut later = c.clone();
    later.choices.gates.push((false, [2 * 2, 2]));
    let e = check(&later).unwrap_err().to_string();
    assert!(
        e.contains("a gate of the choices reads a later node"),
        "{e}"
    );
    let mut none = c;
    none.choices.bits[0].1 = 4;
    let e = check(&none).unwrap_err().to_string();
    assert!(
        e.contains("the value of the undefined bit 2 is no node"),
        "{e}"
    );
}

/// Gold is `s ? x : a` in one output and `s ? x : b` in another with the same x: one value cannot
/// be both.
#[test]
fn a_bit_has_one_value_for_all_claims() {
    let (aig, mut claims) = with_x(|g, [a, sel, _]| mux(g, sel, a, a));
    let mut g = G(aig);
    let [a, sel, x] = [A, SEL, UNDEFINED].map(G::input);
    let gold = mux(&mut g, sel, x, a ^ 1);
    let netlist = mux(&mut g, sel, a ^ 1, a ^ 1);
    claims.compares.push(Compare {
        gold,
        netlist,
        ..claims.compares[0]
    });
    claims.ports = vec![2];
    let d = Design::new(g.0, claims).unwrap();
    let mut c = choose(UNDEFINED, Name::Input(A, 0));
    let e = verdict(&d, &c).unwrap_err();
    assert_eq!(e, Refusal::Open(1, vec![What::Compare(1)]));
    c.choices.bits.push((UNDEFINED, S::leaf(0) ^ 1));
    let e = verdict(&d, &c).unwrap_err().to_string();
    assert!(e.contains("two values for the undefined bit 2"), "{e}");
}

/// A gold register that loads `sel ? x : a` while the reset is at the level `at` and holds its value
/// else, and a flop that loads `load(a, sel, flop)`. Gold starts at 0, the flop at any value, so the phase has to ask.
fn loads_x(steps: u32, at: bool, load: impl Fn(&mut G, [Lit; 3]) -> Lit) -> Design {
    let mut g = G::new(5, 2);
    let [a, sel, x, rst] = [A, SEL, UNDEFINED, RESET].map(G::input);
    let (q, f) = (g.latch(0), g.latch(1));
    let when = rst ^ u32::from(!at);
    let value = mux(&mut g, sel, x, a);
    let gold = mux(&mut g, when, value, q);
    let value = load(&mut g, [a, sel, f]);
    let netlist = mux(&mut g, when, value, f);
    let undefined = g.and(when, sel);
    g.0.latches[0] = Latch {
        next: gold,
        reset: 0,
    };
    g.0.latches[1] = Latch {
        next: netlist,
        reset: f,
    };
    let claims = Claims {
        reset_steps: steps,
        ports: vec![1],
        register_bits: 1,
        resets: vec![(rst, true)],
        compares: vec![Compare {
            kind: Compared::Output(0),
            gold: q,
            undefined: 0,
            netlist: f,
        }],
        registers: vec![Register {
            latch: 0,
            undefined,
            has_init: true,
        }],
        undefined: vec![x],
        ..Claims::default()
    };
    Design::new(g.0, claims).unwrap()
}

#[test]
fn the_reset_phase_has_the_values_of_each_step() {
    let mut c = choose(UNDEFINED, Name::Input(A, 0));
    c.map = vec![Some(Entry::Latch(1, false))];
    let d = loads_x(1, true, |g, [a, sel, _]| mux(g, sel, a, a));
    let s = verdict(&d, &c).unwrap();
    assert_eq!(
        (s.points, s.chosen, s.reset_claims, s.reset_chosen),
        (2, 1, 1, 1)
    );
    let none = "claims are not proved";
    refused(&d, &c, none, |c| c.choices.bits.clear());

    // The flop holds the value of the step before: that is no value of `a` in this step.
    let mut state = c.clone();
    state.choices.leaves[0] = Name::State(1);
    let e = verdict(&d, &state).unwrap_err();
    assert_eq!(e, Refusal::Open(1, vec![What::Register(0)]));

    // A netlist that loads its own value there: the choice reads the flop, in the phase its start.
    let own = loads_x(1, true, |g, [a, sel, f]| mux(g, sel, f, a));
    let s = verdict(&own, &state).unwrap();
    assert_eq!((s.chosen, s.reset_chosen), (1, 1));

    // The two registers hold their starts in the phase: the claims about one step rest on a choice and
    // hold, and the map does not.
    let d = loads_x(1, false, |g, [a, sel, _]| mux(g, sel, a, a));
    let e = verdict(&d, &c).unwrap_err();
    assert_eq!(e, Refusal::Reset(1, vec![What::Register(0)]));

    // Without a reset step the starts differ, whatever the values are.
    let d = loads_x(0, true, |g, [a, sel, _]| mux(g, sel, a, a));
    let e = verdict(&d, &c).unwrap_err();
    assert_eq!(e, Refusal::Reset(1, vec![What::Register(0)]));
}

/// `q0' = (q0 & !q1) ? x : a`, `q1' = a`, and a flop that loads `a` stands for both. `q0` starts at 1 and
/// the others at 0, so `q0` is right after the second step only, and only when x was 0 in the first.
/// The rail is wrong, it says that `q0` is defined: the check of the second step rests on the value of
/// the first, and it has to be counted there.
#[test]
fn a_value_of_an_earlier_step_is_counted() {
    let mut g = G::new(3, 3);
    let [a, x] = [A, UNDEFINED].map(G::input);
    let [q0, q1, f] = [0, 1, 2].map(|k| g.latch(k));
    let when = g.and(q0, q1 ^ 1);
    let next = mux(&mut g, when, x, a);
    for (k, (next, reset)) in [(next, 1), (a, 0), (a, 0)].into_iter().enumerate() {
        g.0.latches[k] = Latch { next, reset };
    }
    let register = |latch| Register {
        latch,
        undefined: 0,
        has_init: true,
    };
    let claims = Claims {
        reset_steps: 2,
        ports: vec![1],
        register_bits: 2,
        compares: vec![Compare {
            kind: Compared::Output(0),
            gold: q0,
            undefined: 0,
            netlist: f,
        }],
        registers: vec![register(0), register(1)],
        undefined: vec![x],
        ..Claims::default()
    };
    let d = Design::new(g.0, claims).unwrap();
    let mut c = choose(UNDEFINED, Name::Input(A, 0));
    c.map = vec![Some(Entry::Latch(2, false)); 2];
    c.choices.bits[0].1 = 0;
    let s = verdict(&d, &c).unwrap();
    assert_eq!(s.chosen, 0);
    assert!(s.reset_chosen > 0, "{s:?}");
    refused(&d, &c, "not proved after the reset phase", |c| {
        c.choices.bits.clear();
    });
}
