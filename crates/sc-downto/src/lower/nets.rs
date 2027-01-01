//! The signals of a unit: what drives each bit of them, and the values that are read of them.

use downto::design::{ExprId, ExprKind as DesignKind, ObjectId};
use downto::word::{Driven, ExprKind, Item, ItemKind};
use sc_word::ValueId;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::emit::{Place, is_meta};
use super::shape::Shape;
use super::unit::Body;
use super::{R, Stop};
use crate::NoteKind;

/// A run of bits of a signal.
#[derive(Clone, Copy, Debug)]
struct Piece {
    low: u32,
    width: u32,
    /// An input or a placeholder; `None` for bits that nothing drives.
    value: Option<ValueId>,
}

/// What an item drives: a run of bits of a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Run {
    pub(super) low: u32,
    pub(super) width: u32,
    /// The item, by its position.
    pub(super) item: usize,
}

/// A placeholder of a part of what an item drives: the lowest bit in the data of the item.
#[derive(Clone, Copy, Debug)]
pub(super) struct Hole {
    low: u32,
    width: u32,
    placeholder: ValueId,
}

/// A signal or port.
pub(super) struct Net<'a> {
    pub(super) shape: Rc<Shape>,
    pub(super) at: Place<'a>,
    /// The bits that nothing drives keep these, the lowest first.
    initial: Vec<u8>,
    /// From the lowest bit up without a gap, when it is closed.
    pieces: Vec<Piece>,
    drivers: Vec<Run>,
    /// Where a read of the signal begins or ends.
    cuts: BTreeSet<u32>,
    /// The values read so far, by the lowest bit and the width.
    read: BTreeMap<(u32, u32), ValueId>,
}

impl<'a> Net<'a> {
    pub(super) fn new(shape: Rc<Shape>, at: Place<'a>, initial: Vec<u8>) -> Self {
        Self {
            shape,
            at,
            initial,
            pieces: Vec::new(),
            drivers: Vec::new(),
            cuts: BTreeSet::new(),
            read: BTreeMap::new(),
        }
    }

    /// Adds bits that an input drives.
    pub(super) fn input(&mut self, low: u32, width: u32, value: ValueId) {
        self.pieces.push(Piece {
            low,
            width,
            value: Some(value),
        });
    }

    pub(super) fn drive(&mut self, run: Run) {
        if run.width > 0 {
            self.drivers.push(run);
        }
    }

    pub(super) fn cut(&mut self, low: u32, width: u32) {
        self.cuts.extend([low, low + width]);
    }
}

