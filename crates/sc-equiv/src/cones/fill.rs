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
//! they are inputs like those of the design. A place with such a signal has no other form. The bits of a
//! place are a word, and so are the free values of an array read, so of several signals that agree the
//! one of the word that fits the other bits comes first ([`Choice::in_words`]). A signal can read what no
//! value may, such as the output of a memory. The value then has 0 in place of that ([`Nets::cut`]).
//!
//! The patterns are random, and in three of four words some variables have values that gold compares with
//! ([`Asked`]): without them all outputs of a wide decoder are alike.
//!
//! The result of an arithmetic op with an undefined operand ([`Kind::Arith`]) has an input that flips the
//! bit. It keeps what the circuit gives (the input is 0) as long as no signal of the implementation makes
//! more signals match. To find these signals the bits are set to 0 and to 1 as a whole, in a second pair of
//! simulations.
//!
//! First one form is tried for every place, so places that are read together are right together.
//! Then the places are judged one by one, in the order of how many places are below them: those
//! of one level against one simulation, in parallel, in rounds ([`Layer::settle`]). A place is judged for the
//! present values of the others. Two places whose bits meet in a gate can each be right to change and
//! wrong to change together, for ever: with `p ^ q` in gold and a 1 in the netlist both bits leave 0
//! together and then leave 1 together. So a round changes only places that do not meet, and it counts
//! only when more signals match than before. A round that does not pay is undone and its changes are tried
//! alone. The matches grow with every step that counts, so a level ends by itself, and at its end each
//! place has the value that is best for it or one whose change was tried and does not pay.
//!
//! Cost: up to 7 simulations, 3 more when the implementation has free values and 2 more for arithmetic on
//! undefined words then, one more of the logic below the signals that are cut, the values that the conditions of
//! gold ask for ([`values::of_gold`], a bounded number of them), and for each level of places that read each other one for each round or change that is tried ([`TRIALS`] at most), of
//! [`WORDS`] words of the logic that the points read, each word a task. For each round each place and form
//! has at most [`WINDOW`] gates (each bit and signal of a place of at most [`EACH_BIT`] bits that takes
//! signals of the netlist). Rounds grow with the places that meet, not with the design. Memory: the words of
//! every variable, twice while a change is tried; for each thread one window; and the windows of
//! [`PART`] places that change. A design without an open claim pays nothing. Two parts are serial: the
//! table of the signals of the implementation, with one pass over its gates and one lookup for each signal that
//! reads a free value, and the choice of the places that do not meet, with one lookup for each gate in the windows of the places
//! that change. The judgement that finds these places visits the same gates for each form of every
//! place, in parallel.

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
use super::values::{self, Way};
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
    /// The input for which the bit of an arithmetic result is 0, for [`Choice::find_nets`].
    Off,
    /// The input for which it is 1.
    On,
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

/// The signals that may agree with one gate and are looked at for one bit ([`Choice::in_words`]), at most.
const FOUND: usize = 32;

/// The position of no signal: a bit of an arithmetic result keeps what the circuit gives.
const KEEP: u8 = u8::MAX;

/// The gates above an undefined bit in which the search for its signal looks, at most.
const CLIMB: usize = 512;

/// The gates above an undefined bit that the patterns open for it ([`Choice::gates`]), at most.
const GATES: usize = 64;

/// The words of 64 patterns of the simulation.
const WORDS: usize = 16;

/// The gates above a place that one form may change before the count stops.
const WINDOW: usize = 2000;

/// The most bits of a place whose signals are chosen one by one.
const EACH_BIT: usize = 256;

/// The simulations of rounds and changes that are tried for one level, at most. A bound of the cost only:
/// the rounds end by themselves, and what is not settled then is counted ([`Search::unsettled`]).
const TRIALS: u32 = 256;

/// The places whose windows are held at once.
const PART: usize = 4096;

/// No undefined bit.
const NONE: u32 = u32::MAX;

/// More than one free value.
const SEVERAL: u32 = u32::MAX - 1;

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
    /// The signals in `of` that read what a value may not read ([`not_read`]), by variable, with their
    /// values in the patterns when all of that is 0. This function is the value then. What it has to be right
    /// for is the undefined bit alone, and there an implementation mostly has a free value and no output of a
    /// memory.
    cut: BTreeMap<u32, Row>,
}

impl Nets {
    fn get(&self, bit: u32, n: u8) -> Option<Lit> {
        self.of.get(bit as usize)?.get(usize::from(n)).copied()
    }
}

