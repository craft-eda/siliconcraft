//! The value of the undefined bits of gold.
//!
//! Gold has a free input for each undefined bit with its place (`sc_equiv_model::blast::fill`).
//! A [`Form`] says which function of the index and the rows the input stands for. [`choose`] picks
//! the form of each place by simulation: the one for which the most signals of gold above the
//! place equal some signal of the netlist. Synthesis gives an undefined bit a value too, and a
//! gold that has the same value there shares more logic with the netlist.
//!
//! The choice is not trusted: an undefined bit is read only where its x rail is 1, so any function
//! is right there, and a bad choice costs proofs. What is trusted is that gate, which the model
//! crate builds; [`reaches_defined`] looks for a gate that is missing, by simulation.
//!
//! First one form is tried for every place, so places that are read together are right together.
//! Then the places are judged one by one, in the order of how many places are below them: those
//! of one level against one simulation, in parallel, a few rounds. A round that loses matches is
//! taken back.
//!
//! Cost: a few simulations of [`WORDS`] words of the logic that the points read, each word a task,
//! and for each place and form at most [`WINDOW`] gates. Memory: the words of every variable, and
//! for each thread one window.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use sc_api::diag::Diagnostic;
use sc_equiv_aig::Lit;
use sc_equiv_aig::aig::Node;
use sc_equiv_model::blast::fill::{Kind, Place};
use sc_equiv_model::step::Step;
use sc_kernel::try_map;

use super::graph::{Readers, gate_reads, mix};
use super::view::{Logic, get, next_of, reached, run};

/// A function for the undefined bits of a place.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub(super) enum Form {
    /// 0.
    Zero,
    /// 1.
    One,
    /// A balanced tree of choices on the low bits of the index; a missing row is the other row.
    Tree,
    /// The row at the low bits of the index, 0 where there is none.
    LowElse0,
    /// The row at the low bits of the index, 1 where there is none.
    LowElse1,
    /// The first row or arm.
    First,
    /// The last row or arm.
    Last,
}

/// The forms in the order they are tried: the earlier one wins a tie.
const FORMS: [Form; 7] = [
    Form::Zero,
    Form::Tree,
    Form::LowElse0,
    Form::Last,
    Form::One,
    Form::First,
    Form::LowElse1,
];

/// The words of 64 patterns of the simulation.
const WORDS: usize = 16;

/// The words of 64 patterns that look for an undefined bit that reaches a defined one.
const GATE_WORDS: u64 = 4;

/// The gates above a place that one form may change before the count stops.
const WINDOW: usize = 2000;

/// The rounds in which the places of one level are judged, at most.
const ROUNDS: u32 = 4;

/// No undefined bit.
const NONE: u32 = u32::MAX;

/// The form of every place, and the undefined bit of each variable.
#[derive(Clone, Debug)]
pub(super) struct Forms {
    /// By place; `None` reads as "any form" in [`Forms::reads`] and has no value.
    form: Vec<Option<Form>>,
    /// By variable: the position in the bits of the step, or [`NONE`].
    at: Vec<u32>,
}

impl Forms {
    fn all(step: &Step, form: Option<Form>) -> Forms {
        let mut at = vec![NONE; step.aig.num_vars() as usize + 1];
        for (b, k) in step.fills.bits.iter().zip(0..) {
            at[b.var.var() as usize] = k;
        }
        Forms {
            form: vec![form; step.fills.places.len()],
            at,
        }
    }

    /// Every undefined bit is 0.
    pub(super) fn zero(step: &Step) -> Forms {
        Forms::all(step, Some(Form::Zero))
    }

