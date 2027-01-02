//! What a value can be beside `'0'` and `'1'`, found from the ops that move it.
//!
//! A signal keeps a `'Z'` or a weak value through each assignment, choice, shift and port that
//! gives its elements on, also through other modules. [`Trace`] follows these moves back from a
//! value. They end at an op that gives a value of its own ([`has_own`]): a logical operation or a
//! sum gives `'0'`, `'1'` or a metavalue, and so does a strength conversion ([`Ops::only`]). A
//! register or latch keeps the strength of what it stores, and is never off itself.

use craft_core::scc::tarjan;
use craft_word::{OpId, OpKind, ValueId};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::R;
use super::drivers::Merges;
use super::emit::{Ops, Place};
use super::inst::{Interface, Placed};
use super::unit::{Body, id};
use crate::NoteKind;

/// A value that can be `'Z'`.
pub(super) const OFF: u8 = 1;
/// A value that can be `'L'` or `'H'`.
pub(super) const WEAK: u8 = 2;

/// An input of a module as its instances see it, each of [`OFF`] and [`WEAK`] by itself.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Given {
    /// What moves from it to an output.
    passes: u8,
    /// What moves from it to one of several drivers of a signal.
    pub(super) merged: u8,
}

/// An output of a module as its instances see it, each of [`OFF`] and [`WEAK`] by itself.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Driven {
    /// What it can be whatever the inputs are.
    pub(super) own: u8,
    /// What it can be when an input is it.
    pub(super) passes: u8,
    /// The output that has the enable of its driver.
    pub(super) enable: Option<u32>,
}

/// What a value or an instance is followed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Key {
    Value(ValueId),
    /// The elements of a value that come from a signal, and not from a static value in it.
    Signals(ValueId),
    /// What the inputs that pass values through an instance get.
    Through(OpId),
}

/// A question in the source whether a value is `'Z'`, which the hardware answers with no for the
/// elements of a signal.
pub(super) struct Question {
    of: ValueId,
    /// Whether the answer has the static values in it.
    knows_static: bool,
    path: Arc<str>,
    range: (u32, u32),
    text: &'static str,
}

/// The module of each instance.
pub(super) type Callees<'p> = BTreeMap<OpId, &'p Interface>;

