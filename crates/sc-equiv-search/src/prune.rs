//! Latches that stay 0, and the smaller search AIG without them (untrusted).
//!
//! The gold side is dual-rail: an x latch next to each value latch. An unreset register starts
//! free with its x latch at 0, so most x latches are 0 in every reachable state, but the model
//! keeps their whole x logic. The search runs on a copy where those latches are the constant 0;
//! `model.aig` is never changed.
//!
//! [`zero_latches`] is a greatest fixed point over the latches that start at 0 (`Init::Zero`):
//! assume all of them are 0, evaluate the AIG in three values (0, 1, unknown) with every input
//! and every other latch unknown, and drop each latch whose next state is not the constant 0;
//! repeat until nothing is dropped. The survivors are 0 in every reachable state: they are 0 at
//! the start, and in any state where all survivors are 0 each next state is 0 whatever the
//! inputs and the other latches are. A latch that starts at 1 (the x latch of a register with an
//! x initial value) is never a candidate. The evaluation is structural constant propagation, so
//! it is sound and incomplete; it never simulates.
//!
//! The fixed point works on the AIG, not on the model IR: whatever x source the encoder emits (x
//! constant, x or out-of-range index, undriven net, x-init register) is a node that is not the
//! constant 0, so it needs no list of x sources, and an x that a constant masks is still pruned.
//!
//! [`Reduced`] is the search AIG: the zero latches replaced by 0, the gates rebuilt with
//! structural hashing and constant folding, and only the sequential cone of the bads, the
//! outputs and `first` kept. Every input is kept, in order, so a trace keeps its input lines.
//! [`Reduced`] maps candidates and traces back to the numbering of the model, and
//! [`Reduced::zero_lemmas`] gives the facts the witness must carry (`latch == 0` for each zero
//! latch), so the certificate check proves them again.
//!
//! Cost, `V` variables of the AIG: the fixed point evaluates each node once and then changes a
//! node at most once (a value only goes from a constant to unknown), with fanout lists, so it is
//! `O(V)` time and memory. The rebuild is one pass with one hash lookup per gate, the cone one
//! worklist pass: `O(V)`.

use std::collections::HashMap;

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, AigBuilder, Init, LatchId, Lit, NameTable, RailMap, Trace};

use crate::candidate::Candidate;

const ZERO: u8 = 0;
const ONE: u8 = 1;
const UNKNOWN: u8 = 2;

fn lit_value(val: &[u8], l: Lit) -> u8 {
    match val[l.var() as usize] {
        UNKNOWN => UNKNOWN,
        v => v ^ u8::from(l.is_negated()),
    }
}

fn and_value(val: &[u8], a: Lit, b: Lit) -> u8 {
    match (lit_value(val, a), lit_value(val, b)) {
        (ZERO, _) | (_, ZERO) => ZERO,
        (ONE, ONE) => ONE,
        _ => UNKNOWN,
    }
}

/// Compressed lists: `start[i]..start[i + 1]` indexes `items` for key `i`.
struct Lists {
    start: Vec<u32>,
    items: Vec<u32>,
}

impl Lists {
    fn new(keys: usize, pairs: &[(u32, u32)]) -> Lists {
        let mut start = vec![0u32; keys + 1];
        for &(k, _) in pairs {
            start[k as usize + 1] += 1;
        }
        for i in 0..keys {
            start[i + 1] += start[i];
        }
        let mut fill = start.clone();
        let mut items = vec![0u32; pairs.len()];
        for &(k, v) in pairs {
            items[fill[k as usize] as usize] = v;
            fill[k as usize] += 1;
        }
        Lists { start, items }
    }

    fn get(&self, k: u32) -> &[u32] {
        let (a, b) = (self.start[k as usize], self.start[k as usize + 1]);
        &self.items[a as usize..b as usize]
    }
}

