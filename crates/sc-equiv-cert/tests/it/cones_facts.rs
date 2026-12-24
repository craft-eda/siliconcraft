//! The facts of a certificate of the engine `cones`: groups of flops that hold listed values only. Every
//! place that assumes one has a design here for which that is wrong.

use sc_equiv_cert::aiger::Latch;
use sc_equiv_cert::cones::design::{Design, What};
use sc_equiv_cert::cones::file::{
    Cell, Certificate, Choices, Claims, Compare, Compared, Entry, Fact, Register, Rule,
};
use sc_equiv_cert::cones::logic::{Lit, Name, TRUE};
use sc_equiv_cert::cones::{Options, Refusal, check};

use crate::Dpll;
use crate::cones::{G, S, refused, verdict};

const RST: u32 = 0;
const A: u32 = 1;
const X: u32 = 2;
const CELL: u32 = 3;

/// A design with the inputs [`RST`], [`A`], [`X`] (an undefined bit) and [`CELL`] (the output of a
/// cell), whose latches are first `gold` register bits and then flops.
struct D {
    g: G,
    claims: Claims,
}

impl D {
    fn new(gold: u32, flops: usize, reset_steps: u32) -> D {
        let mut g = G::new(4, gold as usize + flops);
        for k in 0..g.0.latches.len() {
            let own = g.latch(u32::try_from(k).unwrap());
            g.0.latches[k] = Latch {
                next: own,
                reset: own,
            };
        }
        let claims = Claims {
            reset_steps,
            register_bits: u64::from(gold),
            resets: vec![(G::input(RST), true)],
            undefined: vec![G::input(X)],
            registers: (0..gold)
                .map(|latch| Register {
                    latch,
                    undefined: 0,
                    has_init: false,
                })
                .collect(),
            ..Claims::default()
        };
        D { g, claims }
    }
    fn q(&self, k: u32) -> Lit {
        self.g.latch(k)
    }
    fn next(&mut self, k: u32, next: Lit) {
        self.g.0.latches[k as usize].next = next;
    }
    /// The start of latch `k`, an initial value for a gold bit.
    fn start(&mut self, k: u32, one: bool) {
        self.g.0.latches[k as usize].reset = u32::from(one);
        if let Some(r) = self.claims.registers.get_mut(k as usize) {
            r.has_init = true;
        }
    }
    /// `l`, or 0 while the reset is active.
    fn reset(&mut self, l: Lit) -> Lit {
        self.g.and(G::input(RST) ^ 1, l)
    }
    fn compare(&mut self, kind: Compared, gold: Lit, netlist: Lit) {
        self.claims.compares.push(Compare {
            kind,
            gold,
            undefined: 0,
            netlist,
        });
    }
    fn output(&mut self, gold: Lit, netlist: Lit) {
        let port = u32::try_from(self.claims.ports.len()).unwrap();
        self.claims.ports.push(1);
        self.compare(Compared::Output(port), gold, netlist);
    }
    fn done(self) -> Design {
        Design::new(self.g.0, self.claims).unwrap()
    }
}

/// The flops hold this one value.
fn is(flops: &[u32], value: &[bool]) -> Fact {
    Fact {
        flops: flops.to_vec(),
        values: vec![value.iter().map(|b| Some(*b)).collect()],
    }
}

/// A certificate without a proof step: the graph of the claims decides them.
fn cert(map: &[Option<Entry>], facts: Vec<Fact>) -> Certificate {
    Certificate {
        map: map.to_vec(),
        facts,
        ..Certificate::default()
    }
}

fn what(d: &Design, c: &Certificate) -> Result<(), Refusal> {
    verdict(d, c).map(|_| ())
}

fn open(w: What) -> Result<(), Refusal> {
    Err(Refusal::Open(1, vec![w]))
}

fn after_reset(w: What) -> Result<(), Refusal> {
    Err(Refusal::Reset(1, vec![w]))
}

