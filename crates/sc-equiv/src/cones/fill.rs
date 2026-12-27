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
//! An implementation that is a Word IR has a free value of its own where a netlist has a constant or a
//! row. Then gold takes the signal of the implementation that has this value: the one with the name
//! of a gate above the undefined bit (a port of a module), or the one that agrees with such a gate when
//! every undefined bit and every free value is 0, and when all are 1 ([`Nets`],
//! [`Choice::find_nets`]). A claim holds for each of the free values, so the value of gold can read them:
//! they are inputs like those of the design. A place with such a signal has no other form.
//!
//! First one form is tried for every place, so places that are read together are right together.
//! Then the places are judged one by one, in the order of how many places are below them: those
//! of one level against one simulation, in parallel, a few rounds. A round that loses matches is
//! taken back.
//!
//! Cost: up to 7 simulations, 3 more when the implementation has free values, and [`ROUNDS`] for each level of places that read each other, of
//! [`WORDS`] words of the logic that the points read, each word a task,
//! and for each place and form at most [`WINDOW`] gates (for each bit and signal of a place of at most
//! [`EACH_BIT`] bits that takes signals of the netlist). Memory: the words of every variable, and
//! for each thread one window. A design without an open claim pays nothing. The table of the signals of
//! the implementation is made serially, with one lookup for each signal that reads a free value.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_equiv_aig::Lit;
use sc_equiv_aig::aig::Node;
use sc_equiv_cert::cones::file as cert;
use sc_equiv_model::blast::fill::{Kind, Place};
use sc_equiv_model::step::Step;
use sc_kernel::{map_range, try_map};

use super::certify;
use super::graph::{Edge, Graph, Readers, gate_reads, mix};
use super::map::RegisterMap;
use super::points::Point;
use super::view::{self, Logic, Word, get};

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
    /// What the netlist has there: for each bit the signal of [`Nets::of`] that [`Forms::pick`] says.
    Net,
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

/// The signals of the netlist that are tried for one bit, at most.
const NETS: usize = 8;

/// The gates above an undefined bit in which the search for its signal looks, at most.
const CLIMB: usize = 512;

/// The words of 64 patterns of the simulation.
const WORDS: usize = 16;

/// The gates above a place that one form may change before the count stops.
const WINDOW: usize = 2000;

/// The most bits of a place whose signals are chosen one by one.
const EACH_BIT: usize = 256;

/// The rounds in which the places of one level are judged, at most.
const ROUNDS: u32 = 4;

/// No undefined bit.
const NONE: u32 = u32::MAX;

/// The signals of the netlist that a value can name.
///
/// The Word IR keeps a value that has no meaning as a free value of its own, where a netlist has a
/// constant or a row. Then no function of the rows and the index is what the implementation has there.
#[derive(Clone, Default, Debug)]
struct Nets {
    /// The variables that the netlist reads. No value is among what they read, so all of them have
    /// their values before the first undefined bit.
    first: Vec<bool>,
    /// For each undefined bit the signals to try.
    of: Vec<Vec<Lit>>,
    /// For each place whether one of its bits has a signal.
    has: Vec<bool>,
}

impl Nets {
    fn get(&self, bit: u32, n: u8) -> Option<Lit> {
        self.of.get(bit as usize)?.get(usize::from(n)).copied()
    }
}