/// The latches of `aig` that are 0 in every reachable state, by the greatest fixed point of the
/// module description, in creation order. `O(V)`.
#[must_use]
pub fn zero_latches(aig: &Aig) -> Vec<LatchId> {
    let n = aig.num_vars() as usize + 1;
    let latches = aig.latches();
    let mut val = vec![UNKNOWN; n];
    val[0] = ZERO;
    // A candidate is a latch that starts at 0 and has not been dropped.
    let mut cand = vec![false; latches.len()];
    let mut fanout = Vec::new();
    let mut readers = Vec::new();
    for var in 1..=aig.num_vars() {
        match aig.node(var) {
            Some(Node::Latch(id)) => {
                let l = &latches[id.index()];
                if l.init == Init::Zero {
                    cand[id.index()] = true;
                    val[var as usize] = ZERO;
                }
                readers.push((l.next.var(), u32::try_from(id.index()).unwrap_or(u32::MAX)));
            }
            Some(Node::And(a, b)) => {
                val[var as usize] = and_value(&val, a, b);
                fanout.push((a.var(), var));
                if b.var() != a.var() {
                    fanout.push((b.var(), var));
                }
            }
            Some(Node::Input(_)) | None => {}
        }
    }
    let fanout = Lists::new(n, &fanout);
    let readers = Lists::new(n, &readers);

    // Drop every candidate whose next state is not 0, then follow each node that becomes
    // unknown to its gates and to the latches it feeds.
    let mut changed: Vec<u32> = Vec::new();
    for (k, l) in latches.iter().enumerate() {
        if cand[k] && lit_value(&val, l.next) != ZERO {
            cand[k] = false;
            val[l.var as usize] = UNKNOWN;
            changed.push(l.var);
        }
    }
    while let Some(v) = changed.pop() {
        for &g in fanout.get(v) {
            if val[g as usize] == UNKNOWN {
                continue;
            }
            let Some(Node::And(a, b)) = aig.node(g) else {
                continue;
            };
            if and_value(&val, a, b) == UNKNOWN {
                val[g as usize] = UNKNOWN;
                changed.push(g);
            }
        }
        for &k in readers.get(v) {
            let l = &latches[k as usize];
            if cand[k as usize] && lit_value(&val, l.next) != ZERO {
                cand[k as usize] = false;
                val[l.var as usize] = UNKNOWN;
                changed.push(l.var);
            }
        }
    }
    latches
        .iter()
        .filter_map(|l| match aig.node(l.var) {
            Some(Node::Latch(id)) if cand[id.index()] => Some(id),
            _ => None,
        })
        .collect()
}

/// A node of the rebuilt graph before the cone is taken.
#[derive(Clone, Copy)]
enum Mid {
    Input(usize),
    Latch(usize),
    And(Lit, Lit),
}

fn through(map: &[Lit], l: Lit) -> Lit {
    let m = map[l.var() as usize];
    if l.is_negated() { !m } else { m }
}

/// The search AIG of a model and the maps back to the model, see the module description.
#[derive(Clone, Debug)]
pub struct Reduced {
    /// The AIG the search runs on: the bads and outputs of the model in the same order.
    pub aig: Aig,
    /// The x literal of each gold value literal of `aig` whose x rail is in `aig` and not 0.
    pub rails: RailMap,
    /// The register names of the latches of `aig`.
    pub names: NameTable,
    /// The `first` literal in `aig`.
    pub first: Lit,
    zeros: Vec<LatchId>,
    zero_vars: Vec<u32>,
    back: Vec<Lit>,
    back_rails: RailMap,
    latch_back: Vec<usize>,
    model_init: Vec<bool>,
    /// The search literal of each model latch variable that the search AIG keeps or folds to
    /// a constant.
    latch_fwd: std::collections::BTreeMap<u32, Lit>,
}

impl Reduced {
    /// The search AIG of `model` with the latches of [`zero_latches`] as 0. `O(V)`.
    #[must_use]
    pub fn new(model: &Aig, rails: &RailMap, names: &NameTable, first: Lit) -> Reduced {
        Reduced::with_zeros(model, rails, names, first, &zero_latches(model))
    }