/// The state 00, 01, 10 of two flops, as an enum type of three values: `f0 <= !f0 & !f1`,
/// `f1 <= f0 & !f1`. Gold has a 0 where the netlist has `f0 & f1`.
fn three_states(starts: [Option<bool>; 2]) -> Design {
    let mut d = D::new(0, 2, 0);
    let [f0, f1] = [0, 1].map(|k| d.q(k));
    let next = [d.g.and(f0 ^ 1, f1 ^ 1), d.g.and(f0, f1 ^ 1)];
    for (k, n) in (0..).zip(next) {
        d.next(k, n);
    }
    for (k, s) in (0..).zip(starts) {
        if let Some(one) = s {
            d.start(k, one);
        }
    }
    let both = d.g.and(f0, f1);
    d.output(0, both);
    d.done()
}

/// The values of the two flops that `three_states` has.
fn three_values() -> Vec<Vec<Option<bool>>> {
    [[false, false], [true, false], [false, true]]
        .map(|v| v.map(Some).to_vec())
        .to_vec()
}

/// The proof of the claims of `three_states`.
fn three_states_proof() -> Certificate {
    let mut s = S::leaves(&[Name::State(0), Name::State(1)]);
    s.0.facts = true;
    let holds = |s: &mut S, a: Lit, b: Lit| {
        let all = [(a ^ 1, b ^ 1), (a, b ^ 1), (a ^ 1, b)].map(|(p, q)| s.and(p, q));
        let two = s.and(all[0] ^ 1, all[1] ^ 1);
        s.and(two, all[2] ^ 1) ^ 1
    };
    let (a, b) = (S::leaf(0), S::leaf(1));
    let ok = holds(&mut s, a, b);
    let (a, b) = (s.and(a, ok), s.and(b, ok));
    let both = s.and(a, b);
    let (p, q) = (s.and(a ^ 1, b ^ 1), s.and(a, b ^ 1));
    let next = holds(&mut s, p, q);
    s.step(both, 0, Rule::Sat);
    s.step(next, TRUE, Rule::Sat);
    Certificate {
        facts: vec![Fact {
            flops: vec![0, 1],
            values: three_values(),
        }],
        sections: vec![s.0],
        ..Certificate::default()
    }
}

#[test]
fn a_claim_can_rest_on_the_values_that_flops_hold() {
    let d = three_states([Some(false), Some(false)]);
    let c = three_states_proof();
    let s = verdict(&d, &c).unwrap();
    // The output and the fact, each for the three states only.
    assert_eq!((s.points, s.facts, s.on_facts, s.asked), (2, 1, 2, 2));
    refused(&d, &c, "claims are not proved: compared bit 0", |c| {
        c.facts.clear();
    });
    refused(&d, &c, "claims are not proved: compared bit 0", |c| {
        c.sections[0].facts = false;
    });
    // A step leaves the smaller set.
    refused(&d, &c, "fact 0", |c| _ = c.facts[0].values.pop());
    // The larger one has the state that makes a difference.
    refused(&d, &c, "compared bit 0", |c| {
        c.facts[0].values.push(vec![Some(true), Some(true)]);
    });
    refused(&d, &c, "compared bit 0", |c| {
        c.facts[0].values[1][1] = None;
    });
    // The fourth state is no value, so it is no start.
    for starts in [[Some(true); 2], [Some(true), None], [None; 2]] {
        let d = three_states(starts);
        assert_eq!(what(&d, &c), after_reset(What::Fact(0)), "{starts:?}");
    }
    for starts in [[Some(true), Some(false)], [Some(false), Some(true)]] {
        assert_eq!(what(&three_states(starts), &c), Ok(()), "{starts:?}");
    }
    let no = after_reset(What::Fact(0));
    assert_eq!(what(&three_states([None, Some(false)]), &c), no);
}

