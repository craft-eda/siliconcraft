//! Values for the undefined bits of gold.
//!
//! Gold has a free input for each undefined bit with its place (`sc_equiv_model::blast::fill`).
//! A claim that is left open for free values can hold for chosen ones, because synthesis gave these
//! bits a value too, and a gold that has the same value shares more logic with the netlist: two
//! sums are one word then. A [`Form`] says which function of the index and the rows the input stands
//! for. [`choose`] picks the form of each place by simulation: the one for which the most signals of
//! gold above the place equal some signal of the netlist. [`Choices`] is the one graph of all
//! values; the claims, the reset phase, the checker and [`leaks`] read it.
//!
//! The choice is not trusted: the checker makes the claims with it again, and refuses a value that
//! reads more than the netlist and the inputs. What rests on the encoder is that the input reaches no
//! bit that is defined. [`leaks`] looks for one that it does reach, by simulation.
//!
//! First one form is tried for every place, so places that are read together are right together.
//! Then the places are judged one by one, in the order of how many places are below them: those
//! of one level against one simulation, in parallel, a few rounds. A round that loses matches is
//! taken back.
//!
//! Cost: up to 7 simulations, and [`ROUNDS`] for each level of places that read each other, of
//! [`WORDS`] words of the logic that the points read, each word a task,
//! and for each place and form at most [`WINDOW`] gates. Memory: the words of every variable, and
//! for each thread one window. A design without an open claim pays nothing.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use sc_api::diag::Diagnostic;
use sc_equiv_aig::Lit;
use sc_equiv_aig::aig::Node;
use sc_equiv_cert::cones::file as cert;
use sc_equiv_model::blast::fill::{Kind, Place};
use sc_equiv_model::step::Step;
use sc_kernel::try_map;

use super::certify;
use super::graph::{Edge, Graph, Readers, gate_reads, mix};
use super::map::RegisterMap;
use super::points::Point;
use super::view::{self, Logic, Word, get, next_of};

