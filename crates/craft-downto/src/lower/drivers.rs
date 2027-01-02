//! Signals with several drivers, and the values that are more than 0 and 1.
//!
//! The resolution function of `std_logic` gives each element one value from those of its drivers
//! (IEEE 1076-2008 6.3, 16.7). [`craft_frontend::tri_merge`] makes that value from the enable and the
//! data of each three-state driver. What it cannot see is refused here: a second driver that is
//! always on, a weak value, which the Word IR has no strength for, and data that is itself `'Z'`,
//! which counts as no driver.
//!
//! [`super::trace`] says what a value can be.

use craft_frontend::codes::RTL0246;
use craft_frontend::tri_merge::{self, Driver, Site};
use craft_word::{OpId, OpKind, OpSpec, StrId, ValueId};
use std::collections::{BTreeMap, BTreeSet};

use super::cells::location;
use super::emit::{DRIVEN, Leaf, Place};
use super::inst::Placed;
use super::nets::ends;
use super::trace::{Callees, Driven, Given, Key, OFF, Traces, WEAK, callees};
use super::unit::Body;
use super::{R, Stop};
use crate::NoteKind;

/// The bits of a signal that several items or port maps drive.
pub(super) struct Shared {
    pub(super) object: u32,
    pub(super) low: u32,
    pub(super) width: u32,
    /// What the readers of the bits have.
    pub(super) placeholder: ValueId,
    /// Each driver, by its number among the items and then the port maps, with its value.
    pub(super) drivers: Vec<(usize, ValueId)>,
}

/// The ports of a module as its instances see them, the packed parts in order.
#[derive(Default)]
pub(super) struct Sides {
    pub(super) inputs: Vec<Given>,
    pub(super) outputs: Vec<Driven>,
    /// The names of the outputs.
    pub(super) names: Vec<String>,
    /// The outputs whose one driver has an enable that says all of it.
    pub(super) tri: BTreeSet<String>,
}

/// The signals with several drivers, when they have their values.
pub(super) struct Merges {
    shared: Vec<Shared>,
    /// Which of them a value is: the placeholder, or what the drivers were merged to.
    pub(super) of: BTreeMap<ValueId, usize>,
    /// The values that the drivers and the inputs of instances that lead to some have.
    roots: Vec<Key>,
}

impl Merges {
    /// The values of the drivers that are merged to `v`, if it is such a value.
    pub(super) fn drivers_of(&self, v: ValueId) -> Option<impl Iterator<Item = ValueId> + '_> {
        let i = self.of.get(&v)?;
        Some(self.shared[*i].drivers.iter().map(|(_, v)| *v))
    }
}

/// How a driver drives.
enum Way {
    /// It is always on, with this value.
    On(ValueId),
    Tri(Driver),
    /// It is never on.
    Never,
}

/// The value of a driver in the bits at hand.
enum Source {
    /// It is never `'Z'`.
    On(ValueId),
    /// The runs of bits that it is made of, the lowest first, each with its lowest bit here.
    Runs(Vec<(u32, Leaf)>),
}

/// The progress of the bits that are shared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    New,
    Open,
    Done,
}

/// What is known of the values of a module.
struct Known<'k> {
    by: &'k Callees<'k>,
    traces: &'k Traces,
    /// [`Merges::of`].
    merged: &'k BTreeMap<ValueId, usize>,
    /// The packed parts of each signal with shared bits: the lowest bit and the name.
    names: &'k BTreeMap<u32, Vec<(u32, String)>>,
}

impl Known<'_> {
    /// The name of the packed part of a signal that has the bit `low`, and the place of the bit
    /// in it.
    fn named(&self, object: u32, low: u32) -> (&str, u32) {
        let parts = self.names.get(&object).map_or(&[][..], Vec::as_slice);
        let after = parts.partition_point(|(start, _)| *start <= low);
        match after.checked_sub(1).and_then(|i| parts.get(i)) {
            Some((start, name)) => (name, low - start),
            None => ("", low),
        }
    }
}