/// Latch 0 is gold, 1 to 3 are flops, and 3 has the entry 1.
#[test]
fn a_fact_names_flops_of_the_netlist_that_have_no_entry() {
    let mut d = D::new(1, 3, 0);
    for k in 1..4 {
        d.start(k, false);
    }
    let read = d.q(3);
    d.output(0, read);
    let d = d.done();
    let mut c = cert(&[None], vec![is(&[1, 2], &[false; 2])]);
    c.flops = vec![(3, Entry::Latch(1, false))];
    assert_eq!(what(&d, &c), Ok(()));
    let form = "which is no flop of the netlist or has an entry";
    for bad in [0, 3, 4] {
        refused(&d, &c, form, |c| c.facts[0].flops[1] = bad);
    }
    refused(&d, &c, "is named twice", |c| c.facts[0].flops[1] = 1);
    refused(&d, &c, "is named twice", |c| {
        c.facts.push(is(&[2], &[false]));
    });
    let form = "has no value, or one of another width";
    refused(&d, &c, form, |c| c.facts[0].values.clear());
    // The file has the width from the flops, so these are no files.
    for width in [1, 3] {
        let mut c = c.clone();
        c.facts[0].values[0].resize(width, Some(false));
        let e = check(&d, &c, &Dpll::default(), &Options::default());
        assert!(e.unwrap_err().to_string().contains(form));
    }
    let none = cert(&[None], vec![Fact::default()]);
    let e = check(&d, &none, &Dpll::default(), &Options::default());
    assert!(e.unwrap_err().to_string().contains(form));
    let mut file = Vec::new();
    none.write(&mut file).unwrap();
    let e = Certificate::read(&file[..]).unwrap_err().to_string();
    assert!(e.contains("a fact about no flop"), "{e}");
}

/// Two flops that load each other: each is 0 because the other was.
#[test]
fn facts_can_support_each_other() {
    let mut d = D::new(0, 2, 0);
    let q = [0, 1].map(|k| d.q(k));
    for k in [0, 1] {
        d.next(k, q[1 - k as usize]);
        d.start(k, false);
    }
    d.output(0, q[0]);
    let d = d.done();
    let c = cert(&[], vec![is(&[0], &[false]), is(&[1], &[false])]);
    let s = verdict(&d, &c).unwrap();
    assert_eq!((s.points, s.facts, s.on_facts), (3, 2, 3));
    // Alone the first one does not hold after a step.
    refused(&d, &c, "claims are not proved: fact 0", |c| {
        c.facts.pop();
    });
}

/// A flop loads an input, so no fact says that it is 0. Each way of reading it makes the claim of the
/// fact, and a bit that does not read it is proved without.
#[test]
fn a_fact_that_a_claim_reads_has_its_claim() {
    let out = What::Fact(0);
    // The latches: gold `q`, the flop `f`, and `c`, which has the entry `f`. All load `a`.
    let build = |read: u32| {
        let mut d = D::new(1, 2, 0);
        for k in 0..3 {
            d.next(k, G::input(A));
            d.start(k, false);
        }
        let q = d.q(read);
        let (gold, netlist) = if read == 0 { (q, 0) } else { (0, q) };
        d.output(gold, netlist);
        d.output(0, 0);
        d.done()
    };
    for read in 0..3 {
        let d = build(read);
        let mut c = cert(&[Some(Entry::Latch(1, false))], vec![is(&[1], &[false])]);
        c.flops = vec![(2, Entry::Latch(1, false))];
        assert_eq!(what(&d, &c), open(out), "reads latch {read}");
        let want = |want: &[bool]| {
            let opts = Options {
                want: Some(want),
                ..Options::default()
            };
            check(&d, &c, &Dpll::default(), &opts).map(|_| ())
        };
        assert_eq!(want(&[true, false]), open(out));
        assert_eq!(want(&[false, true]), Ok(()));
    }
}