/// The form of every place, and the undefined bit of each variable.
#[derive(Clone, Debug)]
struct Forms {
    /// By place; `None` reads as "any form" in [`Forms::reads`] and has no value.
    form: Vec<Option<Form>>,
    /// By variable: the position in the bits of the step, or [`NONE`].
    at: Vec<u32>,
    nets: Arc<Nets>,
    /// By undefined bit: the position of its signal, for [`Form::Net`].
    pick: Vec<u8>,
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
            nets: Arc::default(),
            pick: vec![0; step.fills.bits.len()],
        }
    }

    /// Every undefined bit is 0.
    fn zero(step: &Step) -> Forms {
        Forms::all(step, Some(Form::Zero))
    }

    /// The signal of the undefined bit `bit` under [`Form::Net`], 0 without one.
    fn net(&self, bit: u32) -> Lit {
        let n = self.pick[bit as usize];
        self.nets.get(bit, n).unwrap_or(Lit::FALSE)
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
            Some(Form::Net) => f(self.net(self.at[v as usize])),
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
    fn value<L: Logic>(&self, step: &Step, v: u32, logic: &mut L, vals: &[L::V]) -> Option<L::V> {
        let (p, place, bit) = self.place(step, v)?;
        Some(match self.form[p]? {
            Form::Net => get(logic, vals, self.net(self.at[v as usize])),
            form => build(place, bit, form, logic, vals),
        })
    }

    /// The variables marked in `live`, each after those that it reads through a form too.
    fn order<'a>(&'a self, live: &'a [bool]) -> impl Iterator<Item = u32> + 'a {
        let first = |v: usize| self.nets.first.get(v) == Some(&true);
        let of = move |net: bool| (1..live.len()).filter(move |v| live[*v] && first(*v) == net);
        of(true).chain(of(false)).map(number)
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
    let order = forms.order(live);
    view::run_in(step, live.len(), order, g, &mut |g, v, vals| {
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
        Form::Net => false,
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
        Form::Zero | Form::Net => zero,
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

/// Signals of the netlist by the key of [`Seen::with`], each 0 in the first pattern when every free value
/// is 0, with what tells it from the others there: its values for some free values.
type Table = BTreeMap<u64, Vec<(Lit, (u64, bool))>>;

/// The values of a signal in all patterns.
#[derive(Clone, Copy)]
struct Seen {
    /// As [`key`].
    key: u64,
    /// The value in the first pattern.
    phase: bool,
    constant: bool,
}

impl Seen {
    fn of(r: &Row) -> Seen {
        let first = 0u64.wrapping_sub(r[0] & 1);
        Seen {
            key: key(r),
            phase: r[0] & 1 == 1,
            constant: r.iter().all(|x| *x == first),
        }
    }

    /// A key of the values here, with every free value 0, and in `ones`, with every one 1, up to one
    /// complement for both; and whether the signal is 1 in the first pattern here. `None` when a
    /// signal has the same values in both or none that tell anything.
    fn with(self, ones: Seen) -> Option<(u64, bool)> {
        let turns = self.phase != ones.phase;
        let same = self.key == ones.key && !turns;
        let says = !(same || self.constant && ones.constant);
        says.then(|| (mix(self.key ^ mix(ones.key ^ u64::from(turns))), self.phase))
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
    nets: Arc<Nets>,
}

/// The inputs of the step that no value of an undefined bit may read, as the checker demands: the outputs
/// of the cells that are not modelled and the edges of the clocks.
fn not_read(step: &Step) -> impl Iterator<Item = u32> + '_ {
    let outputs = step.boxes.iter().flat_map(|b| &b.outputs);
    let edges = step.ticks.iter().map(|t| &t.input);
    outputs.chain(edges).map(|l| l.var())
}

/// The gates that are counted in one task.
const CHUNK: usize = 1 << 14;

impl Choice<'_> {
    /// The values with the undefined bits by their forms. An input for which `fixed` gives a value has it.
    fn simulate(
        &self,
        forms: &Forms,
        fixed: &(dyn Fn(u32) -> Option<bool> + Sync),
    ) -> Result<Sim, Diagnostic> {
        let words: Vec<u64> = (0..WORDS as u64).collect();
        Ok(Sim(try_map(&words, |_, k| {
            Ok(run(self.step, forms, &self.live, &mut Word, &mut |_, v| {
                let l = (self.entry)(v).unwrap_or(Lit::new(v, false));
                let x = if l.is_const() {
                    0
                } else if let Some(one) = fixed(l.var()) {
                    0u64.wrapping_sub(u64::from(one))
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

    /// The signals of the netlist that can stand for the undefined bits: those that read one of its own
    /// free values.
    ///
    /// The two sides have the same values above the places where undefined bits and free values enter when
    /// all of these are 0, and when all are 1. So a gate above an undefined bit and a signal of the
    /// netlist that agree in both cases, and where the two cases differ, are one signal, and the
    /// bit takes the value for which the two stay equal for other free values. Several signals can agree, for
    /// example two reads of one array: [`Choice::judge`] tries them. `bits` are the undefined bits of
    /// each place, `net` the variables that the netlist reads.
    fn find_nets(&self, bits: &[Vec<u32>], net: Vec<bool>) -> Result<Nets, Diagnostic> {
        let step = self.step;
        let mut own = vec![false; net.len()];
        for l in &step.free {
            own[l.var() as usize] = net[l.var() as usize];
        }
        let mut out = Nets {
            first: net,
            of: vec![Vec::new(); step.fills.bits.len()],
            has: vec![false; bits.len()],
        };
        if !own.contains(&true) {
            return Ok(out);
        }
        // What a value may not read.
        let mut barred = vec![false; own.len()];
        not_read(step).for_each(|v| barred[v as usize] = true);
        let reads =
            |of: &[bool]| view::run(step, &out.first, &mut view::Any, &mut |_, v| of[v as usize]);
        let (barred, free) = (reads(&barred), reads(&own));
        let may = (1..free.len()).filter(|v| free[*v] && !barred[*v]);
        let may: Vec<u32> = may.map(number).collect();
        let all = |one: bool| {
            let form = if one { Form::One } else { Form::Zero };
            let fixed = |v: u32| own[v as usize].then_some(one);
            self.simulate(&Forms::all(step, Some(form)), &fixed)
        };
        let of_var = |sim: &Sim| map_range(own.len(), |v| Seen::of(&sim.row(number(v))));
        let (zeros, ones) = (of_var(&all(false)?), of_var(&all(true)?));
        let both: Vec<Option<(u64, bool)>> = map_range(own.len(), |v| zeros[v].with(ones[v]));
        drop((zeros, ones));
        let any = of_var(&self.simulate(&Forms::zero(step), &|_| None)?);
        let mut table: Table = BTreeMap::new();
        for v in may {
            if let Some((key, p)) = both[v as usize] {
                let of = table.entry(key).or_default();
                // Signals that agree for other free values too are one: the parts of a chain of arms
                // that have nothing to add, for example.
                let any = any[v as usize];
                let any = (any.key, any.phase != p);
                if of.len() <= NETS && of.iter().all(|x| x.1 != any) {
                    of.push((Lit::new(v, p), any));
                }
            }
        }
        drop(any);
        // The signals of the two sides with one name, by the variable of gold: the next values of the
        // registers, the compared bits and the ports of the modules.
        let registers = step.gold.iter().filter_map(|g| {
            let to = (self.entry)(g.latch.var()).filter(|l| !l.is_const())?;
            let imp = step.next_of(to.var())?;
            Some((g.next, if to.is_negated() { !imp } else { imp }))
        });
        let compares = step.compares.iter().map(|c| (c.gold, c.imp));
        let ports = step.nets.iter().copied();
        let mut named: BTreeMap<u32, Lit> = BTreeMap::new();
        for (gold, imp) in registers.chain(compares).chain(ports) {
            let v = imp.var() as usize;
            if !gold.is_const() && (imp.is_const() || out.first[v] && !barred[v]) {
                let same = if gold.is_negated() { !imp } else { imp };
                named.entry(gold.var()).or_insert(same);
            }
        }
        let found = try_map(bits, |_, bits| {
            let var = |b: &u32| step.fills.bits[*b as usize].var.var();
            let of = |b: &u32| self.climb(&both, (&table, &named), var(b));
            Ok(bits.iter().map(of).collect::<Vec<_>>())
        })?;
        for (p, (bits, found)) in bits.iter().zip(found).enumerate() {
            for (b, nets) in bits.iter().zip(found) {
                // The netlist has its own reading of an input that it shares.
                if !out.first[step.fills.bits[*b as usize].var.var() as usize] {
                    out.has[p] |= !nets.is_empty();
                    out.of[*b as usize] = nets;
                }
            }
        }
        Ok(out)
    }

    /// The signals of the netlist that variable `v` can be, each complemented when it has to be: one that
    /// has the name of a gate above `v`, or else those of `table` that agree with one. `both` has the key
    /// of each variable for the table.
    ///
    /// The climb goes from reader to reader while there is one only. Such a gate is `a or (b and v)` or its
    /// complement, and `v` is seen through it alone, so the choice of `v` is right when the gate has the
    /// value of the signal. The highest gate comes first: it has all arms of the choices that `v` goes
    /// through, and near `v` the reads of two tables with one index are alike. The undefined bits of
    /// all these arms take one signal then. A gate with more than [`NETS`] signals says too little.
    fn climb(
        &self,
        both: &[Option<(u64, bool)>],
        (table, named): (&Table, &BTreeMap<u32, Lit>),
        bit: u32,
    ) -> Vec<Lit> {
        let mut found: Vec<Lit> = Vec::new();
        let mut name = None;
        // Whether the gate follows the complement of the bit.
        let mut inverted = false;
        let mut at = bit;
        for _ in 0..CLIMB {
            if let Some(l) = named.get(&at) {
                name = Some(if inverted { !*l } else { *l });
            }
            let is_gold = |u: &&u32| self.live[**u as usize] && **u <= self.step.gold_end;
            let mut readers = self.readers.of(at).iter().filter(is_gold);
            let (Some(up), None) = (readers.next(), readers.next()) else {
                break;
            };
            let Some(Node::And(a, b)) = self.step.aig.node(*up) else {
                break;
            };
            inverted ^= if a.var() == at { a } else { b }.is_negated();
            at = *up;
            if let Some((key, phase)) = both[at as usize]
                && let Some(of) = table.get(&key).filter(|of| of.len() <= NETS)
            {
                let own = |l: Lit| if inverted == phase { l } else { !l };
                // In reverse, as the list is turned at the end.
                found.extend(of.iter().rev().map(|(l, _)| own(*l)));
            }
        }
        if let Some(l) = name {
            return vec![l];
        }
        let mut out: Vec<Lit> = Vec::new();
        for l in found.into_iter().rev() {
            if out.len() < NETS && !out.contains(&l) {
                out.push(l);
            }
        }
        out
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

    /// The best form of the place `p` when it is not the present one.
    fn judge(&self, sim: &Sim, p: &Place, bits: &[u32], now: Form) -> Option<Form> {
        // The forms with different values, by the values of the bits.
        let mut forms: Vec<Form> = Vec::new();
        let (mut rows, mut seen): (Vec<Vec<Row>>, Vec<Vec<Row>>) = (Vec::new(), Vec::new());
        for f in std::iter::once(now).chain(FORMS) {
            if !fits(p, f) {
                continue;
            }
            let (full, read) = self.trial(sim, p, bits, f);
            if !seen.contains(&read) {
                forms.push(f);
                rows.push(full);
                seen.push(read);
            }
        }
        let best = self.best(sim, bits, &rows);
        (best != 0).then(|| forms[best])
    }

    /// The best signals of a place with [`Form::Net`], for each bit in `bits`, when they are not the
    /// present ones: first one position for all bits, because the bits of one word mostly have
    /// their signals in one order, and then bit by bit.
    fn judge_nets(&self, sim: &Sim, bits: &[u32], now: &Forms) -> Option<Vec<u8>> {
        let start: Vec<u8> = bits.iter().map(|b| now.pick[*b as usize]).collect();
        let row = |b: u32, n: u8| sim.get(self.nets.get(b, n).unwrap_or(Lit::FALSE));
        let rows = |picks: &[u8]| -> Vec<Row> {
            let of = bits.iter().zip(picks);
            of.map(|(b, n)| row(*b, *n)).collect()
        };
        let most = |b: &u32| u8::try_from(self.nets.of[*b as usize].len()).unwrap_or(u8::MAX);
        let mut picks = start.clone();
        let words = (0..bits.iter().map(most).max().unwrap_or(0)).map(|n| {
            let last = |b: &u32| most(b).saturating_sub(1);
            bits.iter().map(|b| n.min(last(b))).collect()
        });
        let options: Vec<Vec<u8>> = std::iter::once(picks.clone()).chain(words).collect();
        let values: Vec<Vec<Row>> = options.iter().map(|o| rows(o)).collect();
        picks.clone_from(&options[self.best(sim, bits, &values)]);
        // Each turn has the rows of the whole place, so a wide one keeps the common position.
        let each = if bits.len() > EACH_BIT { &[] } else { bits };
        for (k, b) in each.iter().enumerate().filter(|(_, b)| most(b) > 1) {
            let options = std::iter::once(picks[k]).chain(0..most(b));
            let options: Vec<u8> = options.collect();
            let with = |n: &u8| {
                let mut all = rows(&picks);
                all[k] = row(*b, *n);
                all
            };
            let values: Vec<Vec<Row>> = options.iter().map(with).collect();
            picks[k] = options[self.best(sim, bits, &values)];
        }
        (picks != start).then_some(picks)
    }

    /// The first of `options`, values for the undefined bits `bits`, with the most gates above them that
    /// match a signal of the netlist.
    fn best(&self, sim: &Sim, bits: &[u32], options: &[Vec<Row>]) -> usize {
        if options.len() < 2 {
            return 0;
        }
        // For each option the gates above that change, in order, until the window is full.
        let mut stop = u32::MAX;
        let runs: Vec<Vec<(u32, u64)>> = options
            .iter()
            .map(|rows| self.above(sim, bits, rows, &mut stop))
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
        score.iter().position(|s| *s == best).unwrap_or(0)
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
        .chain(step.imp.iter().filter_map(|l| step.next_of(l.var())));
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
        nets: Arc::default(),
    };
    c.nets = Arc::new(c.find_nets(&of, net)?);
    now.nets = c.nets.clone();
    for (form, has) in now.form.iter_mut().zip(&c.nets.has) {
        if *has {
            *form = Some(Form::Net);
        }
    }
    let sim = c.simulate(&now, &|_| None)?;
    // The netlist reads no signal of gold, so its values do not change with a form.
    for v in step.gold_end + 1..u32::try_from(n).unwrap_or(u32::MAX) {
        if c.nets.first[v as usize] && matches!(step.aig.node(v), Some(Node::And(..))) {
            c.table.push(key(&sim.row(v)));
        }
    }
    c.table.sort_unstable();
    c.table.dedup();
    let best = one_form(&c, now, sim)?;
    one_by_one(&c, &of, &place_level, best)
}

/// The best of the trials so far: the forms, their values and the gates of gold that match.
type Best = (Forms, Sim, usize);

/// Tries one form for every place that it fits, so places that are read together are right together. A
/// place with signals of the netlist keeps the first of them.
fn one_form(c: &Choice<'_>, now: Forms, sim: Sim) -> Result<Best, Diagnostic> {
    let matched = c.matched(&sim)?;
    let mut best = (now, sim, matched);
    for f in FORMS.into_iter().skip(1) {
        let mut trial = best.0.clone();
        for (t, p) in trial.form.iter_mut().zip(&c.step.fills.places) {
            if *t != Some(Form::Net) {
                *t = Some(if fits(p, f) { f } else { Form::Zero });
            }
        }
        let sim = c.simulate(&trial, &|_| None)?;
        let matched = c.matched(&sim)?;
        if matched > best.2 {
            best = (trial, sim, matched);
        }
    }
    Ok(best)
}

/// Judges the places one by one, those with the same number of places below them against one
/// simulation. `of` are the undefined bits of each place that gold reads.
fn one_by_one(
    c: &Choice<'_>,
    of: &[Vec<u32>],
    place_level: &[u32],
    (mut now, mut sim, mut matched): Best,
) -> Result<Forms, Diagnostic> {
    for l in 1..=place_level.iter().copied().max().unwrap_or(0) {
        let here: Vec<usize> = (0..of.len())
            .filter(|p| place_level[*p] == l && !of[*p].is_empty())
            .collect();
        for _ in 0..ROUNDS {
            let picks = try_map(&here, |_, p| {
                Ok(match now.form[*p].unwrap_or(Form::Zero) {
                    Form::Net => (None, c.judge_nets(&sim, &of[*p], &now)),
                    f => (c.judge(&sim, &c.step.fills.places[*p], &of[*p], f), None),
                })
            })?;
            if picks.iter().all(|p| p.0.is_none() && p.1.is_none()) {
                break;
            }
            let mut trial = now.clone();
            for (p, (form, nets)) in here.iter().zip(picks) {
                if form.is_some() {
                    trial.form[*p] = form;
                }
                for (b, n) in of[*p].iter().zip(nets.into_iter().flatten()) {
                    trial.pick[*b as usize] = n;
                }
            }
            // Changes that are right alone can be wrong together: a round has to pay.
            let s = c.simulate(&trial, &|_| None)?;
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
    /// Whether some value is a signal of the netlist.
    signals: bool,
}

impl Choices {
    pub(super) fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    /// Whether some undefined bits have the value of a signal that the netlist has at their place.
    pub(super) fn names_signals(&self) -> bool {
        self.signals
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
            .map(|l| l.var())
            .chain(not_read(step))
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
    not_read(step).for_each(|v| banned[v as usize] = true);
    for g in &step.gold {
        let v = g.latch.var();
        banned[v as usize] = map.stands_for(v).is_none();
    }
    // The netlist has its own reading of an input that it shares.
    let next = step.imp.iter().filter_map(|l| step.next_of(l.var()));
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
    for var in forms.order(&reads) {
        let v = var as usize;
        if let Some(Node::And(a, b)) = step.aig.node(var) {
            taint[v] = taint[a.var() as usize] || taint[b.var() as usize];
        } else if forms.place(step, var).is_some() {
            forms.reads(step, var, &mut |l| zero[v] |= taint[l.var() as usize]);
        }
    }
    let order = forms.order(&reads);
    let vals = view::run_in(step, reads.len(), order, &mut graph, &mut |g, v, vals| {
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
    out.signals = forms.nets.has.contains(&true);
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

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::many_single_char_names,
        reason = "test code"
    )]

    use std::collections::BTreeMap;

    use sc_equiv_model::ir::{
        Bit4, Bits4, Conn, DeclName, Dir, Edge as ClockEdge, Inst, InstTarget, Level, Model,
        Module, ModuleId, Node as Op1, Op, Port, Reg, RegName, SelectForm, Sig, SigId,
        gold_inst_name,
    };
    use sc_equiv_model::miter::MiterSpec;
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::seq::ClockSpec;
    use sc_equiv_model::step::one_step;

    use super::*;
    use crate::cones::points::collect;
    use crate::cones::wrong::Without;

    const COND: Op = Op::Mux {
        form: SelectForm::Cond,
    };

    struct B(Module);

    impl B {
        fn sig(&mut self, width: u32) -> SigId {
            self.0.sigs.push(Sig { width, name: None });
            SigId(number(self.0.sigs.len() - 1))
        }
        fn port(&mut self, name: &str, dir: Dir, sig: SigId) {
            let name = DeclName::parse(name).unwrap();
            self.0.ports.push(Port { name, dir, sig });
        }
        fn node(&mut self, op: Op, args: &[SigId], width: u32) -> SigId {
            let (args, out) = (args.to_vec(), self.sig(width));
            self.0.nodes.push(Op1 { op, args, out });
            out
        }
        fn number(&mut self, width: u32, v: u64) -> SigId {
            self.node(Op::Const(Bits4::from_u64(width, v)), &[], width)
        }
    }

    /// `i` of 3 bits, five words `d0` to `d4` of 4 bits, and the output `y` that `body` makes of them.
    fn design(body: impl FnOnce(&mut B, SigId, &[SigId]) -> SigId) -> Model {
        let mut b = B(Module {
            name: "top".to_owned(),
            ports: vec![],
            sigs: vec![],
            nodes: vec![],
            regs: vec![],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        });
        let mut input = |name: &str, w: u32| {
            let s = b.sig(w);
            b.port(name, Dir::In, s);
            s
        };
        let i = input("i", 3);
        let d: Vec<SigId> = (0..5).map(|k| input(&format!("d{k}"), 4)).collect();
        let y = body(&mut b, i, &d);
        b.port("y", Dir::Out, y);
        Model {
            modules: vec![b.0],
            top: ModuleId(0),
            wires: BTreeMap::new(),
        }
    }

    /// `i == k ? d[k] : ..` for the values `k` of `order`, the first one on top, and `last` below.
    fn read(b: &mut B, i: SigId, d: &[SigId], order: &[usize], last: SigId) -> SigId {
        order.iter().rev().fold(last, |below, k| {
            let key = b.number(3, *k as u64);
            let hit = b.node(Op::Eq, &[i, key], 1);
            b.node(COND, &[hit, d[*k], below], 4)
        })
    }

    /// Gold reads five words with an index of eight values, in three ways, and says x for the others. The
    /// implementation has the arms in another order and a free value of its own for each read. Every bit
    /// of gold takes this value, also where it is undefined: the two sides are equal for every
    /// value of the inputs and of the free values. A constant would not make them equal, and neither would
    /// the free value of another read.
    #[test]
    fn an_undefined_bit_takes_the_free_value_of_the_implementation() {
        let gold = design(|b, i, d| {
            let x = |b: &mut B| b.node(Op::Const(Bits4::repeat(Bit4::X, 4)), &[], 4);
            let (x0, x1) = (x(b), x(b));
            // `{4{1'bx}}`: each bit is undefined on its own.
            let one = b.node(Op::Const(Bits4::repeat(Bit4::X, 1)), &[], 1);
            let x2 = b.node(Op::Repl(4), &[one], 4);
            let p = read(b, i, d, &[0, 1, 2, 3, 4], x0);
            let q = read(b, i, d, &[4, 3, 2, 1, 0], x1);
            let r = read(b, i, d, &[1, 0, 4, 2, 3], x2);
            let m = b.node(Op::Mul, &[p, q], 4);
            b.node(Op::Concat, &[p, m, r], 12)
        });
        let imp = design(|b, i, d| {
            let mut reads = [[0, 2, 1, 4, 3], [3, 4, 0, 1, 2], [2, 3, 0, 1, 4]].map(|order| {
                let free = b.node(Op::Free, &[], 4);
                read(b, i, d, &order, free)
            });
            // The outputs name the reads in another order than the one they are made in.
            reads.reverse();
            let [r, q, p] = reads;
            let m = b.node(Op::Mul, &[p, q], 4);
            b.node(Op::Concat, &[p, m, r], 12)
        });
        let step = step_of(&gold, &imp);
        equal_everywhere(&step, &RegisterMap::empty(&step));
    }

    fn step_of(gold: &Model, imp: &Model) -> Step {
        step_with(gold, imp, ClockSpec::None)
    }

    fn step_with(gold: &Model, imp: &Model, clock: ClockSpec) -> Step {
        let spec = MiterSpec {
            clock,
            resets: vec![],
            reset_steps: 0,
            start_pairs: vec![],
            constants: vec![],
            ignored_outputs: vec![],
        };
        one_step(gold, imp, &spec, &Rules::exact(), &BTreeSet::new()).unwrap()
    }

    /// Every compared bit of gold with the chosen values has the value of the implementation, for random
    /// inputs and free values and also where gold is undefined.
    fn equal_everywhere(step: &Step, map: &RegisterMap) {
        let points = collect(step, map).list;
        let c = choices(step, map, &points, 7).unwrap();
        assert!(!c.is_empty());
        let mut outside = 0;
        for k in 0..64u64 {
            let any = |v: u32| {
                let l = map.stands_for(v).unwrap_or(Lit::new(v, false));
                let x = mix(k ^ u64::from(l.var()) << 32);
                if l.is_negated() { !x } else { x }
            };
            let values = c.values(&mut Word, &mut |_, v| any(v));
            let live = view::reached(step, points.iter().flat_map(Point::lits));
            let vals = view::run(step, &live, &mut Word, &mut |g, v| {
                c.get(g, &values, v).unwrap_or_else(|| any(v))
            });
            for p in &points {
                let [gold, undefined, imp] = p.lits().map(|l| get(&Word, &vals, l));
                assert_eq!(gold, imp, "{:?}", p.what);
                outside += undefined.count_ones();
            }
        }
        assert!(outside > 1000, "{outside}");
    }

    /// A module that is 0 for five of the eight values of `i` and undefined for the others, twice. The
    /// free values of the two are alike in every pattern in which all of them are equal, and only the port
    /// of the module says which is which.
    #[test]
    fn a_port_of_a_module_names_the_signal_of_the_implementation() {
        let side = |gold: bool| {
            let mut m = design(|b, i, _| {
                let zero = b.number(4, 0);
                let last = if gold {
                    b.node(Op::Const(Bits4::repeat(Bit4::X, 4)), &[], 4)
                } else {
                    b.node(Op::Free, &[], 4)
                };
                read(b, i, &[zero; 5], &[0, 1, 2, 3, 4], last)
            });
            let child = m.modules.pop().unwrap();
            let mut top = design(|b, i, d| {
                let mut of = |name: &str| {
                    let y = b.sig(4);
                    let conn = |port: &str, dir, sig| Conn {
                        port: port.to_owned(),
                        dir,
                        sig,
                    };
                    let ins = (0..5).map(|k| conn(&format!("d{k}"), Dir::In, d[k]));
                    let all = [conn("i", Dir::In, i), conn("y", Dir::Out, y)];
                    b.0.insts.push(Inst {
                        name: gold_inst_name(name).unwrap(),
                        target: InstTarget::Module(ModuleId(1)),
                        conns: all.into_iter().chain(ins).collect(),
                    });
                    y
                };
                let both = if gold {
                    [of("u0"), of("u1")]
                } else {
                    let u1 = of("u1");
                    [of("u0"), u1]
                };
                let s = b.node(Op::Add, &[both[0], d[0]], 4);
                b.node(Op::Mul, &[s, both[1]], 4)
            });
            top.modules.push(child);
            top
        };
        let (gold, imp) = (side(true), side(false));
        // The ports `i`, `d0` to `d4` and `y` of both instances; the inputs are the same variables.
        let bits = 3 + 5 * 4 + 2 * 4;
        let step = step_of(&gold, &imp);
        assert_eq!(step.nets.len(), bits);
        equal_everywhere(&step, &RegisterMap::empty(&step));
    }

    /// The same as two registers with an asynchronous reset. Only the name of the register says which free
    /// value belongs to which undefined bit, by its next value in a step with the edge of the clock: the
    /// next value of the latch reads the edge, and no value may.
    #[test]
    fn a_register_with_an_asynchronous_reset_names_the_signal_of_the_implementation() {
        let side = |gold: bool| {
            design(|b, i, d| {
                let [clk, rst] = ["clk", "rst"].map(|n| {
                    let s = b.sig(1);
                    b.port(n, Dir::In, s);
                    s
                });
                let zero = b.number(4, 0);
                let mut last = [0, 1].map(|_| {
                    if gold {
                        b.node(Op::Const(Bits4::repeat(Bit4::X, 4)), &[], 4)
                    } else {
                        b.node(Op::Free, &[], 4)
                    }
                });
                if !gold {
                    last.reverse();
                }
                let q = [0, 1].map(|k: usize| {
                    let next = read(b, i, &[zero; 5], &[0, 1, 2, 3, 4], last[k]);
                    let q = b.sig(4);
                    b.0.regs.push(Reg {
                        name: RegName::parse(&format!("q{k}[3:0]")).unwrap(),
                        clk,
                        edge: ClockEdge::Pos,
                        d: next,
                        en: None,
                        sync_rst: None,
                        async_rst: Some((rst, Level::High, zero)),
                        init: None,
                        q,
                    });
                    q
                });
                let s = b.node(Op::Add, &[q[0], d[0]], 4);
                b.node(Op::Mul, &[s, q[1]], 4)
            })
        };
        let clock = ClockSpec::One {
            port: "clk".to_owned(),
            edge: ClockEdge::Pos,
        };
        let step = step_with(&side(true), &side(false), clock);
        assert_eq!((step.halves.len(), step.ticks.len()), (16, 1));
        let mut map = RegisterMap::empty(&step);
        map.add_named(&step, None, &Without::default());
        assert_eq!(map.without_entry(), 0);
        equal_everywhere(&step, &map);
    }
}