    /// The place and the bit of variable `v` when it is an undefined bit.
    fn place<'a>(&self, step: &'a Step, v: u32) -> Option<(usize, &'a Place, u32)> {
        let k = self.at[v as usize];
        if k == NONE {
            return None;
        }
        let b = &step.fills.bits[k as usize];
        let p = b.place as usize;
        Some((p, &step.fills.places[p], b.bit))
    }

    /// Whether variable `v` is an undefined bit.
    pub(super) fn is_undefined(&self, v: u32) -> bool {
        self.at[v as usize] != NONE
    }

    /// The literals that variable `v` reads when it is an undefined bit.
    pub(super) fn reads(&self, step: &Step, v: u32, f: &mut dyn FnMut(Lit)) {
        let Some((p, place, bit)) = self.place(step, v) else {
            return;
        };
        let rows = |f: &mut dyn FnMut(Lit)| rows_of(place, bit).0.into_iter().for_each(f);
        match self.form[p] {
            Some(Form::Zero | Form::One) => {}
            Some(form) if !fits(place, form) => {}
            Some(Form::First) => rows_of(place, bit)
                .0
                .first()
                .copied()
                .into_iter()
                .for_each(f),
            Some(Form::Last) => rows_of(place, bit)
                .0
                .last()
                .copied()
                .into_iter()
                .for_each(f),
            Some(Form::Tree | Form::LowElse0 | Form::LowElse1) | None => {
                rows(f);
                place.idx.iter().copied().for_each(f);
            }
        }
    }

    /// The value of variable `v` when it is an undefined bit.
    pub(super) fn value<L: Logic>(
        &self,
        step: &Step,
        v: u32,
        g: &mut L,
        vals: &[L::V],
    ) -> Option<L::V> {
        let (p, place, bit) = self.place(step, v)?;
        Some(build(place, bit, self.form[p]?, g, vals))
    }

    /// The number of places of each form, for the counts of the run.
    pub(super) fn census(&self) -> Vec<(Form, u64)> {
        FORMS
            .iter()
            .map(|f| {
                (
                    *f,
                    self.form.iter().filter(|x| **x == Some(*f)).count() as u64,
                )
            })
            .collect()
    }
}

/// The rows that bit `bit` of the result reads, by index, and whether the indices are 0, 1, ...
fn rows_of(p: &Place, bit: u32) -> (Vec<Lit>, bool) {
    let mut keyed: Vec<(u64, Lit)> = match p.kind {
        Kind::Slice => p
            .rows
            .iter()
            .filter(|r| r.0 >= u64::from(bit))
            .map(|r| (r.0 - u64::from(bit), r.1[0]))
            .collect(),
        Kind::Read | Kind::Arm | Kind::Const => p
            .rows
            .iter()
            .filter_map(|(k, r)| Some((*k, *r.get(bit as usize)?)))
            .collect(),
    };
    keyed.sort_by_key(|r| r.0);
    let dense = !p.idx.is_empty() && keyed.iter().zip(0..).all(|(r, k)| r.0 == k);
    (keyed.into_iter().map(|r| r.1).collect(), dense)
}

/// Whether a form says something of its own for this place.
fn fits(p: &Place, f: Form) -> bool {
    match f {
        Form::Zero | Form::One => true,
        Form::First | Form::Last => !p.rows.is_empty() && p.kind != Kind::Slice,
        Form::Tree | Form::LowElse0 | Form::LowElse1 => {
            matches!(p.kind, Kind::Read | Kind::Slice) && !p.rows.is_empty() && rows_of(p, 0).1
        }
    }
}

/// The value of bit `bit` of a place under a form; 0 for a form that does not fit.
#[allow(
    clippy::many_single_char_names,
    reason = "p, g, l and s are the place, the logic, a literal and a select"
)]
fn build<L: Logic>(p: &Place, bit: u32, form: Form, g: &mut L, vals: &[L::V]) -> L::V {
    let zero = g.constant(false);
    if !fits(p, form) {
        return zero;
    }
    let (rows, _) = rows_of(p, bit);
    let one_of = |g: &L, l: Option<&Lit>| l.map(|l| get(g, vals, *l));
    match form {
        Form::Zero => zero,
        Form::One => g.constant(true),
        Form::First => one_of(g, rows.first()).unwrap_or(zero),
        Form::Last => one_of(g, rows.last()).unwrap_or(zero),
        Form::Tree | Form::LowElse0 | Form::LowElse1 => {
            let pad = (form != Form::Tree).then(|| g.constant(form == Form::LowElse1));
            let mut layer: Vec<L::V> = rows.iter().map(|l| get(g, vals, *l)).collect();
            // A slice shifts by an index that can also name the end of the value.
            let n = p.rows.len() + usize::from(p.kind == Kind::Slice);
            let bits = n.saturating_sub(1).bit_width();
            for s in p.idx.iter().take(bits as usize) {
                let s = get(g, vals, *s);
                layer = layer
                    .chunks(2)
                    .map(|c| match (c.get(1), &pad) {
                        (Some(hi), _) => g.mux(&s, hi, &c[0]),
                        (None, Some(z)) => g.mux(&s, z, &c[0]),
                        (None, None) => c[0].clone(),
                    })
                    .collect();
            }
            layer.into_iter().next().unwrap_or(zero)
        }
    }
}

/// One word of 64 patterns.
pub(super) struct Word;

impl Logic for Word {
    type V = u64;
    fn constant(&mut self, one: bool) -> u64 {
        if one { u64::MAX } else { 0 }
    }
    fn not(&self, v: &u64) -> u64 {
        !v
    }
    fn and(&mut self, a: &u64, b: &u64) -> u64 {
        a & b
    }
}

