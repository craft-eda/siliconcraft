//! The signals of a unit: what drives each bit of them, and the values that are read of them.

use craft_core::scc::tarjan;
use craft_word::ValueId;
use downto::design::{ExprId, ExprKind as DesignKind, ObjectId};
use downto::word::{Driven, ExprKind, Item, ItemKind};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::drivers::Shared;
use super::emit::{Place, is_meta};
use super::shape::Shape;
use super::state::is_store;
use super::unit::{Body, id};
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
    /// The item by its position, or after the items the association of a port map.
    pub(super) item: usize,
}

/// A part of a signal.
pub(super) struct Part {
    pub(super) object: u32,
    pub(super) low: u32,
    pub(super) shape: Rc<Shape>,
}

/// A placeholder of a part of what an item drives: the lowest bit in the data of the item.
#[derive(Clone, Copy, Debug)]
pub(super) struct Hole {
    pub(super) low: u32,
    pub(super) width: u32,
    pub(super) placeholder: ValueId,
}

/// A signal or port.
pub(super) struct Net<'a> {
    /// How a message names it.
    pub(super) name: String,
    pub(super) shape: Rc<Shape>,
    pub(super) at: Place<'a>,
    /// The bits that nothing drives keep these, the lowest first.
    pub(super) initial: Vec<u8>,
    /// From the lowest bit up without a gap, when it is closed.
    pieces: Vec<Piece>,
    drivers: Vec<Run>,
    /// Where a read of the signal begins or ends.
    cuts: BTreeSet<u32>,
    /// The values read so far, by the lowest bit and the width.
    read: BTreeMap<(u32, u32), ValueId>,
}