/// The value of a signal of [`Nets::cut`], by variable; `None` for any other one.
type CutValue<'a, V> = &'a dyn Fn(u32) -> Option<V>;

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

    /// Every undefined bit is `one`; the bits of the arithmetic results too with `arith`, else they are what
    /// the circuit gives.
    fn ends(step: &Step, one: bool, arith: bool) -> Forms {
        let mut out = Forms::all(step, Some(if one { Form::One } else { Form::Zero }));
        for (f, p) in out.form.iter_mut().zip(&step.fills.places) {
            if p.kind == Kind::Arith {
                *f = Some(match (arith, one) {
                    (false, _) => Form::Zero,
                    (true, false) => Form::Off,
                    (true, true) => Form::On,
                });
            }
        }
        out
    }

    /// The signal of the undefined bit `bit` under [`Form::Net`], 0 without one.
    fn net(&self, bit: u32) -> Lit {
        let n = self.pick[bit as usize];
        self.nets.get(bit, n).unwrap_or(Lit::FALSE)
    }

    /// The signal of [`Nets::cut`] that stands for variable `v`, an undefined bit.
    fn cut(&self, step: &Step, v: u32) -> Option<u32> {
        let (p, ..) = self.place(step, v)?;
        let net = self.net(self.at[v as usize]).var();
        (self.form[p] == Some(Form::Net) && self.nets.cut.contains_key(&net)).then_some(net)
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

    /// The literals that variable `v` reads when it is an undefined bit, but for a signal of [`Nets::cut`].
    fn reads(&self, step: &Step, v: u32, f: &mut dyn FnMut(Lit)) {
        let Some((p, place, bit)) = self.place(step, v) else {
            return;
        };
        let rows = |f: &mut dyn FnMut(Lit)| rows_of(place, bit).0.into_iter().for_each(f);
        match self.form[p] {
            Some(Form::Zero | Form::One) => {}
            Some(Form::Net) => {
                let k = self.at[v as usize];
                let has = self.nets.get(k, self.pick[k as usize]).is_some();
                let net = self.net(k);
                if !self.nets.cut.contains_key(&net.var()) {
                    f(net);
                }
                if place.kind == Kind::Arith && has {
                    rows(f);
                }
            }
            Some(Form::Off | Form::On) => rows(f),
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

    /// The value of variable `v` when it is an undefined bit. `cut` has those of [`Nets::cut`].
    fn value<L: Logic>(
        &self,
        step: &Step,
        v: u32,
        logic: &mut L,
        (vals, cut): (&[L::V], CutValue<'_, L::V>),
    ) -> Option<L::V> {
        let (p, place, bit) = self.place(step, v)?;
        Some(match self.form[p]? {
            Form::Net => {
                let k = self.at[v as usize];
                let net = self.net(k);
                let net = match cut(net.var()) {
                    Some(x) if net.is_negated() => logic.not(&x),
                    Some(x) => x,
                    None => get(logic, vals, net),
                };
                let has = self.nets.get(k, self.pick[k as usize]).is_some();
                if place.kind != Kind::Arith || !has {
                    return Some(net);
                }
                let own = get(logic, vals, place.rows[0].1[bit as usize]);
                let not = logic.not(&own);
                logic.mux(&net, &not, &own)
            }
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

/// The values of the variables marked in `live` in word `k` of the patterns; an undefined bit has the one of
/// its form.
fn run(
    step: &Step,
    forms: &Forms,
    live: &[bool],
    k: usize,
    leaf: &mut dyn FnMut(u32) -> u64,
) -> Vec<u64> {
    let order = forms.order(live);
    let cut = |v: u32| forms.nets.cut.get(&v).map(|r| r[k]);
    view::run_in(step, live.len(), order, &mut Word, &mut |g, v, vals| {
        let value = forms.value(step, v, g, (vals, &cut));
        value.unwrap_or_else(|| leaf(v))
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
        Kind::Read | Kind::Arm | Kind::Const | Kind::Arith => p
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
    if p.kind == Kind::Arith {
        return matches!(f, Form::Zero | Form::Off | Form::On);
    }
    match f {
        Form::Zero | Form::One => true,
        Form::First | Form::Last => !p.rows.is_empty() && p.kind != Kind::Slice,
        Form::Tree | Form::LowElse0 | Form::LowElse1 => {
            matches!(p.kind, Kind::Read | Kind::Slice) && !p.rows.is_empty() && rows_of(p, 0).1
        }
        Form::Net | Form::Off | Form::On => false,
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
        Form::On => one_of(g, rows.first()).map_or(zero, |x| g.not(&x)),
        Form::First | Form::Off => one_of(g, rows.first()).unwrap_or(zero),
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

/// The patterns in which some variables have values that gold compares with, and the values there. A part of them
/// is for the undefined bits: in random patterns some are hidden, such as one for a word that two labels
/// match.
///
/// Random values seldom match the label of a `case` over a word of 32 bits. Then the outputs of a decoder are
/// what its default gives in nearly every pattern, all signals above it look alike, and a bit that is
/// undefined where two labels match has no signal of its own to take.
#[derive(Default)]
struct Asked {
    /// By variable the position in `rows` plus one, 0 for none.
    at: Vec<u32>,
    /// The patterns, and the values.
    rows: Vec<[Row; 2]>,
}

impl Asked {
    /// Word `k` of the values `x` of variable `v`, with the ones that gold compares with in their patterns.
    fn put(&self, v: u32, k: usize, x: u64) -> u64 {
        let at = self.at.get(v as usize).copied().unwrap_or(0);
        let at = (at as usize).checked_sub(1);
        at.map_or(x, |at| {
            let [of, values] = &self.rows[at];
            x & !of[k] | values[k] & of[k]
        })
    }
}

/// The words of four that have such values, and the patterns that each set is put in, at most: in some
/// of them the rest of the design hides what it does.
const ASKED: usize = 3;
const COPIES: usize = 4;

/// The values that `ways`, lists of literals that have to be 1 together, ask for, and then those of the conditions of
/// gold ([`values::of_gold`]), with every register bit as an input. Each set of values is in the first patterns that
/// have no other value for one of its variables, and what does not fit is left out. Serial, because each set
/// depends on the patterns that are taken: a few steps for each word of a variable of a set.
fn asked(
    step: &Step,
    entry: &dyn Fn(u32) -> Option<Lit>,
    ways: &[Vec<Lit>],
) -> Result<Asked, Diagnostic> {
    // The variables that a set can name, and the place of each plus one.
    let mut names: Vec<u32> = Vec::new();
    let mut place = vec![0u32; step.aig.num_vars() as usize + 1];
    let hidden: BTreeSet<u32> = { step.undefined.iter().map(|l| l.var()) }
        .chain(not_read(step))
        .collect();
    let inputs = { step.aig.inputs().map(|i| i.1) }.filter(|v| !hidden.contains(v));
    for v in inputs.chain(step.gold.iter().map(|g| g.latch.var())) {
        names.push(v);
        place[v as usize] = number(names.len());
    }
    let mut out = Asked {
        at: vec![0; place.len()],
        rows: Vec::new(),
    };
    // What stands for a register bit has the value, and a constant has its own.
    let mut of = |(k, one): (usize, bool)| {
        let l = entry(names[k]).unwrap_or(Lit::new(names[k], false));
        let at = &mut out.at[l.var() as usize];
        if *at == 0 && !l.is_const() {
            out.rows.push([[0; WORDS]; 2]);
            *at = number(out.rows.len());
        }
        Some(((*at as usize).checked_sub(1)?, one != l.is_negated()))
    };
    let first = values::of_conditions(step, ways, &place)?;
    let sets = first
        .into_iter()
        .chain(values::of_gold(step, &place, Way::Exact)?);
    let sets = sets.map(|s| s.into_iter().filter_map(&mut of).collect());
    let sets: Vec<Vec<(usize, bool)>> = sets.collect();
    for set in (0..COPIES).flat_map(|_| &sets) {
        // The patterns with another value for one of the variables, and those that have the set already.
        let mut taken = [[0; WORDS], [u64::MAX; WORDS]];
        for (at, one) in set {
            let [of, values] = &out.rows[*at];
            let [other, has] = &mut taken;
            let not = 0u64.wrapping_sub(u64::from(!*one));
            for k in 0..WORDS {
                other[k] |= of[k] & (values[k] ^ !not);
                has[k] &= of[k] & (values[k] ^ not);
            }
        }
        let [other, has] = taken;
        let free = |k: &usize| k % 4 < ASKED && other[*k] | has[*k] != u64::MAX;
        if let Some(k) = (0..WORDS).find(free) {
            let bit = 1u64 << (other[k] | has[k]).trailing_ones();
            for (at, one) in set {
                let [of, values] = &mut out.rows[*at];
                of[k] |= bit;
                values[k] |= if *one { bit } else { 0 };
            }
        }
    }
    Ok(out)
}

/// What the choice works on.
struct Choice<'a> {
    step: &'a Step,
    /// See [`Asked`].
    asked: Asked,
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
    /// The gates of gold that count, by variable: those of `gold`.
    counts: Vec<bool>,
    /// [`WINDOW`], and less in a test.
    window: usize,
}

/// What a change gives a place.
#[derive(Clone, PartialEq, Eq, Debug)]
enum To {
    Form(Form),
    /// For each undefined bit of the place that gold reads the position of its signal.
    Nets(Vec<u8>),
}

/// Another value that is better for a place while the others stay.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Change {
    place: usize,
    to: To,
    /// The gates in the window that match more than now.
    gain: usize,
    /// [`Weighed::seen`].
    seen: u64,
}

/// Which of some values for a place is best.
#[derive(Default)]
struct Weighed {
    best: usize,
    /// The matches that it has more than the first.
    gain: usize,
    /// A hash of all that was looked at: the gates that one of the values changes, with what they are now
    /// and what they would be. When it is the same again, nothing in the window changed.
    seen: u64,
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
    /// Word `word` of the patterns of variable `v`, which is no gate. An input for which `fixed` gives a value
    /// has it.
    fn pattern(&self, v: u32, word: usize, fixed: &dyn Fn(u32) -> Option<bool>) -> u64 {
        let to = (self.entry)(v).unwrap_or(Lit::new(v, false));
        let x = if to.is_const() {
            0
        } else if let Some(one) = fixed(to.var()) {
            0u64.wrapping_sub(u64::from(one))
        } else {
            let any = |j: u64| {
                let key = u64::from(to.var()) << 8 ^ (word as u64 + j);
                mix(self.seed ^ mix(key))
            };
            // One word of eight has few ones and one few zeros.
            let x = match word % 8 {
                6 => any(0) & any(64) & any(128),
                7 => any(0) | any(64) | any(128),
                _ => any(0),
            };
            self.asked.put(to.var(), word, x)
        };
        if to.is_negated() { !x } else { x }
    }

    /// The values with the undefined bits by their forms. An input for which `fixed` gives a value has it.
    fn simulate(
        &self,
        forms: &Forms,
        fixed: &(dyn Fn(u32) -> Option<bool> + Sync),
    ) -> Result<Sim, Diagnostic> {
        let words: Vec<usize> = (0..WORDS).collect();
        Ok(Sim(try_map(&words, |_, k| {
            let mut leaf = |v| self.pattern(v, *k, fixed);
            Ok(run(self.step, forms, &self.live, *k, &mut leaf))
        })?))
    }

    /// [`Nets::cut`] for the signals `list`: `barred` says what a value may not read.
    fn cut(&self, list: &[u32], barred: &[bool]) -> Result<BTreeMap<u32, Row>, Diagnostic> {
        if list.is_empty() {
            return Ok(BTreeMap::new());
        }
        let live = view::reached(self.step, list.iter().map(|v| Lit::new(*v, false)));
        let words: Vec<usize> = (0..WORDS).collect();
        let words = try_map(&words, |_, k| {
            let fixed = |v: u32| barred[v as usize].then_some(false);
            let mut leaf = |_: &mut Word, v| self.pattern(v, *k, &fixed);
            let vals = view::run(self.step, &live, &mut Word, &mut leaf);
            Ok(list.iter().map(|v| vals[*v as usize]).collect::<Vec<u64>>())
        })?;
        let row = |i: usize| std::array::from_fn(|w| words[w][i]);
        Ok(list.iter().zip(0..).map(|(v, i)| (*v, row(i))).collect())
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
            cut: BTreeMap::new(),
        };
        if !own.contains(&true) {
            return Ok(out);
        }
        // What a value may not read, and the signals that read some of it.
        let mut banned = vec![false; own.len()];
        not_read(step).for_each(|v| banned[v as usize] = true);
        let reads =
            |of: &[bool]| view::run(step, &out.first, &mut view::Any, &mut |_, v| of[v as usize]);
        let (barred, free) = (reads(&banned), reads(&own));
        let may = (1..free.len()).filter(|v| free[*v]);
        let may: Vec<u32> = may.map(number).collect();
        let all = |one: bool, arith: bool| {
            let fixed = |v: u32| own[v as usize].then_some(one);
            self.simulate(&Forms::ends(step, one, arith), &fixed)
        };
        let of_var = |sim: &Sim| map_range(own.len(), |v| Seen::of(&sim.row(number(v))));
        let both = |arith: bool| -> Result<Vec<Option<(u64, bool)>>, Diagnostic> {
            let (zeros, ones) = (of_var(&all(false, arith)?), of_var(&all(true, arith)?));
            Ok(map_range(own.len(), |v| zeros[v].with(ones[v])))
        };
        let is_arith = |k: u32| {
            let b = &step.fills.bits[k as usize];
            step.fills.places[b.place as usize].kind == Kind::Arith
        };
        let set = if bits.iter().flatten().any(|k| is_arith(*k)) {
            both(true)?
        } else {
            Vec::new()
        };
        let both = both(false)?;
        let any = of_var(&self.simulate(&Forms::zero(step), &|_| None)?);
        let mut table: Table = BTreeMap::new();
        for v in may {
            if let Some((key, p)) = both[v as usize] {
                let of = table.entry(key).or_default();
                // Signals that agree for other free values too are one: the parts of a chain of arms
                // that have nothing to add, for example.
                let any = any[v as usize];
                let any = (any.key, any.phase != p);
                if of.len() <= FOUND && of.iter().all(|x| x.1 != any) {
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
            if !gold.is_const() && (imp.is_const() || out.first[v]) {
                let same = if gold.is_negated() { !imp } else { imp };
                named.entry(gold.var()).or_insert(same);
            }
        }
        let words = self.single_free(&out.first);
        let found = try_map(bits, |_, bits| {
            let of = |b: &u32| {
                let out = step.fills.bits[*b as usize].out;
                let both = if is_arith(*b) { &set } else { &both };
                self.climb(both, (&table, &named), out)
            };
            let mut found: Vec<Vec<Lit>> = bits.iter().map(of).collect();
            // The value of such a bit reads what the circuit gives too, so to cut the signal alone is no help.
            for (_, nets) in { bits.iter().zip(&mut found) }.filter(|(b, _)| is_arith(**b)) {
                nets.retain(|l| !barred[l.var() as usize]);
            }
            self.in_words(bits, &words, &mut found);
            Ok(found)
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
        let cut = out.of.iter().flatten().map(|l| l.var());
        let cut: BTreeSet<u32> = cut.filter(|v| barred[*v as usize]).collect();
        let cut: Vec<u32> = cut.into_iter().collect();
        out.cut = self.cut(&cut, &banned)?;
        Ok(out)
    }

    /// For each variable that the netlist reads the position of the one free value that it reads.
    /// [`NONE`] without one, [`SEVERAL`] with more.
    fn single_free(&self, net: &[bool]) -> Vec<u32> {
        let step = self.step;
        let mut of = vec![NONE; net.len()];
        for l in &step.free {
            if let Some(Node::Input(k)) = step.aig.node(l.var()) {
                of[l.var() as usize] = number(k);
            }
        }
        for v in (1..net.len()).filter(|v| net[*v]) {
            if let Some(Node::And(a, b)) = step.aig.node(number(v)) {
                of[v] = match [a, b].map(|l| of[l.var() as usize]) {
                    [NONE, x] | [x, NONE] => x,
                    [x, y] if x == y => x,
                    _ => SEVERAL,
                };
            }
        }
        of
    }

    /// Puts the signals `found` for the bits of one place in the order they are tried, and keeps [`NETS`] of each.
    ///
    /// The patterns do not tell apart signals that are 0 but for their free value in nearly all states, like
    /// the "is a zero" of two operands. The place is a word, and the implementation has a word of free
    /// values there: their inputs were made one after the other. So of the words that the signals of all
    /// bits name, the one that the most bits have comes first, and among these the one with the most signals.
    fn in_words(&self, bits: &[u32], free: &[u32], found: &mut [Vec<Lit>]) {
        // The input of bit 0 of the word that a signal is a bit of.
        let word = |b: u32, l: Lit| match free[l.var() as usize] {
            NONE | SEVERAL => None,
            k => k.checked_sub(self.step.fills.bits[b as usize].bit),
        };
        // For each word its bits and its signals.
        let mut votes: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
        for (b, nets) in bits.iter().zip(&*found) {
            let mut words: Vec<u32> = nets.iter().filter_map(|l| word(*b, *l)).collect();
            words.sort_unstable();
            for same in words.chunk_by(|a, b| a == b) {
                let v = votes.entry(same[0]).or_default();
                *v = (v.0 + 1, v.1 + same.len());
            }
        }
        let best = votes.into_iter().max_by_key(|(w, n)| (*n, Reverse(*w)));
        let best = best.filter(|(_, n)| n.0 > 1).map(|(w, _)| w);
        for (b, nets) in bits.iter().zip(found) {
            // The nearest gate to the bit is the last one.
            let at = nets
                .iter()
                .rposition(|l| best.is_some() && word(*b, *l) == best);
            if let Some(at) = at {
                nets[..=at].rotate_right(1);
            }
            nets.truncate(NETS);
        }
    }

    /// The signals of the netlist that variable `v` can be, each complemented when it has to be: one that
    /// has the name of a gate above `v`, or else those of `table` that agree with one. `both` has the key
    /// of each variable for the table.
    ///
    /// The climb goes from reader to reader while there is one only. Such a gate is `a or (b and v)` or its
    /// complement, and `v` is seen through it alone, so the choice of `v` is right when the gate has the
    /// value of the signal. The highest gate comes first: it has all arms of the choices that `v` goes
    /// through, and near `v` the reads of two tables with one index are alike. The undefined bits of
    /// all these arms take one signal then. A gate with more than [`FOUND`] signals says too little.
    fn climb(
        &self,
        both: &[Option<(u64, bool)>],
        (table, named): (&Table, &BTreeMap<u32, Lit>),
        bit: Lit,
    ) -> Vec<Lit> {
        let mut found: Vec<Lit> = Vec::new();
        let mut name = None;
        // Whether the gate follows the complement of the bit.
        let mut inverted = bit.is_negated();
        let mut at = bit.var();
        for _ in 0..CLIMB {
            if let Some(l) = named.get(&at) {
                name = Some(if inverted { !*l } else { *l });
            }
            let Some(up) = self.reader(at) else {
                break;
            };
            let Some(Node::And(a, b)) = self.step.aig.node(up) else {
                break;
            };
            inverted ^= if a.var() == at { a } else { b }.is_negated();
            at = up;
            if let Some((key, phase)) = both[at as usize]
                && let Some(of) = table.get(&key).filter(|of| of.len() <= FOUND)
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
            if out.len() < FOUND && !out.contains(&l) {
                out.push(l);
            }
        }
        out
    }

    /// What has to be 1 for the undefined bit of variable `v` to be seen: the other operand of each gate on the
    /// way of [`Choice::climb`], the nearest [`GATES`], in order. A label of a `case` that two items share is
    /// one of them.
    fn gates(&self, v: u32) -> Vec<(u32, bool)> {
        let mut out = Vec::new();
        let mut at = v;
        while out.len() < GATES
            && let Some(up) = self.reader(at)
            && let Some(Node::And(a, b)) = self.step.aig.node(up)
        {
            let other = if a.var() == at { b } else { a };
            out.push((other.var(), other.is_negated()));
            at = up;
        }
        out.sort_unstable();
        out
    }

    /// [`Choice::gates`] for the first bit of each place that gold reads, each once. `bits` are the undefined bits
    /// of each place.
    fn ways(&self, bits: &[Vec<u32>]) -> Vec<Vec<Lit>> {
        let first = bits.iter().filter_map(|b| b.first());
        let gates = |b: &u32| self.gates(self.step.fills.bits[*b as usize].var.var());
        let all: BTreeSet<Vec<(u32, bool)>> = first.map(gates).collect();
        let lits = |g: Vec<(u32, bool)>| g.into_iter().map(|(v, not)| Lit::new(v, not)).collect();
        all.into_iter().map(lits).collect()
    }

    /// The gate of gold that reads variable `v` when there is one only.
    fn reader(&self, v: u32) -> Option<u32> {
        let is_gold = |u: &&u32| self.live[**u as usize] && **u <= self.step.gold_end;
        let mut readers = self.readers.of(v).iter().filter(is_gold);
        let up = readers.next()?;
        readers.next().is_none().then_some(*up)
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

    /// The best value of the place `p`, with the undefined bits `bits`, when it is not the present one.
    fn judge(&self, sim: &Sim, p: usize, bits: &[u32], now: &Forms) -> Option<Change> {
        let place = &self.step.fills.places[p];
        let (to, gain, seen) = match now.form[p].unwrap_or(Form::Zero) {
            Form::Net => {
                let (picks, w) = self.judge_nets(sim, bits, now)?;
                (To::Nets(picks), w.gain, w.seen)
            }
            form => {
                let (form, w) = self.judge_form(sim, place, bits, form)?;
                (To::Form(form), w.gain, w.seen)
            }
        };
        Some(Change {
            place: p,
            to,
            gain,
            seen,
        })
    }

    /// The best form of the place `p` when it is not the present one.
    fn judge_form(&self, sim: &Sim, p: &Place, bits: &[u32], now: Form) -> Option<(Form, Weighed)> {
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
        let w = self.weigh(sim, bits, &rows);
        (w.best != 0).then(|| (forms[w.best], w))
    }

    /// The best signals of a place with [`Form::Net`], for each bit in `bits`, when they are not the
    /// present ones: first one position for all bits, because the bits of one word mostly have
    /// their signals in one order, and then bit by bit.
    fn judge_nets(&self, sim: &Sim, bits: &[u32], now: &Forms) -> Option<(Vec<u8>, Weighed)> {
        let start: Vec<u8> = bits.iter().map(|b| now.pick[*b as usize]).collect();
        let row = |b: u32, n: u8| self.net_row(sim, b, n);
        let keeps = bits.iter().any(|b| self.arith(*b).is_some());
        let keep = || keeps.then_some(KEEP);
        let rows = |picks: &[u8]| self.net_rows(sim, bits, picks);
        let most = |b: &u32| u8::try_from(self.nets.of[*b as usize].len()).unwrap_or(u8::MAX);
        let mut picks = start.clone();
        let words = (0..bits.iter().map(most).max().unwrap_or(0)).map(|n| {
            let last = |b: &u32| most(b).saturating_sub(1);
            bits.iter().map(|b| n.min(last(b))).collect()
        });
        let options: Vec<Vec<u8>> = std::iter::once(picks.clone())
            .chain(words)
            .chain(keep().map(|k| vec![k; bits.len()]))
            .collect();
        let values: Vec<Vec<Row>> = options.iter().map(|o| rows(o)).collect();
        picks.clone_from(&options[self.weigh(sim, bits, &values).best]);
        // Each turn has the rows of the whole place, so a wide one keeps the common position.
        let each = if bits.len() > EACH_BIT { &[] } else { bits };
        for (k, b) in each
            .iter()
            .enumerate()
            .filter(|(_, b)| most(b) > u8::from(!keeps))
        {
            let options = std::iter::once(picks[k]).chain(0..most(b)).chain(keep());
            let options: Vec<u8> = options.collect();
            let with = |n: &u8| {
                let mut all = rows(&picks);
                all[k] = row(*b, *n);
                all
            };
            let values: Vec<Vec<Row>> = options.iter().map(with).collect();
            picks[k] = options[self.weigh(sim, bits, &values).best];
        }
        // Each turn was for one bit. What the whole change is worth is seen against the present picks.
        let w = self.weigh(sim, bits, &[rows(&start), rows(&picks)]);
        (w.best != 0).then_some((picks, w))
    }

    /// The values of signal `n` of the undefined bit `bit`, 0 without one.
    fn net_row(&self, sim: &Sim, bit: u32, n: u8) -> Row {
        let Some(net) = self.nets.get(bit, n) else {
            return [0; WORDS];
        };
        let net = match self.nets.cut.get(&net.var()) {
            Some(r) if net.is_negated() => r.map(|x| !x),
            Some(r) => *r,
            None => sim.get(net),
        };
        let own = self.arith(bit).map_or([0; WORDS], |l| sim.get(l));
        std::array::from_fn(|w| net[w] ^ own[w])
    }

    /// What the circuit gives for the undefined bit `bit` when it is one of an arithmetic result.
    fn arith(&self, bit: u32) -> Option<Lit> {
        let b = &self.step.fills.bits[bit as usize];
        let p = &self.step.fills.places[b.place as usize];
        (p.kind == Kind::Arith).then(|| p.rows[0].1[b.bit as usize])
    }

    /// The values of the undefined bits `bits` with the signals at `picks`.
    fn net_rows(&self, sim: &Sim, bits: &[u32], picks: &[u8]) -> Vec<Row> {
        let of = bits.iter().zip(picks);
        of.map(|(b, n)| self.net_row(sim, *b, *n)).collect()
    }

    /// The gates that the change `c` of a place with the undefined bits `bits` is about: those with an
    /// operand that changes, up to the end of its window.
    ///
    /// Two changes without a gate in common are worth together what they are worth alone, but for what the
    /// places above read of them: no gate has an operand of each. Behind a window that is full they can
    /// meet unseen. They count as apart then. To keep all changes with a full window apart would make one
    /// round for each of them, and most never meet. What is wrong about it shows in the matches of the whole
    /// design: either the round does not pay and is undone, or it pays all the same, the next one sees what is
    /// wrong now, and the matches cannot grow for ever.
    fn window(&self, sim: &Sim, c: &Change, bits: &[u32]) -> Vec<u32> {
        let rows = match &c.to {
            To::Form(f) => {
                self.trial(sim, &self.step.fills.places[c.place], bits, *f)
                    .0
            }
            To::Nets(picks) => self.net_rows(sim, bits, picks),
        };
        let mut reads = Vec::new();
        self.above(sim, bits, &rows, &mut { u32::MAX }, &mut |v| reads.push(v));
        reads
    }

    /// The first of `options`, values for the undefined bits `bits`, with the most gates above them that
    /// match a signal of the netlist.
    fn weigh(&self, sim: &Sim, bits: &[u32], options: &[Vec<Row>]) -> Weighed {
        if options.len() < 2 {
            return Weighed::default();
        }
        // For each option the gates above that change, in order, until the window is full.
        let mut stop = u32::MAX;
        let runs: Vec<Vec<(u32, u64)>> = options
            .iter()
            .map(|rows| self.above(sim, bits, rows, &mut stop, &mut |_| ()))
            .collect();
        let mut all: Vec<u32> = runs
            .iter()
            .flatten()
            .map(|x| x.0)
            .filter(|v| *v < stop && self.counts[*v as usize])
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
        let most = score.iter().copied().max().unwrap_or(0);
        let present = all.iter().map(|v| (*v, key(&sim.row(*v))));
        let of_options = runs.iter().flatten().copied();
        Weighed {
            best: score.iter().position(|s| *s == most).unwrap_or(0),
            gain: most - score[0],
            seen: present
                .chain(of_options)
                .fold(0, |h, (v, k)| mix(h ^ mix(u64::from(v) ^ k))),
        }
    }

    /// The gates above the bits that change when the bits have the values `rows`, with the keys
    /// of their new values. `stop` drops to the first gate that the window leaves out. `reads` gets each
    /// gate before it with an operand that changes.
    fn above(
        &self,
        sim: &Sim,
        bits: &[u32],
        rows: &[Row],
        stop: &mut u32,
        reads: &mut dyn FnMut(u32),
    ) -> Vec<(u32, u64)> {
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
            if changed.len() >= self.window {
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
            reads(v);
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
/// bit, `window` is [`WINDOW`]. The answer depends on the step, the entries and the seed only.
///
/// # Errors
/// A diagnostic of the parallel map (a cancel).
fn choose(
    step: &Step,
    entry: &(dyn Fn(u32) -> Option<Lit> + Sync),
    seed: u64,
    window: usize,
) -> Result<(Forms, Search), Diagnostic> {
    if step.fills.bits.is_empty() {
        return Ok((Forms::zero(step), Search::default()));
    }
    let (c, places, now, sim) = prepare(step, entry, seed, window)?;
    let best = one_form(&c, now, sim)?;
    one_by_one(&c, &places, best)
}

/// The places that gold reads.
struct Places {
    /// The undefined bits of each place that gold reads.
    bits: Vec<Vec<u32>>,
    /// The number of places below each place, and itself; 0 for a place that gold does not read.
    level: Vec<u32>,
}

/// What [`choose`] works on, and the first values with their simulation.
fn prepare<'a>(
    step: &'a Step,
    entry: &'a (dyn Fn(u32) -> Option<Lit> + Sync),
    seed: u64,
    window: usize,
) -> Result<(Choice<'a>, Places, Forms, Sim), Diagnostic> {
    let mut now = Forms::zero(step);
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
        asked: Asked::default(),
        entry,
        seed,
        live: gold.iter().zip(&net).map(|(a, b)| *a || *b).collect(),
        gold: gates,
        readers: Readers::new(n, |f| gate_reads(&step.aig, f)),
        table: Vec::new(),
        nets: Arc::default(),
        counts: Vec::new(),
        window,
    };
    c.asked = asked(step, entry, &c.ways(&of))?;
    c.nets = Arc::new(c.find_nets(&of, net)?);
    now.nets = c.nets.clone();
    // Where an undefined bit takes a signal, the gates that see it alone say little: `outside and v` has a
    // partner for each free value `v` behind a table with this index. What is read in more places than one
    // tells the values apart, and so does what is compared.
    if c.nets.has.contains(&true) {
        let mut roots = vec![false; n];
        for l in { step.compares.iter().map(|c| c.gold) }.chain(step.gold.iter().map(|g| g.next)) {
            roots[l.var() as usize] = true;
        }
        let one = |v: &u32| {
            let is_gold = |u: &&u32| c.live[**u as usize] && **u <= step.gold_end;
            c.readers.of(*v).iter().filter(is_gold).take(2).count() == 1
        };
        c.gold = c
            .gold
            .iter()
            .copied()
            .filter(|v| roots[*v as usize] || !one(v))
            .collect();
    }
    c.counts = vec![false; n];
    for v in &c.gold {
        c.counts[*v as usize] = true;
    }
    for (form, has) in now.form.iter_mut().zip(&c.nets.has) {
        if *has {
            *form = Some(Form::Net);
        }
    }
    for (p, k) in now.pick.iter_mut().zip(0..) {
        if c.arith(k).is_some() {
            *p = KEEP;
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
    let places = Places {
        bits: of,
        level: place_level,
    };
    Ok((c, places, now, sim))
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

/// What the search for the values did.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) struct Search {
    /// The rounds and the single changes that were tried, each a simulation.
    pub(super) trials: u64,
    /// The places that another value is better for at the end of their level, and that keep the present one
    /// because the change does not pay or because the trials were used up.
    pub(super) unsettled: u64,
}

/// Judges the places one by one, those with the same number of places below them together
/// ([`Layer::settle`]).
fn one_by_one(
    c: &Choice<'_>,
    places: &Places,
    mut best: Best,
) -> Result<(Forms, Search), Diagnostic> {
    let mut search = Search::default();
    let of = &places.bits;
    for l in 1..=places.level.iter().copied().max().unwrap_or(0) {
        let here: Vec<usize> = (0..of.len())
            .filter(|p| places.level[*p] == l && !of[*p].is_empty())
            .collect();
        let mut layer = Layer {
            c,
            of,
            best,
            trials: 0,
        };
        search.unsettled += layer.settle(&here)? as u64;
        search.trials += u64::from(layer.trials);
        best = layer.best;
    }
    Ok((best.0, search))
}

/// The places that do not read each other's values and have the same number of places below them.
struct Layer<'a> {
    c: &'a Choice<'a>,
    /// The undefined bits of each place that gold reads.
    of: &'a [Vec<u32>],
    best: Best,
    trials: u32,
}

impl Layer<'_> {
    /// Changes the places `here` until no change pays, and gives the number of those that another value is
    /// better for all the same.
    ///
    /// Every change that stays makes more gates match, of which there are finitely many, and a round without
    /// one ends the loop or refuses a change for the present values of its window. So it ends without
    /// [`TRIALS`].
    fn settle(&mut self, here: &[usize]) -> Result<usize, Diagnostic> {
        // The changes that did not pay alone, by place. One is out until something in its window changes: the
        // judgement is another one then.
        let mut refused: BTreeMap<usize, Change> = BTreeMap::new();
        loop {
            let (c, of) = (self.c, self.of);
            let (now, sim, _) = &self.best;
            let found = try_map(here, |_, p| Ok(c.judge(sim, *p, &of[*p], now)))?;
            let found: Vec<Change> = found.into_iter().flatten().collect();
            let wanted = found.len();
            let found = found.into_iter();
            let mut list: Vec<Change> =
                found.filter(|x| refused.get(&x.place) != Some(x)).collect();
            if list.is_empty() || self.trials >= TRIALS {
                return Ok(wanted);
            }
            list.sort_by_key(|x| (Reverse(x.gain), x.place));
            let round = self.apart(&list)?;
            if self.pays(&round)? {
                continue;
            }
            // A round of one change was that change alone.
            let one = round.len() == 1;
            for x in round {
                if one || (self.trials < TRIALS && !self.pays(std::slice::from_ref(&x))?) {
                    refused.insert(x.place, x);
                }
            }
        }
    }

    /// Those of `list` that have no gate in common with one before them, see [`Choice::window`].
    ///
    /// Serial, because each one depends on those that were taken. It is one lookup for each gate of the
    /// windows, and the judgement of the same places went through these gates for each of their
    /// values. The windows themselves are made in parallel, [`PART`] at a time.
    fn apart(&self, list: &[Change]) -> Result<Vec<Change>, Diagnostic> {
        let (_, sim, _) = &self.best;
        let mut taken = vec![false; self.c.live.len()];
        let mut out = Vec::new();
        for part in list.chunks(PART) {
            let windows = try_map(part, |_, x| Ok(self.c.window(sim, x, &self.of[x.place])))?;
            for (x, window) in part.iter().zip(windows) {
                if !window.iter().any(|v| taken[*v as usize]) {
                    for v in window {
                        taken[v as usize] = true;
                    }
                    out.push(x.clone());
                }
            }
        }
        Ok(out)
    }

    /// Makes `changes` when more gates match with all of them than now.
    fn pays(&mut self, changes: &[Change]) -> Result<bool, Diagnostic> {
        self.trials += 1;
        let mut trial = self.best.0.clone();
        for x in changes {
            match &x.to {
                To::Form(f) => trial.form[x.place] = Some(*f),
                To::Nets(picks) => {
                    for (b, n) in self.of[x.place].iter().zip(picks) {
                        trial.pick[*b as usize] = *n;
                    }
                }
            }
        }
        let sim = self.c.simulate(&trial, &|_| None)?;
        let matched = self.c.matched(&sim)?;
        let pays = matched > self.best.2;
        if pays {
            self.best = (trial, sim, matched);
        }
        Ok(pays)
    }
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
    search: Search,
}

impl Choices {
    pub(super) fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    /// Whether some undefined bits have the value of a signal that the netlist has at their place.
    pub(super) fn names_signals(&self) -> bool {
        self.signals
    }

    /// What the search for the values did.
    pub(super) fn search(&self) -> Search {
        self.search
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
    let (forms, search) = choose(step, &|v| map.stands_for(v), seed, WINDOW)?;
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
    let mut leaf = |g: &mut Graph, v: u32| {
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
    };
    // The signals that are read with 0 for what a value may not read.
    let cut: BTreeSet<u32> = { bits() }.filter_map(|v| forms.cut(step, v)).collect();
    let below = if cut.is_empty() {
        Vec::new()
    } else {
        view::reached(step, cut.iter().map(|v| Lit::new(*v, false)))
    };
    let mut banned = vec![false; below.len()];
    { not_read(step).filter(|_| !cut.is_empty()) }.for_each(|v| banned[v as usize] = true);
    let vals = view::run(step, &below, &mut graph, &mut |g, v| {
        if banned[v as usize] {
            return Edge::FALSE;
        }
        leaf(g, v)
    });
    let cut: BTreeMap<u32, Edge> = cut.iter().map(|v| (*v, vals[*v as usize])).collect();
    drop((vals, below, banned));
    let order = forms.order(&reads);
    let vals = view::run_in(step, reads.len(), order, &mut graph, &mut |g, v, vals| {
        if zero[v as usize] || taint[v as usize] {
            return Edge::FALSE;
        }
        let value = forms.value(step, v, g, (vals, &|v| cut.get(&v).copied()));
        value.unwrap_or_else(|| leaf(g, v))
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
    out.search = search;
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

    use sc_equiv_model::blast::fill::Bit;
    use sc_equiv_model::ir::{
        Bit4, Bits4, CellTarget, Conn, DeclName, Dir, Edge as ClockEdge, Inst, InstTarget, Level,
        Model, Module, ModuleId, Node as Op1, Op, Port, Reg, RegName, SelectForm, Sig, SigId,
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
        design_after(0, body)
    }

    /// The same with an input `a` of `first` bits before all others that nothing reads. It moves the numbers of
    /// all variables, and the patterns are drawn by number.
    fn design_after(first: u32, body: impl FnOnce(&mut B, SigId, &[SigId]) -> SigId) -> Model {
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
        if first > 0 {
            input("a", first);
        }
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

    /// An undefined word.
    fn x(b: &mut B, width: u32) -> SigId {
        b.node(Op::Const(Bits4::repeat(Bit4::X, width)), &[], width)
    }

    /// A bit that gold leaves undefined, and that is `imp` in the implementation. It is no plain constant: a
    /// copy of one is an undefined bit of its own.
    fn loose(b: &mut B, gold: bool, imp: u64) -> SigId {
        if gold {
            let (x, zero) = (x(b, 1), b.number(1, 0));
            b.node(Op::Xor, &[x, zero], 1)
        } else {
            b.number(1, imp)
        }
    }

    /// `(word + bit) * by`: hardly a signal of it is the same for the other value of the bit.
    fn plus(b: &mut B, word: SigId, bit: SigId, by: SigId) -> SigId {
        let zero = b.number(3, 0);
        let bit = b.node(Op::Concat, &[zero, bit], 4);
        let sum = b.node(Op::Add, &[word, bit], 4);
        b.node(Op::Mul, &[sum, by], 4)
    }

    /// `word ^ {4{bit}}` times `count` words of `by`, one after the other.
    fn tower(b: &mut B, (word, bit): (SigId, SigId), by: &[SigId], count: usize) -> SigId {
        // A copy of the bit would be an undefined bit of its own.
        let bits = [3, 2, 1, 0].map(|lo| {
            let one = b.node(Op::Slice { lo, width: 1 }, &[word], 1);
            b.node(Op::Xor, &[one, bit], 1)
        });
        let first = b.node(Op::Concat, &bits, 4);
        let all = by.iter().cycle().take(count);
        all.fold(first, |t, w| {
            let sum = b.node(Op::Add, &[t, *w], 4);
            b.node(Op::Mul, &[sum, *w], 4)
        })
    }

    /// The value 1 of each undefined bit of gold, in the order they are made, for a gold whose undefined bits are
    /// constants; and what the search did.
    fn ones(step: &Step, seed: u64, window: usize) -> (Vec<bool>, Search) {
        let (forms, search) = choose(step, &|_| None, seed, window).unwrap();
        // The results of the sums and products have no signal here, so they keep what the circuit gives.
        let is_arith = |b: &&Bit| step.fills.places[b.place as usize].kind == Kind::Arith;
        assert!(
            { step.fills.bits.iter().filter(is_arith) }
                .all(|b| forms.form[b.place as usize] == Some(Form::Zero))
        );
        let bits = step.fills.bits.iter().filter(|b| !is_arith(b));
        let one = bits.map(|b| match forms.form[b.place as usize].unwrap() {
            Form::Zero => false,
            Form::One => true,
            f => panic!("{f:?}"),
        });
        (one.collect(), search)
    }

    /// Gold adds `p ^ q` of two undefined bits where the netlist adds 1. For the present value 0 of the other one
    /// each of the two has to be 1, and for the value 1 it has to be 0. They change one after the other: changed
    /// together, they would be 0, 1, 0, 1 for ever.
    #[test]
    fn two_bits_that_meet_do_not_change_together() {
        for first in 0..4 {
            let side = |gold: bool| {
                design_after(first, |b, _, d| {
                    let one = if gold {
                        let (p, q) = (x(b, 1), x(b, 1));
                        b.node(Op::Xor, &[p, q], 1)
                    } else {
                        b.number(1, 1)
                    };
                    plus(b, d[0], one, d[1])
                })
            };
            let step = step_of(&side(true), &side(false));
            for seed in 1..=8 {
                let (one, search) = ones(&step, seed, WINDOW);
                assert!(one[0] != one[1], "{one:?} {first} {seed}");
                let settled = Search {
                    trials: 1,
                    unsettled: 0,
                };
                assert_eq!(search, settled, "{first} {seed}");
            }
            let map = RegisterMap::empty(&step);
            let chosen = choices(&step, &map, &collect(&step, &map).list, 7).unwrap();
            assert_eq!(chosen.search().trials, 1);
            equal_everywhere(&step, &map);
        }
    }

    /// The same for signals of the implementation. It multiplies two reads of one table, each with a free value
    /// of its own, and the two undefined words of gold can take either. Each word has to take the one that the
    /// other has not.
    #[test]
    fn two_words_that_meet_take_two_signals() {
        for first in 0..4 {
            let side = |gold: bool| {
                design_after(first, |b, i, d| {
                    let mut one = || {
                        let last = if gold {
                            x(b, 4)
                        } else {
                            b.node(Op::Free, &[], 4)
                        };
                        read(b, i, d, &[0], last)
                    };
                    let both = [one(), one()];
                    b.node(Op::Mul, &both, 4)
                })
            };
            let step = step_of(&side(true), &side(false));
            for seed in 1..=8 {
                let (forms, search) = choose(&step, &|_| None, seed, WINDOW).unwrap();
                let bits = step.fills.bits.iter().zip(0..);
                let of = |p: u32| -> Vec<Lit> {
                    let own = bits.clone().filter(|(b, _)| b.place == p);
                    own.map(|(_, k)| forms.net(k)).collect()
                };
                // The places of the two reads. Gold reads the constants behind them nowhere else.
                assert!(of(1).iter().zip(of(3)).all(|(p, q)| *p != q), "{seed}");
                let settled = Search {
                    trials: 1,
                    unsettled: 0,
                };
                assert_eq!(search, settled, "{first} {seed}");
            }
            equal_everywhere(&step, &RegisterMap::empty(&step));
        }
    }

    /// Two undefined bits without a gate in common change in one round. A third one keeps the first
    /// values at 0.
    #[test]
    fn two_bits_that_do_not_meet_change_together() {
        let side = |gold: bool| {
            design(|b, _, d| {
                let [p, q] = [0, 1].map(|_| loose(b, gold, 1));
                let zero = loose(b, gold, 0);
                let near = [plus(b, d[0], p, d[1]), plus(b, d[1], q, d[4])];
                let most = tower(b, (d[4], zero), &d[..3], 9);
                b.node(Op::Concat, &[near[0], near[1], most], 12)
            })
        };
        let step = step_of(&side(true), &side(false));
        let settled = Search {
            trials: 1,
            unsettled: 0,
        };
        assert_eq!(ones(&step, 7, WINDOW), (vec![true, true, false], settled));
    }

    /// Two undefined bits that are each better at 1 near by, and wrong at 1 together far above. A window
    /// that ends before that place does not show it: the round with both does not pay, and then one of them
    /// is changed alone. With the whole window they meet, and no round is lost.
    #[test]
    fn a_round_that_does_not_pay_is_undone_and_its_changes_are_tried_alone() {
        let side = |gold: bool| {
            design(|b, _, d| {
                let [p, q] = [0, 1].map(|_| loose(b, gold, 1));
                let near = [plus(b, d[0], p, d[1]), plus(b, d[1], q, d[4])];
                let both = if gold {
                    b.node(Op::And, &[p, q], 1)
                } else {
                    b.number(1, 0)
                };
                let far = tower(b, (d[2], both), &d[3..], 3);
                b.node(Op::Concat, &[near[0], near[1], far], 12)
            })
        };
        let step = step_of(&side(true), &side(false));
        for window in 28..74 {
            let (one, search) = ones(&step, 7, window);
            assert!(one[0] != one[1], "{one:?} {window}");
            // The round and each of the two alone. The one that stays 0 is still better at 1 near by.
            let settled = Search {
                trials: 3,
                unsettled: 1,
            };
            assert_eq!(search, settled, "{window}");
        }
        let whole = Search {
            trials: 1,
            unsettled: 0,
        };
        assert_eq!(ones(&step, 7, WINDOW).1, whole);
    }

    /// A bit whose change does not pay is asked again when something in its window changed. `p` is better at 1
    /// near by, and far above it is wrong as long as `q` is 0. The two meet near by.
    #[test]
    fn a_change_that_did_not_pay_is_tried_again_after_a_change_in_its_window() {
        let side = |gold: bool| {
            design(|b, _, d| {
                let [p, q] = [0, 1].map(|_| loose(b, gold, 1));
                // A third bit that has to be 0, with the most above it: all bits start at 0.
                let zero = loose(b, gold, 0);
                let meet = b.node(Op::And, &[p, q], 1);
                let near = plus(b, d[0], p, d[1]);
                let near = plus(b, near, p, d[3]);
                let own = plus(b, d[1], q, d[4]);
                let not = b.node(Op::Not, &[q], 1);
                let alone = b.node(Op::And, &[p, not], 1);
                let far = tower(b, (d[2], alone), &d[3..], 3);
                let most = tower(b, (d[4], zero), &d[..3], 9);
                b.node(Op::Concat, &[near, meet, own, far, most], 17)
            })
        };
        let step = step_of(&side(true), &side(false));
        for window in 90..217 {
            let (one, search) = ones(&step, 7, window);
            assert_eq!(one, [true, true, false], "{window}");
            // `p`, `q`, and `p` again.
            let settled = Search {
                trials: 3,
                unsettled: 0,
            };
            assert_eq!(search, settled, "{window}");
        }
    }

    /// A step has to make more signals match. One that leaves their number as it is could be undone by the
    /// next one, and so on.
    #[test]
    fn a_change_without_another_match_does_not_pay() {
        let side = |gold: bool| {
            design(|b, _, d| {
                let bit = loose(b, gold, 0);
                plus(b, d[0], bit, d[1])
            })
        };
        let step = step_of(&side(true), &side(false));
        let entry = |_| None;
        let (c, places, now, sim) = prepare(&step, &entry, 7, WINDOW).unwrap();
        let matched = c.matched(&sim).unwrap();
        let mut layer = Layer {
            c: &c,
            of: &places.bits,
            best: (now, sim, matched),
            trials: 0,
        };
        let mut to = |form| {
            let change = Change {
                place: 0,
                to: To::Form(form),
                gain: 0,
                seen: 0,
            };
            layer.pays(&[change]).unwrap()
        };
        assert_eq!([Form::Zero, Form::One].map(&mut to), [false, false]);
        assert_eq!((layer.best.2, layer.trials), (matched, 2));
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

    /// Five reads of words with four bits. Two bits of each row are 1 for one value of 20 bits only, so the
    /// patterns do not see that they differ, and the free values behind them are alike too: the ten bits have one
    /// key. The other two bits say which word the free values are of.
    #[test]
    fn bits_that_look_alike_take_the_free_values_of_one_word() {
        let side = |gold: bool| {
            design(|b, i, d| {
                let all = b.node(Op::Concat, d, 20);
                let rare = [Op::RedAnd, Op::RedNor].map(|op| b.node(op, &[all], 1));
                let words: Vec<SigId> = (0..5)
                    .map(|k| {
                        let bit = |b: &mut B, w: usize, lo| {
                            b.node(Op::Slice { lo, width: 1 }, &[d[w % 5]], 1)
                        };
                        let rows: Vec<SigId> = (0..5)
                            .map(|row| {
                                let (p, q) = (bit(b, row + k, 0), bit(b, row + k, 1));
                                b.node(Op::Concat, &[p, rare[0], rare[1], q], 4)
                            })
                            .collect();
                        let last = if gold {
                            x(b, 4)
                        } else {
                            b.node(Op::Free, &[], 4)
                        };
                        read(b, i, &rows, &[0, 1, 2, 3, 4], last)
                    })
                    .collect();
                // The implementation makes the sums in another order.
                let first = words[0];
                words[1..].iter().fold(first, |s, w| {
                    let both = if gold { [s, *w] } else { [*w, s] };
                    b.node(Op::Mul, &both, 4)
                })
            })
        };
        let step = step_of(&side(true), &side(false));
        for seed in 1..=8 {
            let (forms, search) = choose(&step, &|_| None, seed, WINDOW).unwrap();
            assert_eq!(search.unsettled, 0, "{seed}");
            // The inputs of the free values, by the word of gold that takes them.
            let mut words: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
            for (b, k) in step.fills.bits.iter().zip(0..) {
                let is_read = step.fills.places[b.place as usize].kind == Kind::Read;
                let live = view::reached(&step, std::iter::once(forms.net(k)));
                let free = step.free.iter().map(|l| l.var());
                let of: Vec<u32> = free.filter(|v| live[*v as usize]).collect();
                if is_read {
                    assert_eq!(of.len(), 1, "{seed}");
                    words.entry(b.place).or_default().push(of[0]);
                }
            }
            assert_eq!(words.len(), 5);
            for w in words.values() {
                assert!(w.windows(2).all(|p| p[1] == p[0] + 1), "{words:?} {seed}");
            }
        }
        equal_everywhere(&step, &RegisterMap::empty(&step));
    }

    /// The gate that alone sees an undefined bit does not count where the bit can take a signal: `outside and v`
    /// has a partner for each free value behind a table with this index. What is compared counts, and against
    /// a netlist, which has no free value, every gate does.
    #[test]
    fn a_gate_that_alone_sees_a_bit_does_not_choose_its_signal() {
        let side = |gold: bool, free: bool| {
            design(|b, i, d| {
                let last = match (gold, free) {
                    (true, _) => x(b, 4),
                    (_, true) => b.node(Op::Free, &[], 4),
                    _ => b.number(4, 0),
                };
                let word = read(b, i, d, &[0, 1, 2, 3, 4], last);
                b.node(Op::Mul, &[word, d[0]], 4)
            })
        };
        for free in [false, true] {
            let step = step_of(&side(true, true), &side(false, free));
            let (c, places, _, _) = prepare(&step, &|_| None, 7, WINDOW).unwrap();
            let bits = places.bits.iter().flatten();
            let of_reads = bits.map(|b| &step.fills.bits[*b as usize]);
            let is_read = |b: &&Bit| step.fills.places[b.place as usize].kind == Kind::Read;
            let mut seen = 0;
            for b in of_reads.filter(is_read) {
                let [alone] = c.readers.of(b.var.var()) else {
                    panic!("{b:?}");
                };
                assert_eq!(c.counts[*alone as usize], !free, "{b:?}");
                seen += 1;
            }
            assert_eq!(seen, 4);
            let roots = step.compares.iter().map(|p| p.gold.var());
            assert!(roots.into_iter().all(|v| c.counts[v as usize]), "{free}");
        }
    }

    /// Gold takes the low half of a read three times and that of another one five times. Where a read is undefined
    /// the result is a multiple of 3 or of 5 for each value of the read. The implementation has a table of the products with a free value
    /// behind it in the place of the first one, which can be any number, and a product like gold in the
    /// place of the second. So the first one takes a signal, and the second keeps what its circuit gives.
    #[test]
    fn an_undefined_product_takes_a_free_value_or_keeps_its_own() {
        let side = |gold: bool| {
            design(|b, i, d| {
                let order = [0, 1, 2, 3, 4];
                let half = b.number(4, 3);
                let by = [3, 5].map(|k| b.number(4, k));
                let times = |b: &mut B, w: SigId, k: usize| {
                    let low = b.node(Op::And, &[w, half], 4);
                    b.node(Op::Mul, &[low, by[k]], 4)
                };
                let last = |b: &mut B| {
                    if gold {
                        x(b, 4)
                    } else {
                        b.node(Op::Free, &[], 4)
                    }
                };
                let first = if gold {
                    let last = last(b);
                    let word = read(b, i, d, &order, last);
                    times(b, word, 0)
                } else {
                    let rows: Vec<SigId> = d.iter().map(|w| times(b, *w, 0)).collect();
                    let last = last(b);
                    read(b, i, &rows, &order, last)
                };
                let end = last(b);
                let word = read(b, i, d, &order, end);
                let second = times(b, word, 1);
                let more = [first, second].map(|w| b.node(Op::Mul, &[w, d[0]], 4));
                b.node(Op::Concat, &[first, second, more[0], more[1]], 16)
            })
        };
        let step = step_of(&side(true), &side(false));
        for seed in 1..=8 {
            let (forms, _) = choose(&step, &|_| None, seed, WINDOW).unwrap();
            let is_signal = |k: u32| forms.nets.get(k, forms.pick[k as usize]).is_some();
            let place = |b: &Bit| &step.fills.places[b.place as usize];
            let arith = step.fills.bits.iter().zip(0..);
            let arith = arith.filter(|(b, _)| place(b).kind == Kind::Arith);
            let taken = arith.filter(|(_, k)| is_signal(*k)).count();
            assert!(taken >= 4, "{taken} {seed}");
        }
        equal_everywhere(&step, &RegisterMap::empty(&step));
    }

    /// A read of a memory that is not modelled, with an index that can be past its end. No value may
    /// read the output of the memory, and the implementation has a free value past the end. The rows are read
    /// through two selects, so the free value is far from the bit of gold.
    #[test]
    fn an_undefined_bit_beside_the_output_of_a_cell_takes_the_free_value() {
        let side = |gold: bool| {
            design(|b, i, d| {
                let row = |b: &mut B, k: usize| {
                    let q = b.sig(4);
                    let conn = |port: &str, dir, sig| Conn {
                        port: port.to_owned(),
                        dir,
                        sig,
                    };
                    b.0.insts.push(Inst {
                        name: gold_inst_name(&format!("mem{k}")).unwrap(),
                        target: InstTarget::Cell(CellTarget::new("ram")),
                        conns: vec![conn("a", Dir::In, d[k]), conn("q", Dir::Out, q)],
                    });
                    q
                };
                let rows: Vec<SigId> = (0..4).map(|k| row(b, k)).collect();
                let mut last = || {
                    if gold {
                        x(b, 4)
                    } else {
                        b.node(Op::Free, &[], 4)
                    }
                };
                let ends = [last(), last()];
                let order = if gold { [0, 1, 2, 3] } else { [2, 0, 3, 1] };
                let p = read(b, i, &rows, &order, ends[0]);
                let q = read(b, i, &rows, &[3, 2, 1, 0], ends[1]);
                let sum = b.node(Op::Add, &[p, d[4]], 4);
                b.node(Op::Mul, &[sum, q], 4)
            })
        };
        let step = step_of(&side(true), &side(false));
        assert_eq!(step.boxes.len(), 4);
        equal_everywhere(&step, &RegisterMap::empty(&step));
    }

    /// The outputs of a decoder that are 0 but for one opcode of 24 bits each, and undefined where `i` is 7.
    /// The implementation has a free value for each. On random opcodes all of them are alike, and they are
    /// more than one bit looks at. With `cached` the opcode comes from the one of two lines whose tag is the
    /// address, which random values are not either.
    fn decoder(cached: bool) {
        const OUTPUTS: usize = FOUND + 8;
        let side = |gold: bool| {
            design(|b, i, d| {
                let input = |b: &mut B, name: &str| {
                    let s = b.sig(24);
                    b.port(name, Dir::In, s);
                    s
                };
                let op = if cached {
                    let (address, none) = (input(b, "address"), b.number(24, 0));
                    [["t0", "l0"], ["t1", "l1"]]
                        .iter()
                        .fold(none, |op, [tag, line]| {
                            let (tag, line) = (input(b, tag), input(b, line));
                            let hit = b.node(Op::Eq, &[tag, address], 1);
                            b.node(COND, &[hit, line, op], 24)
                        })
                } else {
                    input(b, "op")
                };
                let seven = b.number(3, 7);
                let bad = b.node(Op::Eq, &[i, seven], 1);
                let mut out = vec![op; OUTPUTS];
                for n in 0..OUTPUTS {
                    let k = if gold { n } else { (7 * n + 3) % OUTPUTS };
                    let code = b.number(24, mix(k as u64) >> 40);
                    let hit = b.node(Op::Eq, &[op, code], 1);
                    let last = if gold {
                        x(b, 1)
                    } else {
                        b.node(Op::Free, &[], 1)
                    };
                    let bit = b.node(COND, &[bad, last, hit], 1);
                    let sum = plus(b, d[k % 5], bit, d[k / 5 % 5]);
                    out[k] = b.node(Op::Mul, &[sum, d[k / 10]], 4);
                }
                b.node(Op::Concat, &out, number(4 * OUTPUTS))
            })
        };
        let step = step_of(&side(true), &side(false));
        equal_everywhere(&step, &RegisterMap::empty(&step));
    }

    #[test]
    fn an_undefined_output_of_a_decoder_takes_its_own_free_value() {
        decoder(false);
    }

    #[test]
    fn a_decoder_behind_a_cache_gets_its_opcodes() {
        decoder(true);
    }

    /// A bit that is seen only when each of 24 choices takes it. No choice compares a word, so the conditions of gold
    /// do not ask for that. Some pattern opens all of them, and one has a value for which only the caller asks.
    #[test]
    fn an_undefined_bit_behind_many_choices_is_seen() {
        let side = |gold: bool| {
            design(|b, i, d| {
                let taken = b.sig(24);
                b.port("taken", Dir::In, taken);
                let mut word = if gold {
                    x(b, 4)
                } else {
                    b.node(Op::Free, &[], 4)
                };
                for lo in 0..24 {
                    let one = b.node(Op::Slice { lo, width: 1 }, &[taken], 1);
                    word = b.node(COND, &[one, word, d[lo as usize % 5]], 4);
                }
                let low = b.node(Op::Slice { lo: 0, width: 1 }, &[i], 1);
                plus(b, word, low, d[2])
            })
        };
        let step = step_of(&side(true), &side(false));
        let (c, places, ..) = prepare(&step, &|_| None, 7, WINDOW).unwrap();
        let sim = c.simulate(&Forms::zero(&step), &|_| None).unwrap();
        let arms = { places.bits.iter().enumerate() }
            .filter(|(p, _)| step.fills.places[*p].kind == Kind::Arm)
            .flat_map(|(_, bits)| bits);
        let mut ways = 0;
        for b in arms {
            let gates = c.gates(step.fills.bits[*b as usize].var.var());
            assert!(gates.len() >= 24);
            let open = gates.iter().fold([u64::MAX; WORDS], |all, (v, not)| {
                let r = sim.get(Lit::new(*v, *not));
                std::array::from_fn(|w| all[w] & r[w])
            });
            assert_ne!(open, [0; WORDS]);
            ways += 1;
        }
        assert_eq!(ways, 4);
        // `taken` with a value that nothing in gold looks for.
        let one = |k: usize| 0x5a_f00d >> k & 1 == 1;
        let taken = step.aig.inputs().filter(|i| i.0.starts_with("taken["));
        let taken: Vec<Lit> = { taken.zip(0..) }
            .map(|((_, v), k)| Lit::new(v, !one(k)))
            .collect();
        assert_eq!(taken.len(), 24);
        let has = |seen: &[Vec<Lit>]| {
            let a = asked(&step, &|_| None, seen).unwrap();
            let of =
                |l: &Lit, w| a.put(l.var(), w, 0) ^ 0u64.wrapping_sub(u64::from(l.is_negated()));
            (0..WORDS).any(|w| taken.iter().fold(u64::MAX, |all, l| all & of(l, w)) != 0)
        };
        assert_eq!([has(&[]), has(std::slice::from_ref(&taken))], [false, true]);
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
            clock_pairs: None,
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