/// A flop that holds its value: a step keeps every value, and only the start or the reset gives one.
#[test]
fn a_fact_holds_after_the_reset_phase_too() {
    let build = |start: Option<bool>, resets: bool, steps: u32| {
        let mut d = D::new(0, 1, steps);
        let f = d.q(0);
        if resets {
            let next = d.reset(f);
            d.next(0, next);
        }
        if let Some(one) = start {
            d.start(0, one);
        }
        d.output(0, f);
        d.done()
    };
    let c = cert(&[], vec![is(&[0], &[false])]);
    for steps in 0..4 {
        for start in [None, Some(true)] {
            let no = after_reset(What::Fact(0));
            assert_eq!(what(&build(start, false, steps), &c), no);
            let want = if steps == 0 { no } else { Ok(()) };
            assert_eq!(what(&build(start, true, steps), &c), want);
        }
        assert_eq!(what(&build(Some(false), false, steps), &c), Ok(()));
    }
}

/// `f` is 0 after the first step of the reset, and any value before. A claim that rests on the fact says
/// nothing about that step. So what loads `f`, or a register that stands for `f`, is wrong after it, and right
/// after the next one.
#[test]
fn a_claim_on_a_fact_says_nothing_before_the_fact_holds() {
    // Latches: gold `r` and `p`, the flops `f` and `m`.
    let [r, p, f, m] = [0, 1, 2, 3];
    // Whether the other side loads `f` in the netlist, or `r` in gold.
    for in_gold in [false, true] {
        for steps in 1..4 {
            let mut d = D::new(2, 2, steps);
            let ql = d.q(f);
            let next = d.reset(ql);
            d.next(f, next);
            let qr = d.q(r);
            let next = d.reset(qr);
            d.next(r, next);
            d.next(p, if in_gold { qr } else { 0 });
            d.next(m, if in_gold { 0 } else { ql });
            d.start(p, false);
            d.start(m, false);
            let (qp, qm) = (d.q(p), d.q(m));
            d.output(qp, qm);
            let map = [Entry::Latch(f, false), Entry::Latch(m, false)].map(Some);
            let c = cert(&map, vec![is(&[f], &[false])]);
            let want = if steps == 1 {
                after_reset(What::Register(p))
            } else {
                Ok(())
            };
            assert_eq!(what(&d.done(), &c), want, "{in_gold} {steps}");
        }
    }
}

/// The same for a claim that needs a chosen value too: gold `p` loads `r | x` and the netlist 0, so the claim
/// holds for the value 0 of x where `f`, which stands for `r`, is 0.
#[test]
fn a_claim_on_a_fact_and_a_value_says_nothing_before_the_fact_holds() {
    let [r, p, f, m] = [0, 1, 2, 3];
    for steps in 1..4 {
        let mut d = D::new(2, 2, steps);
        for k in [r, f] {
            let own = d.q(k);
            let next = d.reset(own);
            d.next(k, next);
        }
        let qr = d.q(r);
        let load = d.g.and(qr ^ 1, G::input(X) ^ 1) ^ 1;
        d.next(p, load);
        d.next(m, 0);
        d.start(p, false);
        d.start(m, false);
        let (qp, qm) = (d.q(p), d.q(m));
        d.output(qp, qm);
        let d = d.done();
        let map = [Entry::Latch(f, false), Entry::Latch(m, false)].map(Some);
        let mut c = cert(&map, vec![is(&[f], &[false])]);
        assert_eq!(what(&d, &c), open(What::Register(p)));
        c.choices.bits = vec![(X, 0)];
        let want = if steps == 1 {
            after_reset(What::Register(p))
        } else {
            Ok(())
        };
        assert_eq!(what(&d, &c), want, "{steps}");
        c.facts.clear();
        assert_eq!(what(&d, &c), open(What::Register(p)));
    }
}

/// The same for the input of a cell, which is compared in the reset phase.
#[test]
fn a_cell_input_on_a_fact_is_asked_before_the_fact_holds() {
    for start in [None, Some(false)] {
        let mut d = D::new(0, 1, 2);
        let f = d.q(0);
        let next = d.reset(f);
        d.next(0, next);
        if let Some(one) = start {
            d.start(0, one);
        }
        d.compare(Compared::Pin, 0, f);
        d.claims.pin_bits = 1;
        d.claims.cells = vec![Cell {
            inputs: vec![0],
            outputs: vec![G::input(CELL)],
        }];
        d.output(G::input(CELL), G::input(CELL));
        let c = cert(&[], vec![is(&[0], &[false])]);
        let want = match start {
            None => Err(Refusal::Pin(0, What::Compare(0))),
            Some(_) => Ok(()),
        };
        assert_eq!(what(&d.done(), &c), want);
    }
}