impl<'a> Body<'_, 'a> {
    /// The signals that depend on themselves through items without a store, when every signal is
    /// taken whole. The graph has the expressions and the signals as nodes and each is visited
    /// once (Tarjan 1972, with a stack of its own).
    pub(super) fn cyclic(&self, assigns: &BTreeMap<u32, Vec<ExprId>>) -> BTreeSet<u32> {
        const NEW: u32 = u32::MAX;
        let exprs = self.word.exprs.len();
        let count = exprs + self.nets.len();
        let (mut index, mut low) = (vec![NEW; count], vec![0u32; count]);
        let mut on_stack = vec![false; count];
        let (mut stack, mut out, mut next) = (Vec::new(), BTreeSet::new(), 0u32);
        let after = |node: usize| -> Vec<usize> {
            let Some(object) = node.checked_sub(exprs) else {
                let kind = &self.word.exprs[node].kind;
                if let ExprKind::Design(DesignKind::Object(o)) = kind {
                    return vec![exprs + o.index()];
                }
                let mut operands = Vec::new();
                kind.operands(&mut operands);
                return operands.iter().map(|e| e.index()).collect();
            };
            let data = u32::try_from(object).ok().and_then(|o| assigns.get(&o));
            data.into_iter().flatten().map(|e| e.index()).collect()
        };
        for root in assigns.keys().map(|net| exprs + *net as usize) {
            if index[root] != NEW {
                continue;
            }
            // A node with the nodes after it that are left.
            let mut path: Vec<(usize, Vec<usize>)> = vec![(root, after(root))];
            (index[root], low[root], on_stack[root]) = (next, next, true);
            next += 1;
            stack.push(root);
            while let Some((node, left)) = path.last_mut() {
                let node = *node;
                let Some(to) = left.pop() else {
                    path.pop();
                    if let Some((above, _)) = path.last() {
                        low[*above] = low[*above].min(low[node]);
                    }
                    if low[node] == index[node] {
                        let from = stack.iter().rposition(|n| *n == node).unwrap_or(0);
                        let part = stack.split_off(from);
                        for n in &part {
                            on_stack[*n] = false;
                        }
                        if part.len() > 1 {
                            let nets = part.iter().filter_map(|n| n.checked_sub(exprs));
                            out.extend(nets.filter_map(|n| u32::try_from(n).ok()));
                        }
                    }
                    continue;
                };
                if index[to] == NEW {
                    (index[to], low[to], on_stack[to]) = (next, next, true);
                    next += 1;
                    stack.push(to);
                    path.push((to, after(to)));
                } else if on_stack[to] {
                    low[node] = low[node].min(index[to]);
                }
            }
        }
        out
    }

    /// Gives every driven bit a placeholder and lists them for each item. A signal in `cyclic` is
    /// cut where the reads of it begin and end, so that only a cycle through the same bits stays.
    pub(super) fn close_nets(&mut self, cyclic: &BTreeSet<u32>) -> R<Vec<Vec<Hole>>> {
        let mut holes = vec![Vec::new(); self.word.items.len()];
        for object in 0..self.nets.len() {
            let Ok(Some(net)) = &mut self.nets[object] else {
                continue;
            };
            let (width, at) = (net.shape.width(), net.at);
            let mut drivers = std::mem::take(&mut net.drivers);
            drivers.sort_unstable();
            let cuts = std::mem::take(&mut net.cuts);
            let is_cut = u32::try_from(object).is_ok_and(|o| cyclic.contains(&o));
            if !net.pieces.is_empty() {
                // An input port: nothing in the unit drives it.
                continue;
            }
            let mut end = 0;
            let mut pieces = Vec::with_capacity(drivers.len());
            let mut is_several = false;
            for run in drivers {
                if run.low < end {
                    is_several = true;
                    continue;
                }
                if run.low > end {
                    pieces.push(Piece {
                        low: end,
                        width: run.low - end,
                        value: None,
                    });
                }
                end = run.low + run.width;
                let mut low = run.low;
                let inner = cuts.range(run.low + 1..end).copied().filter(|_| is_cut);
                for next in inner.chain([end]) {
                    let width = next - low;
                    let placeholder = self.ops.undef(width, at)?;
                    pieces.push(Piece {
                        low,
                        width,
                        value: Some(placeholder),
                    });
                    holes[run.item].push(Hole {
                        low: low - run.low,
                        width,
                        placeholder,
                    });
                    low = next;
                }
            }
            if end < width {
                pieces.push(Piece {
                    low: end,
                    width: width - end,
                    value: None,
                });
            }
            if is_several {
                let name = &self.du.unit.objects[object].name;
                let text = format!("signal `{name}` with several drivers");
                self.log.report(at, text);
            }
            if let Ok(Some(net)) = &mut self.nets[object] {
                net.pieces = pieces;
            }
        }
        Ok(holes)
    }

    /// The signal `id`, or its refusal at the use `at`.
    pub(super) fn net(&mut self, id: ObjectId, at: Place<'_>) -> R<&mut Net<'a>> {
        if let Some(Err(why)) = self.nets.get(id.index()) {
            let why = why.clone();
            return self.refuse(at, why);
        }
        // Reborrowed, because the refusal needs the whole body.
        if !matches!(self.nets.get(id.index()), Some(Ok(Some(_)))) {
            let name = &self.word.object(self.du, id).name;
            return self.refuse(at, format!("object `{name}` in an expression"));
        }
        match &mut self.nets[id.index()] {
            Ok(Some(net)) => Ok(net),
            _ => Err(Stop),
        }
    }

    /// The `width` bits of a signal from bit `low` up.
    pub(super) fn read(&mut self, object: u32, low: u32, width: u32, at: Place<'_>) -> R<ValueId> {
        let Some(Ok(Some(net))) = self.nets.get(object as usize) else {
            return Err(Stop);
        };
        if let Some(value) = net.read.get(&(low, width)) {
            return Ok(*value);
        }
        let end = low + width;
        let first = net.pieces.partition_point(|p| p.low + p.width <= low);
        let last = net.pieces.partition_point(|p| p.low < end);
        let pieces: Vec<Piece> = net.pieces[first..last].to_vec();
        let mut parts = Vec::with_capacity(pieces.len());
        for piece in pieces.into_iter().rev() {
            let (from, to) = (low.max(piece.low), end.min(piece.low + piece.width));
            let value = match piece.value {
                Some(value) => {
                    let value = self.settled(value);
                    self.ops.extract(value, from - piece.low, to - from, at)?
                }
                None => self.undriven(object, from, to)?,
            };
            parts.push(value);
        }
        let value = self.ops.concat(&parts, at)?;
        if let Some(Ok(Some(net))) = self.nets.get_mut(object as usize) {
            net.read.insert((low, width), value);
        }
        Ok(value)
    }

    /// What a placeholder stands for, if that is known by now. A longer chain of names than this is
    /// left to [`Body::settle`].
    fn settled(&self, mut value: ValueId) -> ValueId {
        const CHAIN: usize = 64;
        for _ in 0..CHAIN {
            match self.replaced.get(&value) {
                Some(next) => value = *next,
                None => break,
            }
        }
        value
    }

    /// Bits that no item drives keep their initial value (IEEE 1076-2008 14.7.3.4).
    fn undriven(&mut self, object: u32, from: u32, to: u32) -> R<ValueId> {
        let Some(Ok(Some(net))) = self.nets.get(object as usize) else {
            return Err(Stop);
        };
        let at = net.at;
        let cells = net.initial[from as usize..to as usize].to_vec();
        if cells.iter().any(|c| is_meta(*c)) {
            let name = &self.du.unit.objects[object as usize].name;
            let text = format!("signal `{name}` is read and has bits that nothing drives");
            self.log.note(NoteKind::Undriven, at, text);
        }
        // The value of a signal is not static, so its cells are bits of the hardware.
        self.ops.driven(&cells, at)
    }

    /// Puts the bits of `data`, the value of an item, in the place of its placeholders.
    pub(super) fn fill(&mut self, holes: &[Hole], data: ValueId, at: Place<'_>) -> R<()> {
        for hole in holes {
            let value = self.ops.extract(data, hole.low, hole.width, at)?;
            self.replaced.insert(hole.placeholder, value);
        }
        Ok(())
    }

    /// Replaces the placeholders and drops what nothing reads in the end.
    pub(super) fn settle(&mut self) -> R<()> {
        // A placeholder can stand for another one: the signal is a second name of that signal.
        let mut settled: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        for &start in self.replaced.keys() {
            let mut path = Vec::new();
            let mut at = start;
            let last = loop {
                if let Some(last) = settled.get(&at) {
                    break *last;
                }
                let Some(next) = self.replaced.get(&at) else {
                    break at;
                };
                path.push(at);
                at = *next;
                if path.len() > self.replaced.len() {
                    return self.refuse_loop(at);
                }
            };
            settled.extend(path.into_iter().map(|p| (p, last)));
        }
        let done = self.ops.ir.replace_uses_map(&settled);
        self.ops.done(done)?;
        let m = self.ops.m;
        let ops = self.ops.ir.ops_of(m).into_iter();
        let logic = ops.filter(|op| {
            !matches!(
                self.ops.ir.op_kind(*op),
                sc_word::OpKind::Input | sc_word::OpKind::Output
            )
        });
        let logic = logic.collect();
        let done = self.ops.ir.kill_unread_among(m, logic);
        self.ops.done(done)
    }

    /// Refuses the signals that drive only each other; `placeholder` is of one of them.
    fn refuse_loop(&mut self, placeholder: ValueId) -> R<()> {
        let is_it = |net: &&Net<'_>| net.pieces.iter().any(|p| p.value == Some(placeholder));
        let nets = self.nets.iter().filter_map(|n| n.as_ref().ok()?.as_ref());
        let at = nets.clone().find(is_it).map_or(self.home, |net| net.at);
        self.refuse(at, "signal that is driven by nothing but itself")
    }
}

/// The signal and the data of an item that is an assignment.
pub(super) fn assignment(item: &Item) -> Option<(ObjectId, ExprId)> {
    match (&item.target.of, &item.kind) {
        (Driven::Object(object), ItemKind::Assign { data }) => Some((*object, *data)),
        _ => None,
    }
}