pub(super) fn callees<'p>(placed: &'p [(Placed<'_>, OpId)]) -> Callees<'p> {
    placed.iter().map(|(p, op)| (*op, &*p.of)).collect()
}

/// Whether an op gives a value of its own, whose elements are never those of an operand. A kind
/// that is not known to do so counts as one that moves its operands.
fn has_own(kind: OpKind) -> bool {
    match kind {
        OpKind::Freeze
        | OpKind::Add
        | OpKind::Sub
        | OpKind::Mul
        | OpKind::DivU
        | OpKind::DivS
        | OpKind::ModU
        | OpKind::ModS
        | OpKind::Neg
        | OpKind::And
        | OpKind::Or
        | OpKind::Xor
        | OpKind::Not
        | OpKind::AndR
        | OpKind::OrR
        | OpKind::XorR
        | OpKind::Icmp
        | OpKind::ClockGate
        | OpKind::Macc => true,
        OpKind::Input
        | OpKind::Output
        | OpKind::Const
        | OpKind::Undef
        | OpKind::Shl
        | OpKind::ShrU
        | OpKind::ShrS
        | OpKind::Extract
        | OpKind::Concat
        | OpKind::Replicate
        | OpKind::Zext
        | OpKind::Sext
        | OpKind::Shiftx
        | OpKind::Mux
        | OpKind::OnehotMux
        | OpKind::Tristate
        | OpKind::Reg
        | OpKind::Latch
        | OpKind::Inst
        | OpKind::ArrayCreate
        | OpKind::ArrayGet
        | OpKind::ArrayInject
        | OpKind::Bitcast
        | OpKind::Memory
        | OpKind::ReadPort
        | OpKind::WritePort => false,
    }
}

impl Ops<'_> {
    /// `v` as a value that can be only what `keeps` has of [`OFF`] and [`WEAK`]. It is a
    /// placeholder for `v`, which [`Body::resolve`] replaces when it is known what `v` can be.
    /// Static elements stay as they are.
    pub(super) fn only(&mut self, v: ValueId, keeps: u8, at: Place<'_>) -> R<ValueId> {
        let leaves = self.leaves(v, |v| v);
        // For each run of bits whether it needs the placeholder.
        let mut runs: Vec<(bool, u32)> = Vec::new();
        for leaf in leaves {
            let is_open = leaf.of.is_some_and(|v| {
                let is_moved = match self.strips.get(&v) {
                    Some(had) => had & !keeps != 0,
                    None if self.known(v).is_some() => self.traits(v) & !keeps != 0,
                    None => {
                        self.put_in(v).is_some() || !has_own(self.ir.op_kind(self.ir.value_op(v)))
                    }
                };
                is_moved && !self.is_static(v)
            });
            match runs.last_mut() {
                Some((before, width)) if *before == is_open => *width += leaf.width,
                _ => runs.push((is_open, leaf.width)),
            }
        }
        if runs.iter().all(|run| !run.0) {
            return Ok(v);
        }
        let (mut low, mut parts) = (0, Vec::with_capacity(runs.len()));
        for (is_open, width) in runs {
            let mut part = self.extract(v, low, width, at)?;
            if is_open {
                part = self.value(craft_word::OpSpec::Freeze { a: part }, at)?;
                self.strips.insert(part, keeps);
            }
            parts.push(part);
            low += width;
        }
        parts.reverse();
        self.concat(&parts, at)
    }

    /// Another name of `v`, which [`Body::resolve`] replaces by it.
    pub(super) fn stand_in(&mut self, v: ValueId, at: Place<'_>) -> R<ValueId> {
        let name = self.value(craft_word::OpSpec::Freeze { a: v }, at)?;
        self.strips.insert(name, OFF | WEAK);
        Ok(name)
    }

    /// The value that the placeholder `v` of [`Ops::only`] stands for.
    pub(super) fn stripped(&self, v: ValueId) -> Option<ValueId> {
        let is_placeholder = self.strips.contains_key(&v);
        is_placeholder.then(|| self.ir.op_args(self.ir.value_op(v))[0])
    }
}

/// Of a value: it is the one that is looked for.
const ITSELF: u8 = 1;
/// It can be that of an input of the module.
const INPUT: u8 = 2;

/// The moves behind some values of one of [`OFF`] and [`WEAK`], and which of them can be it.
pub(super) struct Trace {
    what: u8,
    at: BTreeMap<Key, u32>,
    keys: Vec<Key>,
    /// The arcs of each node end before its entry.
    ends: Vec<usize>,
    arcs: Vec<u32>,
    can: Vec<u8>,
    /// For each node that can be it, one behind it that is it by itself.
    source: Vec<Option<u32>>,
}

impl Trace {
    fn new(what: u8) -> Self {
        Self {
            what,
            at: BTreeMap::new(),
            keys: Vec::new(),
            ends: Vec::new(),
            arcs: Vec::new(),
            can: Vec::new(),
            source: Vec::new(),
        }
    }

    fn node(&mut self, key: Key) -> u32 {
        let next = id(self.keys.len());
        let at = *self.at.entry(key).or_insert(next);
        if at == next {
            self.keys.push(key);
        }
        at
    }

    fn row(&self, node: usize) -> &[u32] {
        let start = node.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.arcs[start..self.ends[node]]
    }

    fn can(&self, key: Key) -> u8 {
        let at = self.at.get(&key);
        at.map_or(0, |at| self.can[*at as usize])
    }

    /// The values that the moves behind `from` start at or go through.
    fn behind(&self, from: &[Key]) -> BTreeSet<ValueId> {
        let mut found = BTreeSet::new();
        let mut is_seen = vec![false; self.keys.len()];
        let from = from.iter().filter_map(|key| self.at.get(key).copied());
        let mut todo: Vec<u32> = from.collect();
        while let Some(at) = todo.pop() {
            let at = at as usize;
            if !std::mem::replace(&mut is_seen[at], true) {
                if let Key::Value(v) = self.keys[at] {
                    found.insert(v);
                }
                todo.extend(self.row(at));
            }
        }
        found
    }

    /// Gives each node what those that it has an arc to can be.
    fn spread(&mut self) {
        // A component stands after those that it has an arc to.
        let parts = tarjan(self.keys.len(), |at| self.row(at));
        self.source = vec![None; self.keys.len()];
        for part in parts.iter() {
            let (mut all, mut source) = (0, None);
            for &at in part {
                let own = self.can[at as usize];
                if own & ITSELF != 0 {
                    source = source.or(Some(at));
                }
                all |= own;
                for &to in self.row(at as usize) {
                    all |= self.can[to as usize];
                    source = source.or(self.source[to as usize]);
                }
            }
            for &at in part {
                self.can[at as usize] = all;
                self.source[at as usize] = source;
            }
        }
    }
}

/// The traces of [`OFF`] and of [`WEAK`].
pub(super) struct Traces([Trace; 2]);

impl Traces {
    /// What `key` can be whatever the inputs of the module are; nothing for one that is not
    /// followed.
    pub(super) fn of(&self, key: Key) -> u8 {
        self.with(|trace| trace.can(key) & ITSELF != 0)
    }

    /// What `key` can be when an input is it.
    pub(super) fn passes(&self, key: Key) -> u8 {
        self.with(|trace| trace.can(key) & INPUT != 0)
    }

    fn with(&self, is: impl Fn(&Trace) -> bool) -> u8 {
        let all = self.0.iter().filter(|t| is(t));
        all.fold(0, |all, t| all | t.what)
    }

    /// For each of `inputs` what moves from it to one of `to`.
    pub(super) fn moved(&self, inputs: &[ValueId], to: &[Key]) -> Vec<u8> {
        let mut all = vec![0; inputs.len()];
        for trace in &self.0 {
            let found = trace.behind(to);
            for (of, input) in all.iter_mut().zip(inputs) {
                *of |= if found.contains(input) { trace.what } else { 0 };
            }
        }
        all
    }

    /// A value behind `key` that is weak by itself.
    pub(super) fn weak_source(&self, key: Key) -> Option<ValueId> {
        let [_, weak] = &self.0;
        let source = weak.source[*weak.at.get(&key)? as usize]?;
        match weak.keys[source as usize] {
            Key::Value(v) => Some(v),
            Key::Signals(_) | Key::Through(_) => None,
        }
    }
}

impl Given {
    pub(super) fn all(passes: &[u8], merged: &[u8]) -> Vec<Self> {
        let all = passes.iter().zip(merged);
        all.map(|(&passes, &merged)| Self { passes, merged })
            .collect()
    }
}

impl Body<'_, '_> {
    /// What `v` stands for; the values of `merged` and those of [`Ops::only`] stand for
    /// themselves.
    pub(super) fn last(&self, mut v: ValueId, merged: &BTreeMap<ValueId, usize>) -> ValueId {
        // The names of names are followed already, so the way is short.
        while !merged.contains_key(&v)
            && !self.ops.strips.contains_key(&v)
            && let Some(next) = self.replaced.get(&v)
        {
            v = *next;
        }
        v
    }

    /// The output of a module that `v` is, if it is the result of an instance.
    pub(super) fn given<'p>(&self, by: &Callees<'p>, v: ValueId) -> Option<&'p Driven> {
        let op = self.ops.ir.value_op(v);
        let place = v.raw() - self.ops.ir.op_results(op).start;
        by.get(&op)?.sides.outputs.get(place as usize)
    }

    /// Follows the values `from`, and those of `also` only for `'Z'`.
    pub(super) fn traces(
        &self,
        by: &Callees<'_>,
        merges: &Merges,
        from: &[Key],
        also: &[Key],
    ) -> Traces {
        let off: Vec<Key> = from.iter().chain(also).copied().collect();
        Traces([
            self.trace(Trace::new(OFF), by, merges, &off),
            self.trace(Trace::new(WEAK), by, merges, from),
        ])
    }

    fn trace(&self, mut trace: Trace, by: &Callees<'_>, merges: &Merges, from: &[Key]) -> Trace {
        for key in from {
            trace.node(*key);
        }
        let mut next = 0;
        while let Some(key) = trace.keys.get(next).copied() {
            let (own, from) = match key {
                Key::Through(op) => {
                    let args = self.ops.ir.op_args(op).into_iter();
                    let given = by.get(&op).map_or(&[][..], |of| &of.sides.inputs);
                    let args = args.zip(given);
                    let args = args.filter(|(_, given)| given.passes & trace.what != 0);
                    (0, args.map(|(v, _)| Key::Value(v)).collect())
                }
                Key::Value(v) => match merges.drivers_of(v) {
                    Some(drivers) => (0, drivers.map(Key::Value).collect()),
                    None => self.sources(trace.what, by, v),
                },
                Key::Signals(v) if self.ops.is_static(v) => (0, Vec::new()),
                Key::Signals(v) => {
                    let (own, from) = self.sources(trace.what, by, v);
                    let from = from.into_iter().map(|key| match key {
                        Key::Value(v) => self.of_signals(v, &merges.of),
                        key => key,
                    });
                    (own, from.collect())
                }
            };
            for key in from {
                let to = trace.node(match key {
                    Key::Value(v) => Key::Value(self.last(v, &merges.of)),
                    Key::Signals(_) | Key::Through(_) => key,
                });
                trace.arcs.push(to);
            }
            trace.ends.push(trace.arcs.len());
            trace.can.push(own);
            next += 1;
        }
        trace.spread();
        trace
    }

    /// What the signals in `v` bring there. The placeholder of a signal has its value.
    fn of_signals(&self, v: ValueId, merged: &BTreeMap<ValueId, usize>) -> Key {
        let last = self.last(v, merged);
        if last == v && !merged.contains_key(&v) {
            Key::Signals(v)
        } else {
            Key::Value(last)
        }
    }

    /// Whether `v` by itself can be `what`, one of [`OFF`] and [`WEAK`], and what its op moves
    /// there.
    fn sources(&self, what: u8, by: &Callees<'_>, v: ValueId) -> (u8, Vec<Key>) {
        let itself = |is: bool| if is { ITSELF } else { 0 };
        let op = self.ops.ir.value_op(v);
        let mut args = self.ops.ir.op_args(op);
        let kind = self.ops.ir.op_kind(op);
        if let Some(keeps) = self.ops.strips.get(&v) {
            if keeps & what == 0 {
                args.clear();
            }
            return (0, args.into_iter().map(Key::Value).collect());
        }
        let mut own = itself(self.ops.traits(v) & what != 0);
        let from: Vec<ValueId> = match kind {
            _ if let Some(put) = self.ops.put_in(v) => vec![put.base, put.new],
            _ if has_own(kind) => Vec::new(),
            OpKind::Input => {
                own = INPUT;
                Vec::new()
            }
            OpKind::Inst => {
                let driven = self.given(by, v).copied().unwrap_or_default();
                let through = (driven.passes & what != 0).then_some(Key::Through(op));
                return (
                    itself(driven.own & what != 0),
                    through.into_iter().collect(),
                );
            }
            OpKind::Tristate => {
                own = itself(what == OFF);
                vec![args[1]]
            }
            // A register or latch is on, with the strength of its data or its reset value.
            OpKind::Reg | OpKind::Latch if what == OFF => Vec::new(),
            OpKind::Reg => {
                let has_reset = self.ops.ir.reg_shape(op).is_some_and(|r| r.reset.is_some());
                let reset = has_reset.then(|| args[args.len() - 1]);
                [args[1]].into_iter().chain(reset).collect()
            }
            OpKind::Latch | OpKind::Mux | OpKind::OnehotMux => args.split_off(1),
            OpKind::ArrayGet | OpKind::Shiftx | OpKind::Shl | OpKind::ShrU | OpKind::ShrS => {
                args[..1].to_vec()
            }
            OpKind::ArrayInject => vec![args[0], args[2]],
            _ => args,
        };
        (own, from.into_iter().map(Key::Value).collect())
    }

    /// Puts what each placeholder of [`Ops::only`] stands for in its place. One whose value can be
    /// `'Z'` stays an op, since its own driver is on.
    pub(super) fn unstrip(&mut self, merges: &Merges, traces: &Traces) {
        let all: Vec<(ValueId, u8)> = (self.ops.strips.iter()).map(|(v, k)| (*v, *k)).collect();
        for (v, keeps) in all {
            let Some(target) = self.ops.stripped(v) else {
                continue;
            };
            let key = Key::Value(self.last(target, &merges.of));
            if keeps & OFF == 0 && traces.of(key) & OFF != 0 {
                self.ops.strips.remove(&v);
            } else {
                self.replaced.insert(v, target);
            }
        }
    }

    /// Keeps the question whether `of` is `'Z'`, for [`Body::answer`]. With `knows_static` it is
    /// only about the signals in `of`.
    pub(super) fn ask(
        &mut self,
        (of, knows_static): (ValueId, bool),
        at: Place<'_>,
        text: &'static str,
    ) {
        self.questions.push(Question {
            of,
            knows_static,
            path: at.path.clone(),
            range: (at.start, at.end),
            text,
        });
    }

    /// What a question is about.
    pub(super) fn asked(&self, question: &Question, merges: &Merges) -> Key {
        if question.knows_static {
            self.of_signals(question.of, &merges.of)
        } else {
            Key::Value(self.last(question.of, &merges.of))
        }
    }

    /// Notes the questions about values that can be `'Z'`.
    pub(super) fn answer(&mut self, merges: &Merges, traces: &Traces) {
        for question in std::mem::take(&mut self.questions) {
            let key = self.asked(&question, merges);
            if traces.of(key) & OFF != 0 {
                let at = Place {
                    path: &question.path,
                    start: question.range.0,
                    end: question.range.1,
                };
                self.log.note(NoteKind::Comparison, at, question.text);
            }
        }
    }

    /// The place of the weak value that `v` gets, in words, if it is not in the sources at `at`.
    pub(super) fn weak_from(&self, traces: &Traces, v: Key, at: Place<'_>) -> String {
        let source = traces.weak_source(v).map(|v| self.ops.origin(v));
        let span = source.and_then(|v| self.ops.ir.op_span(self.ops.ir.value_op(v)));
        match span {
            Some(s) if s.file != &**at.path || s.start < at.start || s.end > at.end => {
                format!("; the weak value is at {}:{}..{}", s.file, s.start, s.end)
            }
            _ => String::new(),
        }
    }
}