impl<'a> Body<'_, 'a> {
    /// Gives the shared bits of each signal the one value of their drivers. The instances
    /// `placed` of the module are made.
    pub(super) fn resolve(&mut self, placed: &[(Placed<'a>, OpId)]) -> R<Merges> {
        self.replaced = match ends(&self.replaced) {
            Ok(ends) => ends,
            Err(placeholder) => return self.refuse_loop(placeholder),
        };
        let shared = std::mem::take(&mut self.shared);
        let of = shared.iter().zip(0..).map(|(s, i)| (s.placeholder, i));
        let mut merges = Merges {
            of: of.collect(),
            shared,
            roots: Vec::new(),
        };
        let by = callees(placed);
        let of_shared = merges.shared.iter().map(|s| Key::Value(s.placeholder));
        let mut roots: Vec<Key> = of_shared.collect();
        let mut fed = Vec::new();
        for (placed, op) in placed {
            let args = self.ops.ir.op_args(*op).into_iter();
            for (v, given) in args.zip(&placed.of.sides.inputs) {
                if given.merged != 0 {
                    let key = Key::Value(self.last(v, &merges.of));
                    roots.push(key);
                    fed.push((placed, key, given.merged));
                }
            }
        }
        let strips = self.ops.strips.keys();
        let strips = strips.filter_map(|v| self.ops.stripped(*v));
        let strips = strips.map(|v| Key::Value(self.last(v, &merges.of)));
        let asked = self.questions.iter().map(|q| self.asked(q, &merges));
        let also: Vec<Key> = strips.chain(asked).collect();
        let traces = self.traces(&by, &merges, &roots, &also);
        self.answer(&merges, &traces);
        self.unstrip(&merges, &traces);
        merges.roots = roots;
        let mut done = Ok(());
        for (placed, key, merged) in fed {
            let traits = traces.of(key) & merged;
            if traits != 0 {
                let (what, from) = if traits & OFF != 0 {
                    ("'Z'", String::new())
                } else {
                    ("'L' or 'H'", self.weak_from(&traces, key, placed.at))
                };
                let text = format!(
                    "input of instance `{}` with a value that can be {what}, where the instance \
                     has it in one of several drivers of a signal{from}",
                    placed.name
                );
                done = self.refuse(placed.at, text);
            }
        }
        let mut names = BTreeMap::new();
        for shared in &merges.shared {
            if let Some(Ok(Some(net))) = self.nets.get(shared.object as usize) {
                names.entry(shared.object).or_insert_with(|| {
                    let leaves = net.shape.leaves().into_iter();
                    let name = |leaf: super::shape::Leaf| format!("{}{}", net.name, leaf.suffix);
                    leaves.map(|leaf| (leaf.low, name(leaf))).collect()
                });
            }
        }
        // A driver can have the value of other shared bits, which is made first.
        let mut states = vec![State::New; merges.shared.len()];
        for start in 0..merges.shared.len() {
            let mut todo = vec![start];
            while let Some(&i) = todo.last() {
                match states[i] {
                    State::Done => drop(todo.pop()),
                    State::New => {
                        states[i] = State::Open;
                        let before = self.behind(&merges, i);
                        if before.iter().any(|i| states[*i] == State::Open) {
                            return self.refuse_loop(merges.shared[i].placeholder);
                        }
                        todo.extend(before.into_iter().filter(|i| states[*i] == State::New));
                    }
                    State::Open => {
                        states[i] = State::Done;
                        todo.pop();
                        let known = Known {
                            by: &by,
                            traces: &traces,
                            merged: &merges.of,
                            names: &names,
                        };
                        let value = self.value_of(&merges.shared[i], &known);
                        if let Ok((value, is_merged)) = value {
                            self.replaced.insert(merges.shared[i].placeholder, value);
                            if is_merged {
                                merges.of.insert(value, i);
                            }
                        }
                        done = done.and(value.map(drop));
                    }
                }
            }
        }
        done.map(|()| merges)
    }

    /// The shared bits that are a part of a driver of those of the number `i`.
    fn behind(&self, merges: &Merges, i: usize) -> Vec<usize> {
        let drivers = merges.shared[i].drivers.iter();
        let leaves = drivers.flat_map(|(_, v)| self.ops.leaves(*v, |v| self.settled(v)));
        let all = leaves.filter_map(|leaf| merges.of.get(&leaf.of?).copied());
        let all: BTreeSet<usize> = all.collect();
        all.into_iter().collect()
    }

    /// The runs of bits that `v` is made of, the lowest first, each with its lowest bit in `v`.
    fn runs(&self, v: ValueId) -> Vec<(u32, Leaf)> {
        let mut runs: Vec<(u32, Leaf)> = Vec::new();
        let mut low = 0;
        for leaf in self.ops.leaves(v, |v| self.settled(v)) {
            match runs.last_mut() {
                Some((_, last)) if last.of == leaf.of && last.low + last.width == leaf.low => {
                    last.width += leaf.width;
                }
                _ => runs.push((low, leaf)),
            }
            low += leaf.width;
        }
        runs
    }

    /// The value of the bits `of`, and whether it is made of those of several drivers.
    fn value_of(&mut self, of: &Shared, known: &Known<'_>) -> R<(ValueId, bool)> {
        let Some(Ok(Some(net))) = self.nets.get(of.object as usize) else {
            return Err(Stop);
        };
        let at = net.at;
        // Each packed part is a port of its own, with an enable of its own.
        let mut cuts = BTreeSet::from([0, of.width]);
        if let Some(parts) = known.names.get(&of.object) {
            let first = parts.partition_point(|(low, _)| *low <= of.low);
            let inner = parts[first..].iter().map(|(low, _)| *low);
            cuts.extend(
                inner
                    .take_while(|low| *low < of.low + of.width)
                    .map(|low| low - of.low),
            );
        }
        let mut sources = Vec::with_capacity(of.drivers.len());
        for &(driver, v) in &of.drivers {
            let traits = self.traits_of(known, v);
            let weak = (traits & WEAK != 0).then(|| Key::Value(self.last(v, known.merged)));
            let source = if traits & OFF == 0 {
                Source::On(v)
            } else {
                let runs = self.runs(v);
                cuts.extend(runs.iter().map(|(low, _)| *low));
                Source::Runs(runs)
            };
            sources.push((driver, weak, source));
        }
        let cuts: Vec<u32> = cuts.into_iter().collect();
        let mut parts = Vec::with_capacity(cuts.len() - 1);
        let mut is_merged = false;
        for cut in cuts.windows(2).rev() {
            let part = (cut[0], cut[1] - cut[0]);
            let (value, is_several) = self.merged_part(of, part, &sources, known)?;
            is_merged |= is_several;
            parts.push(value);
        }
        Ok((self.ops.concat(&parts, at)?, is_merged))
    }

    /// The value of the `width` bits of `of` from bit `low` up, where each driver is one run.
    fn merged_part(
        &mut self,
        of: &Shared,
        (low, width): (u32, u32),
        sources: &[(usize, Option<Key>, Source)],
        known: &Known<'_>,
    ) -> R<(ValueId, bool)> {
        let Some(Ok(Some(net))) = self.nets.get(of.object as usize) else {
            return Err(Stop);
        };
        let at = net.at;
        let (name, first) = known.named(of.object, of.low + low);
        let bits = (first, first + width);
        let mut ways = Vec::with_capacity(sources.len());
        let mut weak = None;
        for (driver, can_be_weak, source) in sources {
            let own = self.driver_at(*driver).1;
            let way = match source {
                Source::On(v) => {
                    let v = self.settled(*v);
                    Way::On(self.ops.extract(v, low, width, own)?)
                }
                Source::Runs(runs) => {
                    let run = runs[runs.partition_point(|(at, _)| *at <= low) - 1];
                    match self.way(run, (low, width), known, own)? {
                        Ok(way) => way,
                        Err(why) => {
                            let mut others = of.drivers.iter().map(|d| d.0);
                            let other = others.find(|d| d != driver).unwrap_or(*driver);
                            let pair = [*driver.min(&other), *driver.max(&other)];
                            let pair = pair.map(|d| self.site(d));
                            let text = tri_merge::conflict(RTL0246, name, bits, pair).message;
                            return self.refuse(own, format!("{text}; {why}"));
                        }
                    }
                }
            };
            if let Some(key) = can_be_weak
                && !matches!(way, Way::Never)
            {
                weak.get_or_insert((own, *key));
            }
            if !matches!(way, Way::Never) {
                ways.push((*driver, way));
            }
        }
        if let (Some((own, key)), [_, _, ..]) = (weak, &*ways) {
            let from = self.weak_from(known.traces, key, own);
            let text = format!(
                "signal `{name}` with several drivers, of which this one can be 'L' or 'H': the \
                 Word IR has no strength{from}"
            );
            return self.refuse(own, text);
        }
        let mut tri = Vec::with_capacity(ways.len());
        let mut on = Vec::new();
        for (driver, way) in &ways {
            match way {
                Way::Tri(d) => tri.push(*d),
                Way::On(value) => on.push((*driver, *value)),
                Way::Never => {}
            }
        }
        match (&*tri, &*on) {
            ([], []) => Ok((self.off(width, at)?, false)),
            ([Driver { en, data }], []) => {
                let (en, data) = (*en, *data);
                let value = self.ops.value(OpSpec::Tristate { en, data }, at)?;
                Ok((value, false))
            }
            (tri, []) => {
                let sites: Vec<_> = ways.iter().map(|(d, _)| self.site(*d)).collect();
                let note = tri_merge::merged(name, bits, &sites);
                self.log.note_object(NoteKind::Merged, at, note.message);
                let ops = &mut self.ops;
                let value = tri_merge::merge(tri, width, &mut |spec| ops.built(spec, at));
                Ok((self.ops.done(value)?, true))
            }
            ([], [(_, value)]) => Ok((*value, false)),
            ([], [(_, first), rest @ ..]) if rest.iter().all(|(_, v)| self.is_same(*first, *v)) => {
                let text = format!(
                    "bits [{}:{}] of signal `{name}` have {} drivers with the same value",
                    bits.1 - 1,
                    bits.0,
                    on.len()
                );
                self.log.note_object(NoteKind::Merged, at, text);
                Ok((*first, false))
            }
            (_, [(first, _), ..]) => {
                let other = ways.iter().map(|(d, _)| *d).find(|d| d != first);
                let pair = [*first, other.unwrap_or(*first)].map(|d| self.site(d).words());
                let text = format!(
                    "signal `{name}` with several drivers, of which one is always on: {} and {}",
                    pair[0], pair[1]
                );
                self.refuse(at, text)
            }
        }
    }

    /// How a driver drives the `width` bits from bit `low` up, which are in the run that starts
    /// at `start`; or why it is none of these.
    fn way(
        &mut self,
        (start, leaf): (u32, Leaf),
        (low, width): (u32, u32),
        known: &Known<'_>,
        at: Place<'a>,
    ) -> R<Result<Way, &'static str>> {
        const FED: &str = "the data of this one can be 'Z'";
        let Some(of) = leaf.of else {
            return Ok(Ok(Way::On(self.ops.number(0, width, at)?)));
        };
        let low = leaf.low + low - start;
        let op = self.ops.ir.value_op(of);
        if self.ops.ir.op_kind(op) == OpKind::Tristate {
            let args = self.ops.ir.op_args(op);
            if self.ops.known(args[0]).is_some_and(|en| !en.bit(0)) {
                return Ok(Ok(Way::Never));
            }
            if self.traits_of(known, args[1]) & OFF != 0 {
                return Ok(Err(FED));
            }
            let data = self.ops.extract(args[1], low, width, at)?;
            return Ok(Ok(Way::Tri(Driver { en: args[0], data })));
        }
        if let Some(driven) = self.given(known.by, of)
            && let Some(enable) = driven.enable
        {
            if driven.passes & known.traces.of(Key::Through(op)) & OFF != 0 {
                return Ok(Err(FED));
            }
            let en = ValueId::new(self.ops.ir.op_results(op).start + enable);
            let data = self.ops.extract(of, low, width, at)?;
            return Ok(Ok(Way::Tri(Driver { en, data })));
        }
        if self.traits_of(known, of) & OFF != 0 {
            return Ok(Err("this one has no single enable"));
        }
        Ok(Ok(Way::On(self.ops.extract(of, low, width, at)?)))
    }

    /// What `v` can be. The values that the merges make are not in the trace: no driver in them
    /// has data that can be `'Z'` or weak.
    fn traits_of(&self, known: &Known<'_>, v: ValueId) -> u8 {
        known.traces.of(Key::Value(self.last(v, known.merged)))
    }

    /// Whether two drivers that are always on have the same value: the same bits, or the same
    /// constant.
    fn is_same(&self, a: ValueId, b: ValueId) -> bool {
        let runs = |v| {
            let runs = self.runs(v).into_iter();
            runs.map(|(_, leaf)| (leaf.of, leaf.low, leaf.width))
                .collect::<Vec<_>>()
        };
        let cells = (self.ops.cells(a), self.ops.cells(b));
        let known = self.ops.known(a);
        runs(a) == runs(b)
            || (!cells.0.contains(&DRIVEN) && cells.0 == cells.1)
            || (known.is_some() && known == self.ops.known(b))
    }

    /// The value of a driver that is never on.
    pub(super) fn off(&mut self, width: u32, at: Place<'_>) -> R<ValueId> {
        let (en, data) = (self.ops.number(0, 1, at)?, self.ops.number(0, width, at)?);
        self.ops.value(OpSpec::Tristate { en, data }, at)
    }

    /// What the driver of this number is, and its place.
    fn driver_at(&self, driver: usize) -> (&'static str, Place<'a>) {
        match driver.checked_sub(self.word.items.len()) {
            None => ("the assignment", self.item_place(&self.word.items[driver])),
            Some(tie) => ("the port map", self.links.ties[tie].at),
        }
    }

    fn site(&self, driver: usize) -> Site<'static> {
        let (what, at) = self.driver_at(driver);
        let at = location(at);
        Site { what, at }
    }

    /// The value of an output port with the value `value`. The bits of one three-state driver are
    /// one op with its enable, so that an instance of the module can have it.
    pub(super) fn port_value(&mut self, value: ValueId, at: Place<'a>) -> R<ValueId> {
        let runs = self.runs(value);
        if let [(_, run)] = &*runs
            && (run.of.is_none_or(|of| self.ops.width(of) == run.width))
        {
            return Ok(value);
        }
        let mut en = None;
        let mut data = Vec::with_capacity(runs.len());
        for (_, Leaf { of, low, width }) in runs {
            let Some(of) = of else {
                return Ok(value);
            };
            let op = self.ops.ir.value_op(of);
            if self.ops.ir.op_kind(op) != OpKind::Tristate {
                return Ok(value);
            }
            let args = self.ops.ir.op_args(op);
            if *en.get_or_insert(args[0]) != args[0] {
                return Ok(value);
            }
            data.push((args[1], low, width));
        }
        let Some(en) = en else {
            return Ok(value);
        };
        let mut parts = Vec::with_capacity(data.len());
        for (of, low, width) in data.into_iter().rev() {
            parts.push(self.ops.extract(of, low, width, at)?);
        }
        let data = self.ops.concat(&parts, at)?;
        self.ops.value(OpSpec::Tristate { en, data }, at)
    }

    /// What the instances of the module have to know of its ports, which are made.
    pub(super) fn sides(&self, placed: &[(Placed<'a>, OpId)], merges: &Merges) -> Sides {
        let ir = &self.ops.ir;
        let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
        for op in ir.ops_of(self.ops.m) {
            match ir.op_kind(op) {
                OpKind::Input => inputs.push(ValueId::new(ir.op_results(op).start)),
                OpKind::Output => {
                    outputs.push((ir.str(StrId::new(ir.op_attr(op)[0])), ir.op_args(op)[0]));
                }
                _ => {}
            }
        }
        let by = callees(placed);
        let value = |v: &ValueId| Key::Value(self.last(*v, &merges.of));
        let given: Vec<Key> = outputs.iter().map(|(_, v)| value(v)).collect();
        let all: Vec<Key> = given.iter().chain(&merges.roots).copied().collect();
        let traces = self.traces(&by, merges, &all, &[]);
        let known = Known {
            by: &by,
            traces: &traces,
            merged: &merges.of,
            names: &BTreeMap::new(),
        };
        let passes = traces.moved(&inputs, &given);
        let of_drivers = traces.moved(&inputs, &merges.roots);
        let mut sides = Sides {
            inputs: Given::all(&passes, &of_drivers),
            outputs: Vec::with_capacity(outputs.len()),
            names: outputs.iter().map(|(name, _)| (*name).to_owned()).collect(),
            tri: BTreeSet::new(),
        };
        for ((name, v), key) in outputs.iter().zip(given) {
            let own = traces.of(key);
            sides.outputs.push(Driven {
                own,
                passes: traces.passes(key),
                enable: None,
            });
            let op = ir.value_op(self.settled(*v));
            let is_fed = match ir.op_kind(op) {
                OpKind::Tristate => self.traits_of(&known, ir.op_args(op)[1]) & OFF != 0,
                _ => traces.of(Key::Through(op)) & OFF != 0,
            };
            if own & OFF != 0 && !is_fed {
                sides.tri.insert((*name).to_owned());
            }
        }
        sides
    }
}