/// The names of the compared bits and register bits of gold that are defined and change with the
/// value of an undefined bit, by simulation: none in a graph that gates every undefined bit.
///
/// Every state of gold and every input is random, and so is each undefined bit, against the
/// values under `forms`. Each word is a task; a thread holds two values for each variable.
pub(super) fn reaches_defined(
    step: &Step,
    forms: &Forms,
    seed: u64,
) -> Result<Vec<String>, Diagnostic> {
    // A bit without a form is a variable of its own.
    let any = Forms::all(step, None);
    let roots: Vec<(Lit, Lit)> = step
        .compares
        .iter()
        .map(|c| (c.gold, c.undefined))
        .chain(step.gold.iter().map(|g| (g.next, g.undefined)))
        .collect();
    let live = reached(step, &any, roots.iter().flat_map(|r| [r.0, r.1]));
    let words: Vec<u64> = (0..GATE_WORDS).collect();
    let wrong = try_map(&words, |_, k| {
        let mut leaf = |_: &mut Word, v: u32| mix(seed ^ mix(u64::from(v) << 8 ^ k));
        let a = run(step, forms, &live, &mut Word, &mut leaf);
        let b = run(step, &any, &live, &mut Word, &mut leaf);
        let differs = |(v, u): &(Lit, Lit)| {
            let [va, vb] = [&a, &b].map(|x| get(&Word, x, *v));
            let [ua, ub] = [&a, &b].map(|x| get(&Word, x, *u));
            ((ua ^ ub) | (!ua & (va ^ vb))) != 0
        };
        Ok(roots.iter().map(differs).collect::<Vec<bool>>())
    })?;
    let name = |k: usize| match step.compares.get(k) {
        Some(c) => c.bit.clone(),
        None => super::name_of(step, step.gold[k - step.compares.len()].latch.var()),
    };
    Ok((0..roots.len())
        .filter(|k| wrong.iter().any(|w| w[*k]))
        .map(name)
        .collect())
}

type Row = [u64; WORDS];

/// A hash of a row up to complement.
fn key(r: &Row) -> u64 {
    let f = 0u64.wrapping_sub(r[0] & 1);
    r.iter().fold(7, |h, x| mix(h ^ x ^ f))
}

/// The values of every live variable, one vector for each word.
struct Sim(Vec<Vec<u64>>);

impl Sim {
    fn row(&self, v: u32) -> Row {
        std::array::from_fn(|w| self.0[w][v as usize])
    }

    fn get(&self, l: Lit) -> Row {
        let r = self.row(l.var());
        if l.is_negated() { r.map(|x| !x) } else { r }
    }
}

/// What the choice works on.
struct Choice<'a> {
    step: &'a Step,
    /// What stands for a gold register bit: a literal of the netlist or a constant.
    entry: &'a (dyn Fn(u32) -> Option<Lit> + Sync),
    seed: u64,
    live: Vec<bool>,
    /// The live gates of gold.
    gold: Vec<u32>,
    readers: Readers,
    /// The keys of the signals of the netlist, sorted.
    table: Vec<u64>,
}

/// The gates that are counted in one task.
const CHUNK: usize = 1 << 14;