    /// The search AIG of `model` with the latches `zeros` as 0. The set is not checked: a latch
    /// that is not 0 in every reachable state makes the search wrong, and the certificate check
    /// rejects the lemma [`Reduced::zero_lemmas`] gives for it. `O(V)`.
    #[must_use]
    pub fn with_zeros(
        model: &Aig,
        rails: &RailMap,
        names: &NameTable,
        first: Lit,
        zeros: &[LatchId],
    ) -> Reduced {
        let n = model.num_vars() as usize + 1;
        let mut zero = vec![false; n];
        let mut zero_vars = Vec::with_capacity(zeros.len());
        for &id in zeros {
            if let Some(l) = model.latch(id) {
                zero[l.var as usize] = true;
                zero_vars.push(l.var);
            }
        }

        let (mid, fwd) = rebuild(model, &zero);
        let keep = cone(model, &mid, &fwd, first);

        // The search AIG: every input, the kept latches, the kept gates.
        let input_names: Vec<&str> = model.inputs().map(|(s, _)| s).collect();
        let mut b = AigBuilder::new();
        let mut out: Vec<Option<Lit>> = vec![None; mid.len() + 1];
        out[0] = Some(Lit::FALSE);
        for (i, m) in mid.iter().enumerate() {
            if let Mid::Input(k) = m {
                out[i + 1] = Some(b.input(input_names.get(*k).copied().unwrap_or("")));
            }
        }
        let mut ids = Vec::new();
        let mut latch_back = Vec::new();
        let mut new_id: Vec<Option<LatchId>> = vec![None; model.latches().len()];
        for (i, m) in mid.iter().enumerate() {
            if let Mid::Latch(k) = m
                && keep[i + 1]
            {
                let l = &model.latches()[*k];
                let id = b.latch(l.name.clone(), l.init);
                out[i + 1] = Some(b.latch_lit(id));
                ids.push((id, *k));
                latch_back.push(*k);
                new_id[*k] = Some(id);
            }
        }
        let get = |out: &[Option<Lit>], l: Lit| -> Lit {
            let m = out[l.var() as usize].unwrap_or(Lit::FALSE);
            if l.is_negated() { !m } else { m }
        };
        for (i, m) in mid.iter().enumerate() {
            if let Mid::And(x, y) = m
                && keep[i + 1]
            {
                let g = b.and(get(&out, *x), get(&out, *y));
                out[i + 1] = Some(g);
            }
        }
        let model_to = |l: Lit| -> Option<Lit> {
            let m = through(&fwd, l);
            out[m.var() as usize].map(|o| if m.is_negated() { !o } else { o })
        };
        for (id, k) in &ids {
            let next = model_to(model.latches()[*k].next).unwrap_or(Lit::FALSE);
            b.set_next(*id, next);
        }
        for (name, l) in model.bads() {
            b.bad(name.clone(), model_to(*l).unwrap_or(Lit::FALSE));
        }
        for (name, l) in model.outputs() {
            b.output(name.clone(), model_to(*l).unwrap_or(Lit::FALSE));
        }
        let aig = match b.finish() {
            Ok(a) => a,
            Err(e) => unreachable!("the rebuilt graph reads only earlier nodes: {e}"),
        };

        let back = back_map(model, &aig, &model_to);
        let (new_rails, back_rails) = back_rails_of(rails, &aig, &back, &model_to);
        let mut new_names = NameTable::new();
        for (id, side, name) in names.iter() {
            if let Some(Some(nid)) = new_id.get(id.index()) {
                new_names.insert(*nid, side, name);
                if let Some(f) = names.flat(id) {
                    new_names.insert_flat(*nid, f);
                }
                if names.is_inverted(id) {
                    new_names.mark_inverted(*nid);
                }
            }
        }
        Reduced {
            first: model_to(first).unwrap_or(Lit::FALSE),
            aig,
            rails: new_rails,
            names: new_names,
            zeros: zeros.to_vec(),
            zero_vars,
            back,
            back_rails,
            latch_back,
            model_init: model
                .latches()
                .iter()
                .map(|l| l.init == Init::One)
                .collect(),
            latch_fwd: model
                .latches()
                .iter()
                .filter_map(|l| model_to(Lit::new(l.var, false)).map(|o| (l.var, o)))
                .collect(),
        }
    }

    /// The literal of the search AIG for the model latch literal `l`: the kept latch, or the
    /// constant a zero latch folds to. `None` for a literal that is not a latch of the model or
    /// a latch outside the cone of the search AIG.
    #[must_use]
    pub fn latch_lit(&self, l: Lit) -> Option<Lit> {
        let o = *self.latch_fwd.get(&l.var())?;
        Some(if l.is_negated() { !o } else { o })
    }

    /// The latches of the model taken as 0.
    #[must_use]
    pub fn zeros(&self) -> &[LatchId] {
        &self.zeros
    }

    /// The lemma `latch == 0` for each zero latch, in model literals (no x rail guards them).
    #[must_use]
    pub fn zero_lemmas(&self) -> Vec<Candidate> {
        self.zero_vars
            .iter()
            .map(|&v| Candidate::Const(Lit::new(v, false), false))
            .collect()
    }