/// A claim that holds in every state does not rest on a fact, and nothing is asked about it in the reset
/// phase.
#[test]
fn a_claim_for_every_state_does_not_rest_on_the_fact_it_reads() {
    let mut d = D::new(2, 2, 2);
    let (g, q, f, m) = (d.q(0), d.q(1), d.q(2), d.q(3));
    for (k, own) in [(0, g), (2, f)] {
        let next = d.reset(own);
        d.next(k, next);
    }
    for (k, own) in [(1, g), (3, f)] {
        let load = d.g.and(own, G::input(A));
        d.next(k, load);
    }
    d.output(0, f);
    d.output(q, m);
    let map = [Entry::Latch(2, false), Entry::Latch(3, false)].map(Some);
    let s = verdict(&d.done(), &cert(&map, vec![is(&[2], &[false])])).unwrap();
    // The output and the fact rest on it. In the reset phase the fact alone is asked.
    assert_eq!((s.points, s.facts, s.on_facts), (5, 1, 2));
    assert_eq!(s.reset_claims, 1);
}

/// A chosen value reads `f`, for which there is a fact, and the claim reads `f` in no other way. So nothing makes
/// the claim of the fact, and the value must not be the one for the states of the fact.
#[test]
fn a_chosen_value_does_not_assume_a_fact() {
    // Gold `r` loads x where the netlist `m` loads 0. The rail says that x is defined.
    let build = |reads: bool| {
        let mut d = D::new(1, 2, 1);
        let (r, f, m) = (d.q(0), d.q(1), d.q(2));
        d.next(1, if reads { 0 } else { G::input(A) });
        d.start(1, false);
        d.next(0, G::input(X));
        d.next(2, 0);
        d.output(r, m);
        if reads {
            d.output(0, f);
        }
        d.done()
    };
    let mut c = cert(&[Some(Entry::Latch(2, false))], vec![is(&[1], &[false])]);
    c.choices = Choices {
        leaves: vec![Name::State(1)],
        gates: Vec::new(),
        bits: vec![(X, S::leaf(0))],
    };
    for reads in [false, true] {
        assert_eq!(what(&build(reads), &c), open(What::Register(0)), "{reads}");
    }
    // The value 0 itself is one.
    c.choices.bits[0].1 = 0;
    for reads in [false, true] {
        assert_eq!(what(&build(reads), &c), Ok(()), "{reads}");
    }
}

/// Files with changed, dropped and added bytes: a refusal, never a panic.
#[test]
fn a_changed_file_with_a_fact_never_panics() {
    let d = three_states([Some(false); 2]);
    let wrong = three_states([Some(true); 2]);
    let mut file = Vec::new();
    three_states_proof().write(&mut file).unwrap();
    let mut s = 11u64;
    let mut draw = |n: usize| {
        s = s.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
        usize::try_from(s >> 33).unwrap() % n
    };
    let (mut read, mut accepted) = (0, 0);
    for _ in 0..20_000 {
        let mut f = file.clone();
        // The head is there in most files, else hardly one is read.
        let from = if draw(10) == 0 { 0 } else { 15 };
        for _ in 0..=draw(3) {
            let k = from + draw(f.len().saturating_sub(from).max(1));
            if k >= f.len() {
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
            let ask = |d| check(d, &c, &Dpll::default(), &Options::default());
            accepted += u32::from(ask(&d).is_ok());
            // From 11 the output is 1 at once.
            assert!(ask(&wrong).is_err(), "{c:?}");
        }
    }
    assert!(read > 100 && accepted > 10, "{read} {accepted}");
}