impl Choice<'_> {
    fn simulate(&self, forms: &Forms) -> Result<Sim, Diagnostic> {
        let words: Vec<u64> = (0..WORDS as u64).collect();
        Ok(Sim(try_map(&words, |_, k| {
            Ok(run(self.step, forms, &self.live, &mut Word, &mut |_, v| {
                let l = (self.entry)(v).unwrap_or(Lit::new(v, false));
                let x = if l.is_const() {
                    0
                } else {
                    let s = |j: u64| mix(self.seed ^ mix(u64::from(l.var()) << 8 ^ (k + j)));
                    // One word of eight has few ones and one few zeros.
                    match k % 8 {
                        6 => s(0) & s(64) & s(128),
                        7 => s(0) | s(64) | s(128),
                        _ => s(0),
                    }
                };
                if l.is_negated() { !x } else { x }
            }))
        })?))
    }

    /// Whether a signal of the netlist has the values of `key`.
    fn matches(&self, key: u64) -> bool {
        self.table.binary_search(&key).is_ok()
    }

    /// The gates of gold with a signal of the netlist that has the same values.
    fn matched(&self, sim: &Sim) -> Result<usize, Diagnostic> {
        let parts: Vec<&[u32]> = self.gold.chunks(CHUNK).collect();
        Ok(try_map(&parts, |_, p| {
            Ok(p.iter()
                .filter(|v| self.matches(key(&sim.row(**v))))
                .count())
        })?
        .into_iter()
        .sum())
    }

    /// The values of the bits `bits` of a place under a form, and the same where they can be read:
    /// 0 for an index that has a row.
    fn trial(&self, sim: &Sim, p: &Place, bits: &[u32], form: Form) -> (Vec<Row>, Vec<Row>) {
        let mut full = Vec::with_capacity(bits.len());
        let mut read = Vec::with_capacity(bits.len());
        for b in bits {
            let bit = self.step.fills.bits[*b as usize].bit;
            let r: Row = std::array::from_fn(|w| build(p, bit, form, &mut Word, &sim.0[w]));
            full.push(r);
            read.push(mask(sim, p, bit, r));
        }
        (full, read)
    }

    /// The best form of place `p` when it is not the present one.
    fn judge(&self, sim: &Sim, p: &Place, bits: &[u32], now: Form) -> Option<Form> {
        // The forms with different values, by the values of the bits.
        let mut tried: Vec<(Form, Vec<Row>, Vec<Row>)> = Vec::new();
        for f in std::iter::once(now).chain(FORMS) {
            if !fits(p, f) {
                continue;
            }
            let (full, read) = self.trial(sim, p, bits, f);
            if tried.iter().all(|t| t.2 != read) {
                tried.push((f, full, read));
            }
        }
        if tried.len() < 2 {
            return None;
        }
        // For each form the gates above that change, in order, until the window is full.
        let mut stop = u32::MAX;
        let runs: Vec<Vec<(u32, u64)>> = tried
            .iter()
            .map(|(_, rows, _)| self.above(sim, bits, rows, &mut stop))
            .collect();
        let mut all: Vec<u32> = runs
            .iter()
            .flatten()
            .map(|x| x.0)
            .filter(|v| *v < stop)
            .collect();
        all.sort_unstable();
        all.dedup();
        let score: Vec<usize> = runs
            .iter()
            .map(|r| {
                let changed: BTreeMap<u32, u64> = r.iter().copied().collect();
                let matches = |v: &&u32| {
                    let k = changed.get(v).copied();
                    self.matches(k.unwrap_or_else(|| key(&sim.row(**v))))
                };
                all.iter().filter(matches).count()
            })
            .collect();
        let best = score.iter().copied().max().unwrap_or(0);
        let w = score.iter().position(|s| *s == best).unwrap_or(0);
        (w != 0).then(|| tried[w].0)
    }

    /// The gates above the bits that change when the bits have the values `rows`, with the keys
    /// of their new values. `stop` drops to the first gate that the window leaves out.
    fn above(&self, sim: &Sim, bits: &[u32], rows: &[Row], stop: &mut u32) -> Vec<(u32, u64)> {
        let mut over: BTreeMap<u32, Row> = BTreeMap::new();
        let mut heap: BinaryHeap<Reverse<u32>> = BinaryHeap::new();
        let push = |heap: &mut BinaryHeap<Reverse<u32>>, v: u32| {
            heap.extend(self.readers.of(v).iter().map(|u| Reverse(*u)));
        };
        for (b, r) in bits.iter().zip(rows) {
            let v = self.step.fills.bits[*b as usize].var.var();
            if *r != sim.row(v) {
                over.insert(v, *r);
                push(&mut heap, v);
            }
        }
        let mut changed = Vec::new();
        let mut last = 0;
        while let Some(Reverse(v)) = heap.pop() {
            if v == last || !self.live[v as usize] {
                continue;
            }
            last = v;
            if changed.len() >= WINDOW {
                *stop = (*stop).min(v);
                break;
            }
            let Some(Node::And(a, b)) = self.step.aig.node(v) else {
                continue;
            };
            let val = |l: Lit| match over.get(&l.var()) {
                Some(r) if l.is_negated() => r.map(|x| !x),
                Some(r) => *r,
                None => sim.get(l),
            };
            let (a, b) = (val(a), val(b));
            let r: Row = std::array::from_fn(|k| a[k] & b[k]);
            if r != sim.row(v) {
                changed.push((v, key(&r)));
                over.insert(v, r);
                push(&mut heap, v);
            }
        }
        changed
    }
}

/// `r` where the index names no row.
fn mask(sim: &Sim, p: &Place, bit: u32, mut r: Row) -> Row {
    if !matches!(p.kind, Kind::Read | Kind::Slice) {
        return r;
    }
    for (k, _) in &p.rows {
        let k = if p.kind == Kind::Slice {
            match k.checked_sub(u64::from(bit)) {
                Some(k) => k,
                None => continue,
            }
        } else {
            *k
        };
        let mut hit = [u64::MAX; WORDS];
        for (j, l) in p.idx.iter().enumerate() {
            let one = j < 64 && k >> j & 1 == 1;
            for (h, x) in hit.iter_mut().zip(sim.get(*l)) {
                *h &= if one { x } else { !x };
            }
        }
        for (r, h) in r.iter_mut().zip(hit) {
            *r &= !h;
        }
    }
    r
}