    /// The rails of the model literals that the lemmas of [`Reduced::lemma_back`] name, with
    /// the guard each had in the search: the witness must guard them the same way.
    #[must_use]
    pub fn back_rails(&self) -> &RailMap {
        &self.back_rails
    }

    /// A candidate of the search AIG in model literals (positive, with the polarity moved into
    /// the relation; an `EqualWhen` keeps the literals the map gives, negated or constant).
    /// `None` when it names no variable or says nothing.
    #[must_use]
    pub fn lemma_back(&self, c: Candidate) -> Option<Candidate> {
        let m = |l: Lit| through(&self.back, l);
        match c {
            Candidate::Const(a, v) => {
                let a = m(a);
                (!a.is_const()).then(|| Candidate::Const(a.positive(), v ^ a.is_negated()))
            }
            Candidate::Equal(a, b) | Candidate::Inverse(a, b) => {
                let (a, b) = (m(a), m(b));
                // value(a) == value(b) ^ rel
                let rel = matches!(c, Candidate::Inverse(..));
                let inv = rel ^ a.is_negated() ^ b.is_negated();
                let (pa, pb) = (a.positive(), b.positive());
                match (pa.is_const(), pb.is_const()) {
                    (true, true) => None,
                    (true, false) => Some(Candidate::Const(
                        pb,
                        (a == Lit::TRUE) ^ rel ^ b.is_negated(),
                    )),
                    (false, true) => Some(Candidate::Const(
                        pa,
                        (b == Lit::TRUE) ^ rel ^ a.is_negated(),
                    )),
                    (false, false) if inv => Some(Candidate::Inverse(pa, pb)),
                    (false, false) => Some(Candidate::Equal(pa, pb)),
                }
            }
            // The literals keep the polarity the map gives them. A guard that is 0 leaves
            // nothing to say, and so does `a == b` when both are the same literal.
            Candidate::EqualWhen(x, y, when) => {
                let (x, y, when) = (m(x), m(y), m(when));
                if when == Lit::FALSE || x == y {
                    None
                } else if x == !y {
                    // `!when | x == !x`: `when` is 0.
                    (!when.is_const()).then(|| Candidate::Const(when.positive(), when.is_negated()))
                } else {
                    Some(Candidate::EqualWhen(x, y, when))
                }
            }
            // A clause keeps the polarity the map gives its literals. A literal that is 1
            // makes it true (nothing to say), a literal that is 0 leaves the rest, a literal
            // and its complement make it true.
            Candidate::Or2(..) | Candidate::Or3(..) => {
                let mut lits: Vec<Lit> = Vec::new();
                for l in c.lits() {
                    let l = m(l);
                    if l == Lit::TRUE {
                        return None;
                    }
                    if l != Lit::FALSE && !lits.contains(&l) {
                        lits.push(l);
                    }
                }
                if lits.iter().any(|&l| lits.contains(&!l)) {
                    return None;
                }
                match lits[..] {
                    [a] => Some(Candidate::Const(a.positive(), !a.is_negated())),
                    [a, b] => Some(Candidate::or2(a, b)),
                    [a, b, c3] => Some(Candidate::or3(a, b, c3)),
                    _ => None,
                }
            }
        }
    }

    /// A trace of the search AIG as a trace of the model: the same input lines, each kept latch
    /// starts at its value in the trace, and every other latch at its model reset value (1 for
    /// `Init::One`, else 0). A zero latch starts at 0, and a latch outside the cone reaches no
    /// bad of the search AIG, so the replay on the model gives the same bads.
    #[must_use]
    pub fn trace_back(&self, t: &Trace) -> Trace {
        let mut init = self.model_init.clone();
        for (k, &m) in self.latch_back.iter().enumerate() {
            init[m] = t.init.get(k).copied().unwrap_or(false);
        }
        Trace {
            init,
            steps: t.steps.clone(),
        }
    }
}