impl<'a> Net<'a> {
    pub(super) fn new(
        name: impl Into<String>,
        shape: Rc<Shape>,
        at: Place<'a>,
        initial: Vec<u8>,
    ) -> Self {
        let name = name.into();
        Self {
            name,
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

    /// Whether something drives a part of the bits and nothing the others.
    pub(super) fn has_gap(&self) -> bool {
        let is_driven = |p: &Piece| p.value.is_some();
        self.pieces.iter().any(is_driven) && !self.pieces.iter().all(is_driven)
    }

    pub(super) fn cut(&mut self, low: u32, width: u32) {
        self.cuts.extend([low, low + width]);
    }
}

impl<'a> Body<'_, 'a> {
    /// The signals that depend on themselves through items without a store, when every signal is
    /// taken whole.
    pub(super) fn cyclic(&self, assigns: &BTreeMap<u32, Vec<ExprId>>) -> BTreeSet<u32> {
        // The nodes are the expressions and then the signals; each has an arc to what it reads.
        let exprs = self.word.exprs.len();
        let mut arcs = Vec::new();
        let mut starts = vec![0];
        let mut operands = Vec::new();
        for expr in &self.word.exprs {
            operands.clear();
            match &expr.kind {
                ExprKind::Design(DesignKind::Object(o)) if o.index() < self.nets.len() => {
                    arcs.push(id(exprs) + o.0);
                }
                // A store drives a state, and ends a cycle.
                kind => kind.operands(&mut operands),
            }
            arcs.extend(operands.iter().map(|e| e.0));
            starts.push(arcs.len());
        }
        for net in 0..self.nets.len() {
            arcs.extend(assigns.get(&id(net)).into_iter().flatten().map(|e| e.0));
            starts.push(arcs.len());
        }
        let row = |node: usize| &arcs[starts[node]..starts[node + 1]];
        let parts = tarjan(exprs + self.nets.len(), row);
        let cycles = parts.iter().filter(|part| part.len() > 1).flatten();
        cycles.filter_map(|n| n.checked_sub(id(exprs))).collect()
    }

    /// Gives every driven bit a placeholder and lists them for each of the `count` drivers. Bits
    /// with several drivers have one for each of them, and one more for what they give. A signal in
    /// `cyclic` is cut where the reads of it begin and end, so that only a cycle through the same
    /// bits stays.
    pub(super) fn close_nets(&mut self, cyclic: &BTreeSet<u32>, count: usize) -> R<Vec<Vec<Hole>>> {
        let mut holes = vec![Vec::new(); count];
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
            let mut count = 0;
            while let Some(first) = drivers.get(count) {
                if first.low > end {
                    pieces.push(Piece {
                        low: end,
                        width: first.low - end,
                        value: None,
                    });
                }
                // The drivers from here on that overlap, each with one before it.
                let from = count;
                let low = first.low;
                end = low;
                let mut inner = BTreeSet::new();
                while let Some(run) = drivers.get(count).filter(|r| count == from || r.low < end) {
                    let to = run.low + run.width;
                    inner.extend([run.low, to]);
                    // A store ends every cycle, and has a value for each of its registers.
                    let item = self.word.items.get(run.item);
                    if let Some(store) = item.filter(|i| is_store(i)) {
                        inner.extend(self.starts(store).into_iter().map(|low| run.low + low));
                    } else if is_cut {
                        inner.extend(cuts.range(run.low + 1..to));
                    }
                    end = end.max(to);
                    count += 1;
                }
                let inner: Vec<u32> = inner.into_iter().collect();
                let of: Vec<(u32, u32)> = inner.windows(2).map(|w| (w[0], w[1] - w[0])).collect();
                let several = self.parts(&drivers[from..count], &of, (&mut holes, at))?;
                for ((low, width), mut of) in of.into_iter().zip(several) {
                    let value = if let [(_, one)] = &*of {
                        *one
                    } else {
                        let placeholder = self.ops.undef(width, at)?;
                        self.shared.push(Shared {
                            object: id(object),
                            low,
                            width,
                            placeholder,
                            drivers: std::mem::take(&mut of),
                        });
                        placeholder
                    };
                    pieces.push(Piece {
                        low,
                        width,
                        value: Some(value),
                    });
                }
            }
            if end < width {
                pieces.push(Piece {
                    low: end,
                    width: width - end,
                    value: None,
                });
            }
            if let Ok(Some(net)) = &mut self.nets[object] {
                net.pieces = pieces;
            }
        }
        Ok(holes)
    }