/// A function for the undefined bits of a place.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
enum Form {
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

/// The gates above a place that one form may change before the count stops.
const WINDOW: usize = 2000;

/// The rounds in which the places of one level are judged, at most.
const ROUNDS: u32 = 4;

/// No undefined bit.
const NONE: u32 = u32::MAX;

/// The form of every place, and the undefined bit of each variable.
#[derive(Clone, Debug)]
struct Forms {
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
    fn zero(step: &Step) -> Forms {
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

    /// The literals that variable `v` reads when it is an undefined bit.
    fn reads(&self, step: &Step, v: u32, f: &mut dyn FnMut(Lit)) {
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
    fn value<L: Logic>(&self, step: &Step, v: u32, g: &mut L, vals: &[L::V]) -> Option<L::V> {
        let (p, place, bit) = self.place(step, v)?;
        Some(build(place, bit, self.form[p]?, g, vals))
    }
}

/// The variables that `roots` read, through the gates and the forms.
fn reached(step: &Step, forms: &Forms, roots: impl Iterator<Item = Lit>) -> Vec<bool> {
    let mut seen = vec![false; step.aig.num_vars() as usize + 1];
    let mut stack: Vec<u32> = roots.map(Lit::var).collect();
    while let Some(v) = stack.pop() {
        if std::mem::replace(&mut seen[v as usize], true) {
            continue;
        }
        if let Some(Node::And(a, b)) = step.aig.node(v) {
            stack.extend([a.var(), b.var()]);
        } else {
            forms.reads(step, v, &mut |l| stack.push(l.var()));
        }
    }
    seen
}

/// The values of the variables marked in `live`; an undefined bit has the one of its form.
fn run<L: Logic>(
    step: &Step,
    forms: &Forms,
    live: &[bool],
    g: &mut L,
    leaf: &mut dyn FnMut(&mut L, u32) -> L::V,
) -> Vec<L::V> {
    view::run_with(step, live, g, &mut |g, v, vals| {
        forms.value(step, v, g, vals).unwrap_or_else(|| leaf(g, v))
    })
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
fn choose(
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

/// The values of undefined bits as functions of the netlist and the inputs, one graph for all.
#[derive(Clone, Debug, Default)]
pub(super) struct Choices {
    /// The register bit of the netlist or the input behind each leaf, by variable of the step. Never a
    /// flop with an entry in the map: what its entry names stands for it, and the checker refuses it.
    leaves: Vec<u32>,
    /// The gates after the leaves, as in the certificate.
    gates: Vec<(bool, [u32; 2])>,
    /// For each variable of the step that has a value its literal in the graph.
    value: BTreeMap<u32, u32>,
}

impl Choices {
    pub(super) fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    /// Whether variable `v` has a value.
    pub(super) fn has(&self, v: u32) -> bool {
        self.value.contains_key(&v)
    }

    /// The variables of the step that the values read.
    pub(super) fn leaves(&self) -> &[u32] {
        &self.leaves
    }

    /// The value of each node of the graph, for [`Choices::get`]; `leaf` gives a variable of the step.
    pub(super) fn values<L: Logic>(
        &self,
        g: &mut L,
        leaf: &mut dyn FnMut(&mut L, u32) -> L::V,
    ) -> Vec<L::V> {
        let mut values = vec![g.constant(false)];
        for l in &self.leaves {
            let x = leaf(g, *l);
            values.push(x);
        }
        for (xor, [a, b]) in &self.gates {
            let (a, b) = (at(g, &values, *a), at(g, &values, *b));
            let x = if *xor {
                let n = g.not(&b);
                g.mux(&a, &n, &b)
            } else {
                g.and(&a, &b)
            };
            values.push(x);
        }
        values
    }

    /// The value of variable `v` when it has one.
    pub(super) fn get<L: Logic>(&self, g: &L, values: &[L::V], v: u32) -> Option<L::V> {
        self.value.get(&v).map(|l| at(g, values, *l))
    }

    /// The variables whose value reads a leaf for which `is` holds.
    pub(super) fn reading(&self, is: &dyn Fn(u32) -> bool) -> BTreeSet<u32> {
        let reads = self.values(&mut view::Any, &mut |_, v| is(v));
        let of = self
            .value
            .iter()
            .filter(|(_, l)| reads[(**l >> 1) as usize]);
        of.map(|(v, _)| *v).collect()
    }

    /// Random functions in place of the values, for a test: any function is right where the encoder is.
    pub(super) fn randomize(&mut self, step: &Step, map: &RegisterMap, seed: u64) {
        let mut at = seed;
        let mut below = |n: usize| {
            at = mix(at.wrapping_add(1));
            number((at >> 32) as usize % n)
        };
        let banned: BTreeSet<u32> = { step.undefined.iter() }
            .chain(step.boxes.iter().flat_map(|b| &b.outputs))
            .chain(step.ticks.iter().map(|t| &t.input))
            .map(|l| l.var())
            .collect();
        let inputs = step.aig.inputs().map(|i| i.1);
        self.leaves = { step.imp.iter().map(|l| l.var()).chain(inputs) }
            .filter(|v| !banned.contains(v) && map.stands_for(*v).is_none())
            .collect();
        self.gates.clear();
        for k in 0..2 * self.leaves.len() {
            let n = 2 * (1 + self.leaves.len() + k);
            self.gates.push((below(3) == 0, [below(n), below(n)]));
        }
        let n = 2 * (1 + self.leaves.len() + self.gates.len());
        self.value.values_mut().for_each(|l| *l = below(n));
    }

    /// The choices for the checker.
    pub(super) fn certificate(&self, step: &Step) -> cert::Choices {
        let input = |v: u32| match step.aig.node(v) {
            Some(Node::Input(k)) => u32::try_from(k).unwrap_or(u32::MAX),
            _ => u32::MAX,
        };
        cert::Choices {
            leaves: { self.leaves.iter() }
                .map(|v| certify::name(step, *v, 0))
                .collect(),
            gates: self.gates.clone(),
            bits: self.value.iter().map(|(v, l)| (input(*v), *l)).collect(),
        }
    }
}

fn at<L: Logic>(g: &L, values: &[L::V], l: u32) -> L::V {
    let v = &values[(l >> 1) as usize];
    if l & 1 == 1 { g.not(v) } else { v.clone() }
}

/// Values for the undefined bits that `points` read, chosen for a match with the netlist. A bit whose
/// function reads what a value may not read, a gold register bit without an entry or the output of a
/// cell, is 0.
///
/// # Errors
/// A diagnostic of the parallel map (a cancel).
pub(super) fn choices(
    step: &Step,
    map: &RegisterMap,
    points: &[Point],
    seed: u64,
) -> Result<Choices, Diagnostic> {
    if step.undefined.is_empty() {
        return Ok(Choices::default());
    }
    let live = view::reached(step, points.iter().flat_map(Point::lits));
    if !step.undefined.iter().any(|l| live[l.var() as usize]) {
        return Ok(Choices::default());
    }
    let forms = choose(step, &|v| map.stands_for(v), seed)?;
    let mut banned = vec![false; step.aig.num_vars() as usize + 1];
    for l in step.boxes.iter().flat_map(|b| &b.outputs) {
        banned[l.var() as usize] = true;
    }
    for g in &step.gold {
        let v = g.latch.var();
        banned[v as usize] = map.stands_for(v).is_none();
    }
    // The netlist has its own reading of an input that it shares.
    let next = step.imp.iter().filter_map(|l| next_of(&step.aig, l.var()));
    let netlist = view::reached(step, next.chain(step.compares.iter().map(|c| c.imp)));

    // What the values read, and then their graph.
    let bits = || {
        let bits = step.undefined.iter().map(|l| l.var());
        bits.filter(|v| live[*v as usize] && !netlist[*v as usize])
    };
    let reads = reached(step, &forms, bits().map(|v| Lit::new(v, false)));
    let mut graph = Graph::new();
    let mut leaves: BTreeMap<u32, Edge> = BTreeMap::new();
    let mut legal: BTreeMap<usize, Vec<Edge>> = BTreeMap::new();
    // A bit whose value reads a banned variable is 0, and so is not banned for those above it.
    let mut taint = banned;
    let mut zero = vec![false; taint.len()];
    for v in (1..taint.len()).filter(|v| reads[*v]) {
        let var = number(v);
        if let Some(Node::And(a, b)) = step.aig.node(var) {
            taint[v] = taint[a.var() as usize] || taint[b.var() as usize];
        } else if forms.place(step, var).is_some() {
            forms.reads(step, var, &mut |l| zero[v] |= taint[l.var() as usize]);
        }
    }
    let vals = view::run_with(step, &reads, &mut graph, &mut |g, v, vals| {
        if zero[v as usize] || taint[v as usize] {
            return Edge::FALSE;
        }
        if let Some(x) = forms.value(step, v, g, vals) {
            return x;
        }
        let l = map.stands_for(v).unwrap_or(Lit::new(v, false));
        if l.is_const() {
            return Edge::FALSE.flip(l == Lit::TRUE);
        }
        // A claim about the states of the facts reads the legal value of a flop, and a value reads the
        // flop itself. So a value makes the legal one of it for the two to agree.
        let mut own = |g: &mut Graph, v: u32| *leaves.entry(v).or_insert_with(|| g.leaf());
        let e = match map.fact_at(l.var()) {
            Some((k, at)) => legal.entry(k).or_insert_with(|| {
                let f = &map.facts()[k].fact;
                let bits: Vec<Edge> = f.flops.iter().map(|v| own(g, *v)).collect();
                f.legal(g, &bits)
            })[at],
            None => own(g, l.var()),
        };
        e.flip(l.is_negated())
    });
    let roots: Vec<(u32, Edge)> = bits().map(|v| (v, vals[v as usize])).collect();
    drop(vals);
    let live = graph.reached(roots.iter().map(|r| r.1));
    let mut to = vec![0u32; graph.len()];
    let mut out = Choices::default();
    for (v, e) in leaves.iter().filter(|(_, e)| live[e.node()]) {
        out.leaves.push(*v);
        to[e.node()] = number(out.leaves.len());
    }
    let literal = |to: &[u32], e: Edge| to[e.node()] << 1 | u32::from(e.is_negated());
    graph.gates(&live, &mut |n, xor, a, b| {
        out.gates.push((xor, [literal(&to, a), literal(&to, b)]));
        to[n] = number(out.leaves.len() + out.gates.len());
    });
    out.value = roots.iter().map(|(v, e)| (*v, literal(&to, *e))).collect();
    Ok(out)
}

fn number(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The words of 64 patterns that look for an undefined bit that reaches a defined one.
const LEAK_WORDS: u64 = 16;

/// The points of `list` that change with the value of an undefined bit although gold is defined, by
/// position: none in a graph that gates every undefined bit.
///
/// Simulation, no proof: the undefined bits have the chosen values in one run and random ones in the
/// other. The inputs are random, and so is the state: one that the map gives in half of the words, any
/// state of gold in the others, as in the reset phase. Each word is a task; a thread holds two values
/// for each variable.
///
/// # Errors
/// A diagnostic of the parallel map (a cancel).
pub(super) fn leaks(
    step: &Step,
    map: &RegisterMap,
    choices: &Choices,
    list: &[Point],
    seed: u64,
) -> Result<Vec<usize>, Diagnostic> {
    let live = view::reached(step, list.iter().flat_map(|p| [p.gold, p.undefined]));
    let words: Vec<u64> = (0..LEAK_WORDS).collect();
    let wrong = try_map(&words, |_, k| {
        let any = |v: u32| mix(seed ^ mix(u64::from(v) << 8 ^ k));
        let leaf = |v: u32| {
            let to = map.stands_for(v).filter(|_| k % 2 == 0);
            let l = to.unwrap_or(Lit::new(v, false));
            let x = if l.is_const() { 0 } else { any(l.var()) };
            if l.is_negated() { !x } else { x }
        };
        let values = choices.values(&mut Word, &mut |_, v| any(v));
        let a = view::run(step, &live, &mut Word, &mut |g, v| {
            choices.get(g, &values, v).unwrap_or_else(|| leaf(v))
        });
        let b = view::run(step, &live, &mut Word, &mut |_, v| leaf(v));
        let differs = |p: &Point| {
            let [va, vb] = [&a, &b].map(|x| get(&Word, x, p.gold));
            let [ua, ub] = [&a, &b].map(|x| get(&Word, x, p.undefined));
            ((ua ^ ub) | (!ua & (va ^ vb))) != 0
        };
        Ok(list.iter().map(differs).collect::<Vec<bool>>())
    })?;
    Ok((0..list.len())
        .filter(|k| wrong.iter().any(|w| w[*k]))
        .collect())
}