/// The graph with the zero latches as 0, gates hashed and folded, and the literal of each model
/// variable in it.
fn rebuild(model: &Aig, zero: &[bool]) -> (Vec<Mid>, Vec<Lit>) {
    let n = model.num_vars() as usize + 1;
    // The rebuilt graph: zero latches are 0, gates hashed and folded.
    let mut mid: Vec<Mid> = Vec::new();
    let mut fwd = vec![Lit::FALSE; n];
    let mut table: HashMap<(Lit, Lit), Lit> = HashMap::new();
    let next_mid =
        |mid: &Vec<Mid>| Lit::new(u32::try_from(mid.len() + 1).unwrap_or(u32::MAX), false);
    for var in 1..=model.num_vars() {
        let out = match model.node(var) {
            Some(Node::Input(k)) => {
                let l = next_mid(&mid);
                mid.push(Mid::Input(k));
                l
            }
            Some(Node::Latch(id)) => {
                if zero[var as usize] {
                    Lit::FALSE
                } else {
                    let l = next_mid(&mid);
                    mid.push(Mid::Latch(id.index()));
                    l
                }
            }
            Some(Node::And(a, b)) => {
                let (a, b) = (through(&fwd, a), through(&fwd, b));
                if a == Lit::FALSE || b == Lit::FALSE || a == !b {
                    Lit::FALSE
                } else if a == Lit::TRUE || a == b {
                    b
                } else if b == Lit::TRUE {
                    a
                } else {
                    let key = if a < b { (a, b) } else { (b, a) };
                    *table.entry(key).or_insert_with(|| {
                        let l = next_mid(&mid);
                        mid.push(Mid::And(key.0, key.1));
                        l
                    })
                }
            }
            None => Lit::FALSE,
        };
        fwd[var as usize] = out;
    }

    (mid, fwd)
}

/// Which nodes of the rebuilt graph are in the sequential cone of the bads, the outputs and
/// `first`.
fn cone(model: &Aig, mid: &[Mid], fwd: &[Lit], first: Lit) -> Vec<bool> {
    let mut keep = vec![false; mid.len() + 1];
    let mut work: Vec<u32> = model
        .bads()
        .iter()
        .chain(model.outputs())
        .map(|(_, l)| through(fwd, *l).var())
        .chain(std::iter::once(through(fwd, first).var()))
        .collect();
    while let Some(v) = work.pop() {
        if v == 0 || keep[v as usize] {
            continue;
        }
        keep[v as usize] = true;
        match mid[v as usize - 1] {
            Mid::Input(_) => {}
            Mid::Latch(k) => work.push(through(fwd, model.latches()[k].next).var()),
            Mid::And(a, b) => {
                work.push(a.var());
                work.push(b.var());
            }
        }
    }

    keep
}

/// The first model literal of each variable of `aig`, in model creation order.
fn back_map(model: &Aig, aig: &Aig, model_to: &dyn Fn(Lit) -> Option<Lit>) -> Vec<Lit> {
    let mut back = vec![Lit::FALSE; aig.num_vars() as usize + 1];
    let mut seen = vec![false; back.len()];
    seen[0] = true;
    for var in 1..=model.num_vars() {
        let Some(m) = model_to(Lit::new(var, false)) else {
            continue;
        };
        if !seen[m.var() as usize] {
            seen[m.var() as usize] = true;
            back[m.var() as usize] = Lit::new(var, m.is_negated());
        }
    }
    back
}

/// The rails of the search AIG and the matching rails of the model: for each representative
/// whose x literal is in the search AIG and not 0.
fn back_rails_of(
    rails: &RailMap,
    aig: &Aig,
    back: &[Lit],
    model_to: &dyn Fn(Lit) -> Option<Lit>,
) -> (RailMap, RailMap) {
    let mut new_rails = RailMap::new();
    let mut back_rails = RailMap::new();
    for v in 1..=aig.num_vars() {
        let r = back[v as usize];
        if let Some(x) = rails.get(r)
            && let Some(xn) = model_to(x)
            && xn != Lit::FALSE
        {
            new_rails.insert(Lit::new(v, false), xn);
            back_rails.insert(r, x);
        }
    }
    (new_rails, back_rails)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a failed unwrap is the failure"
)]
mod tests {
    use super::*;
    use sc_equiv_aig::eval;

    fn or(b: &mut AigBuilder, x: Lit, y: Lit) -> Lit {
        !b.and(!x, !y)
    }