    /// Gives each of the drivers a placeholder for each of the parts `of` that it drives, and the
    /// drivers of each part with theirs. The parts are in order and without a gap, and a driver
    /// begins and ends with one.
    fn parts(
        &mut self,
        drivers: &[Run],
        of: &[(u32, u32)],
        (holes, at): (&mut [Vec<Hole>], Place<'a>),
    ) -> R<Vec<Vec<(usize, ValueId)>>> {
        let mut all = vec![Vec::new(); of.len()];
        for run in drivers {
            let first = of.partition_point(|(low, _)| *low < run.low);
            let end = of.partition_point(|(low, _)| *low < run.low + run.width);
            for k in first..end {
                let (low, width) = of[k];
                let placeholder = self.ops.undef(width, at)?;
                holes[run.item].push(Hole {
                    low: low - run.low,
                    width,
                    placeholder,
                });
                all[k].push((run.item, placeholder));
            }
        }
        for of in &mut all {
            of.sort_unstable_by_key(|d| d.0);
        }
        Ok(all)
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
        self.off_wires((object, low, width), at)?;
        for piece in pieces.into_iter().rev() {
            let (from, to) = (low.max(piece.low), end.min(piece.low + piece.width));
            let value = match piece.value {
                Some(value) => {
                    let value = self.renamed(value);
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

    /// What a placeholder stands for, if that is known by now, also one of
    /// [`Ops::only`](super::emit::Ops::only). A longer chain of names than this is left to
    /// [`Body::settle`].
    pub(super) fn settled(&self, value: ValueId) -> ValueId {
        self.followed(value, true)
    }

    /// As [`Body::settled`], but a placeholder of [`Ops::only`](super::emit::Ops::only) stands for
    /// itself, since the instances of the module have to see it.
    fn renamed(&self, value: ValueId) -> ValueId {
        self.followed(value, false)
    }

    fn followed(&self, mut value: ValueId, strips: bool) -> ValueId {
        const CHAIN: usize = 64;
        for _ in 0..CHAIN {
            let target = self.ops.stripped(value);
            let next = match target {
                Some(_) if !strips => None,
                _ => self.replaced.get(&value).copied().or(target),
            };
            match next {
                Some(next) => value = next,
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
            let text = format!(
                "signal `{}` is read and has bits that nothing drives",
                net.name
            );
            self.log.note_object(NoteKind::Undriven, at, text);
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
        let settled = match ends(&self.replaced) {
            Ok(settled) => settled,
            Err(placeholder) => return self.refuse_loop(placeholder),
        };
        let done = self.ops.ir.replace_uses_map(&settled);
        self.ops.done(done)?;
        // The store of an array is read as a word, and its elements as those of an array again.
        let casts = ends(&self.ops.casts()).map_err(|_| Stop)?;
        let done = self.ops.ir.replace_uses_map(&casts);
        self.ops.done(done)?;
        let m = self.ops.m;
        let ops = self.ops.ir.ops_of(m).into_iter();
        let logic = ops.filter(|op| {
            !self.ops.ir.op_keep(*op)
                && !matches!(
                    self.ops.ir.op_kind(*op),
                    craft_word::OpKind::Input
                        | craft_word::OpKind::Output
                        | craft_word::OpKind::Inst
                )
        });
        let logic = logic.collect();
        let done = self.ops.ir.kill_unread_among(m, logic);
        self.ops.done(done)
    }

    /// Refuses the signals that drive only each other; `placeholder` is in the chain of them.
    pub(super) fn refuse_loop<T>(&mut self, placeholder: ValueId) -> R<T> {
        let nets = self.nets.iter().filter_map(|n| n.as_ref().ok()?.as_ref());
        let pieces = nets.flat_map(|net| net.pieces.iter().map(|p| (p.value, net.at)));
        let of_signals: BTreeMap<Option<ValueId>, Place<'_>> = pieces.collect();
        // A conversion between two signals has a placeholder too.
        let mut at = Some(placeholder);
        for _ in 0..self.replaced.len() {
            if of_signals.contains_key(&at) {
                break;
            }
            at = at.and_then(|v| self.replaced.get(&v).copied());
        }
        let at = of_signals.get(&at).copied().unwrap_or(self.home);
        self.refuse(at, "signal that is driven by nothing but itself")
    }
}

/// The last value of the chain from each key of `map`, or a key of a chain without an end.
pub(super) fn ends(
    map: &BTreeMap<ValueId, ValueId>,
) -> Result<BTreeMap<ValueId, ValueId>, ValueId> {
    let mut ends: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    for &start in map.keys() {
        let mut path = Vec::new();
        let mut at = start;
        let last = loop {
            if let Some(last) = ends.get(&at) {
                break *last;
            }
            let Some(next) = map.get(&at) else {
                break at;
            };
            path.push(at);
            at = *next;
            if path.len() > map.len() {
                return Err(at);
            }
        };
        ends.extend(path.into_iter().map(|p| (p, last)));
    }
    Ok(ends)
}

/// What the value of an item that stores nothing depends on, for a signal or state of the unit.
pub(super) fn assignment(item: &Item) -> Vec<ExprId> {
    match (&item.target.of, &item.kind) {
        (Driven::Global(_), _) => Vec::new(),
        (_, ItemKind::Assign { data }) => vec![*data],
        (_, ItemKind::Tristate { enable, data, .. }) => vec![*enable, *data],
        _ => Vec::new(),
    }
}