/// Chooses the form of every place. `entry` gives the literal that stands for a gold register
/// bit. The answer depends on the step, the entries and the seed only.
///
/// # Errors
/// A diagnostic of the parallel map (a cancel).
pub(super) fn choose(
    step: &Step,
    entry: &(dyn Fn(u32) -> Option<Lit> + Sync),
    seed: u64,
) -> Result<Forms, Diagnostic> {
    let mut now = Forms::zero(step);
    if step.fills.bits.is_empty() {
        return Ok(now);
    }
    let any = Forms::all(step, None);
    let gold_roots = step
        .compares
        .iter()
        .map(|c| c.gold)
        .chain(step.gold.iter().map(|g| g.next));
    let gold = reached(step, &any, gold_roots);
    let net_roots = step
        .compares
        .iter()
        .map(|c| c.imp)
        .chain(step.imp.iter().filter_map(|l| next_of(&step.aig, l.var())));
    let net = reached(step, &any, net_roots);
    let n = gold.len();
    // The bits of each place that gold reads, and the number of places below a variable.
    let mut of: Vec<Vec<u32>> = vec![Vec::new(); step.fills.places.len()];
    for (b, k) in step.fills.bits.iter().zip(0..) {
        if gold[b.var.var() as usize] {
            of[b.place as usize].push(k);
        }
    }
    let mut level = vec![0u32; n];
    let mut place_level = vec![0u32; of.len()];
    let mut gates = Vec::new();
    for v in 1..u32::try_from(n).unwrap_or(u32::MAX) {
        if !gold[v as usize] {
            continue;
        }
        if let Some(Node::And(a, b)) = step.aig.node(v) {
            level[v as usize] = level[a.var() as usize].max(level[b.var() as usize]);
            if v <= step.gold_end {
                gates.push(v);
            }
        } else if let Some((p, _, _)) = any.place(step, v) {
            let mut l = 0;
            any.reads(step, v, &mut |r| l = l.max(level[r.var() as usize]));
            level[v as usize] = l + 1;
            place_level[p] = place_level[p].max(l + 1);
        }
    }
    drop(level);
    let mut c = Choice {
        step,
        entry,
        seed,
        live: gold.iter().zip(&net).map(|(a, b)| *a || *b).collect(),
        gold: gates,
        readers: Readers::new(n, |f| gate_reads(&step.aig, f)),
        table: Vec::new(),
    };
    let mut sim = c.simulate(&now)?;
    // The netlist reads no signal of gold, so its values do not change with a form.
    for v in step.gold_end + 1..u32::try_from(n).unwrap_or(u32::MAX) {
        if net[v as usize] && matches!(step.aig.node(v), Some(Node::And(..))) {
            c.table.push(key(&sim.row(v)));
        }
    }
    c.table.sort_unstable();
    c.table.dedup();
    let mut matched = c.matched(&sim)?;
    for f in FORMS.into_iter().skip(1) {
        let mut trial = now.clone();
        for (t, p) in trial.form.iter_mut().zip(&step.fills.places) {
            *t = Some(if fits(p, f) { f } else { Form::Zero });
        }
        let s = c.simulate(&trial)?;
        let m = c.matched(&s)?;
        if m > matched {
            (matched, now, sim) = (m, trial, s);
        }
    }
    for l in 1..=place_level.iter().copied().max().unwrap_or(0) {
        let here: Vec<usize> = (0..of.len())
            .filter(|p| place_level[*p] == l && !of[*p].is_empty())
            .collect();
        for _ in 0..ROUNDS {
            let picks = try_map(&here, |_, p| {
                let form = now.form[*p].unwrap_or(Form::Zero);
                Ok(c.judge(&sim, &step.fills.places[*p], &of[*p], form))
            })?;
            if picks.iter().all(Option::is_none) {
                break;
            }
            let mut trial = now.clone();
            for (p, f) in here.iter().zip(picks) {
                if let Some(f) = f {
                    trial.form[*p] = Some(f);
                }
            }
            // Changes that are right alone can be wrong together: a round has to pay.
            let s = c.simulate(&trial)?;
            let m = c.matched(&s)?;
            if m < matched {
                break;
            }
            (matched, now, sim) = (m, trial, s);
        }
    }
    Ok(now)
}