    /// An x latch fed by an x constant (`kill ? x : 0`, x rail `kill & 1`), a latch fed by it
    /// through a register, an x latch of a free-start register (`x' = x & ld`), and the x latch
    /// of a register with an x initial value (starts at 1).
    #[test]
    fn x_sources_keep_their_latches_and_free_starts_are_zero() {
        let mut b = Aig::builder();
        let kill = b.input("kill");
        let ld = b.input("ld");
        let xk = b.latch("xk", Init::Zero);
        let xd = b.latch("xd", Init::Zero);
        let xf = b.latch("xf", Init::Zero);
        let xi = b.latch("xi", Init::One);
        let (lk, ld_, lf, li) = (
            b.latch_lit(xk),
            b.latch_lit(xd),
            b.latch_lit(xf),
            b.latch_lit(xi),
        );
        let xconst = b.and(kill, Lit::TRUE);
        b.set_next(xk, xconst);
        b.set_next(xd, lk);
        let hold = b.and(lf, ld);
        b.set_next(xf, hold);
        let keep_i = b.and(li, !ld);
        b.set_next(xi, keep_i);
        let any = or(&mut b, ld_, lf);
        b.bad("x", any);
        let aig = b.finish().unwrap();
        assert_eq!(zero_latches(&aig), vec![xf]);
    }

    /// A chain where each latch is 0 only while the next one is: the fixed point drops the
    /// whole chain from the one x source at its end, through the readers of each latch.
    #[test]
    fn the_fixed_point_follows_a_chain_of_latches() {
        let mut b = Aig::builder();
        let x = b.input("x");
        let ids: Vec<_> = (0..5)
            .map(|i| b.latch(format!("l{i}"), Init::Zero))
            .collect();
        for w in ids.windows(2) {
            let next = b.latch_lit(w[1]);
            b.set_next(w[0], next);
        }
        b.set_next(ids[4], x);
        let free = b.latch("free", Init::Zero);
        let lf = b.latch_lit(free);
        let l0 = b.latch_lit(ids[0]);
        let g = b.and(lf, l0);
        b.set_next(free, g);
        b.bad("b", l0);
        let aig = b.finish().unwrap();
        assert_eq!(zero_latches(&aig), vec![free]);
    }

    struct Mix(u64);

    impl Mix {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % (n as u64)).unwrap()
        }
    }

    /// A random AIG whose zero-start latches are often fed by and-trees of each other.
    fn random_aig(r: &mut Mix) -> Aig {
        let mut b = Aig::builder();
        let mut lits = vec![Lit::FALSE];
        for i in 0..3 {
            lits.push(b.input(format!("i{i}")));
        }
        let mut ids = Vec::new();
        for i in 0..8 {
            let init = match r.below(4) {
                0 => Init::One,
                1 => Init::Free,
                _ => Init::Zero,
            };
            let id = b.latch(format!("l{i}"), init);
            lits.push(b.latch_lit(id));
            ids.push(id);
        }
        for _ in 0..30 {
            let x = lits[r.below(lits.len())];
            let y = lits[r.below(lits.len())];
            let x = if r.below(2) == 0 { x } else { !x };
            let y = if r.below(3) == 0 { !y } else { y };
            lits.push(b.and(x, y));
        }
        for id in ids {
            let l = lits[r.below(lits.len())];
            b.set_next(id, if r.below(4) == 0 { !l } else { l });
        }
        for k in 0..3 {
            b.bad(format!("b{k}"), lits[lits.len() - 1 - r.below(10)]);
        }
        b.finish().unwrap()
    }

    /// On random AIGs and random traces: every zero latch is 0 in every step, the search AIG
    /// gives the bads of the model in every step, and the model literal behind each variable
    /// of the search AIG has its value.
    #[test]
    fn the_search_aig_agrees_with_the_model_on_random_traces() {
        let mut r = Mix(17);
        let mut pruned = 0;
        for _ in 0..300 {
            let aig = random_aig(&mut r);
            let zeros = zero_latches(&aig);
            pruned += zeros.len();
            let first = aig.latches()[0].var;
            let red = Reduced::new(
                &aig,
                &RailMap::new(),
                &NameTable::new(),
                Lit::new(first, false),
            );
            assert!(red.aig.num_ands() <= aig.num_ands());
            for _ in 0..4 {
                let t = Trace {
                    init: aig
                        .latches()
                        .iter()
                        .map(|l| match l.init {
                            Init::Zero => false,
                            Init::One => true,
                            Init::Free => r.below(2) == 1,
                        })
                        .collect(),
                    steps: (0..12)
                        .map(|_| (0..3).map(|_| r.below(2) == 1).collect())
                        .collect(),
                };
                let rt = Trace {
                    init: red.latch_back.iter().map(|&k| t.init[k]).collect(),
                    steps: t.steps.clone(),
                };
                let back = red.trace_back(&rt);
                assert_eq!(back.steps, t.steps);
                assert_eq!(back.check_shape(&aig), Ok(()));
                let eb = eval(&aig, &back);
                let (e, re) = (eval(&aig, &t), eval(&red.aig, &rt));
                for s in 0..12 {
                    for &z in &zeros {
                        assert!(!e.value(s, aig.latch_lit(z).unwrap()), "zero latch set");
                    }
                    for k in 0..3 {
                        assert_eq!(e.bad_at(k, s), re.bad_at(k, s));
                        assert_eq!(eb.bad_at(k, s), re.bad_at(k, s));
                    }
                    for v in 1..=red.aig.num_vars() {
                        assert_eq!(
                            e.value(s, red.back[v as usize]),
                            re.value(s, Lit::new(v, false))
                        );
                    }
                }
            }
        }
        assert!(pruned > 100, "the random AIGs prune too little: {pruned}");
    }

    #[test]
    fn lemmas_map_back_with_their_polarity() {
        let mut b = Aig::builder();
        let i = b.input("i");
        let z = b.latch("z", Init::Zero);
        let q = b.latch("q", Init::Free);
        let (lz, lq) = (b.latch_lit(z), b.latch_lit(q));
        let zz = b.and(lz, lz);
        b.set_next(z, zz);
        // `g` folds to `!i` once `z` is 0: `!(z | i)`.
        let g = b.and(!lz, !i);
        b.set_next(q, g);
        b.bad("b", lq);
        let aig = b.finish().unwrap();
        let red = Reduced::new(&aig, &RailMap::new(), &NameTable::new(), Lit::FALSE);
        assert_eq!(red.zeros(), &[z]);
        assert_eq!(red.zero_lemmas(), vec![Candidate::Const(lz, false)]);
        assert_eq!(red.aig.num_ands(), 0);
        let ri = Lit::new(red.aig.inputs().next().unwrap().1, false);
        let rq = Lit::new(red.aig.latches()[0].var, false);
        assert_eq!(red.aig.latches()[0].next, !ri);
        assert_eq!(
            red.lemma_back(Candidate::Equal(rq, ri)),
            Some(Candidate::Equal(lq, i))
        );
        assert_eq!(
            red.lemma_back(Candidate::Inverse(rq, ri)),
            Some(Candidate::Inverse(lq, i))
        );
        assert_eq!(
            red.lemma_back(Candidate::or2(!rq, ri)),
            Some(Candidate::or2(!lq, i))
        );
        assert_eq!(
            red.lemma_back(Candidate::or3(!rq, ri, Lit::FALSE)),
            Some(Candidate::or2(!lq, i)),
            "a literal at 0 leaves the rest"
        );
        assert_eq!(red.lemma_back(Candidate::or2(rq, !rq)), None, "a tautology");
        assert_eq!(red.lemma_back(Candidate::or2(ri, Lit::TRUE)), None);
        assert_eq!(
            red.lemma_back(Candidate::or2(!rq, Lit::FALSE)),
            Some(Candidate::Const(lq, false))
        );
        assert_eq!(
            red.lemma_back(Candidate::Const(rq, true)),
            Some(Candidate::Const(lq, true))
        );
        assert_eq!(
            red.lemma_back(Candidate::Equal(rq, Lit::FALSE)),
            Some(Candidate::Const(lq, false))
        );
        assert_eq!(
            red.lemma_back(Candidate::Inverse(Lit::FALSE, rq)),
            Some(Candidate::Const(lq, true))
        );
        // An excused equality keeps the polarity of each literal; a guard at 0 or one literal
        // on both sides says nothing, opposite literals say the guard is 0.
        assert_eq!(
            red.lemma_back(Candidate::EqualWhen(rq, !ri, ri)),
            Some(Candidate::EqualWhen(lq, !i, i))
        );
        assert_eq!(
            red.lemma_back(Candidate::EqualWhen(rq, ri, Lit::FALSE)),
            None
        );
        assert_eq!(red.lemma_back(Candidate::EqualWhen(rq, rq, ri)), None);
        assert_eq!(
            red.lemma_back(Candidate::EqualWhen(rq, !rq, !ri)),
            Some(Candidate::Const(i, true))
        );
    }
}
