//! What a unit stores: registers, latches, and the variables that keep their value.
//!
//! A variable that keeps its value is a signal that only its process knows, so it has a [`Net`]
//! after those of the objects. The value that a store keeps is what it drives: the placeholders
//! of its item. An expression with that value can be shared by several stores, so each of them
//! makes it for itself.

use craft_core::copy_name::distinct_names;
use craft_word::{
    Bits, NameStep, OpKind, OpSpec, Reset, ResetKind, ValueId, name_of_bits, quote_name,
};
use downto::design::{DesignUnit, ExprId, ObjectId, ProcessOrigin, TypeId};
use downto::word::{
    Arm, Clock, Driven, Edge, EdgeDirection, ExprKind, Initial, Item, ItemKind, StateId, WordUnit,
};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::emit::{Leaf, Place, is_meta};
use super::expr::{Copied, Node, Val};
use super::nets::{Hole, Net};
use super::shape::{Entry, Shape};
use super::trace::WEAK;
use super::unit::{Body, id};
use super::{R, Stop};
use crate::NoteKind;
use crate::vhdl::{ordinals, prefix};

/// What the stores of a unit share.
pub(super) struct Stores {
    /// The place of the first state among the nets.
    first: u32,
    /// For each expression, whether it has the value that a store keeps.
    is_held: Vec<bool>,
    /// The value that the store in hand keeps.
    held: Option<Val>,
    /// While it is worked out which bits of a latch its data writes: a number of bits that each
    /// write to a part of it has or leaves out together, from a multiple of it up.
    pub(super) unit: Option<u32>,
    /// For each region, which block of its `for` generate statement it is.
    pub(super) ordinals: Vec<usize>,
    /// For each process, how many process statements are before it in the order of elaboration,
    /// where the processes of a block come before the blocks in it. A concurrent statement has no
    /// variable that stores.
    statements: Vec<usize>,
    /// The name of each signal and variable that stores, with no step to a part of it.
    names: BTreeMap<ObjectId, String>,
}

/// What an asynchronous branch does with a bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Forced {
    /// It keeps the bit.
    Hold,
    /// It sets or clears it; `None` for a metavalue. The value is that of a weak one.
    To(Option<bool>, Option<ValueId>),
}

/// The asynchronous branches of a register, with the bits of the register in each, the lowest
/// first.
struct Branches {
    conditions: Vec<ValueId>,
    forced: Vec<Vec<Forced>>,
}

/// A register without its data.
struct Control<'i, 'a> {
    item: &'i Item,
    clock: ValueId,
    branches: Branches,
    at: Place<'a>,
}

/// When the branches set a bit and when they keep it, by which of them do the one and the other.
type Conditions = BTreeMap<Vec<bool>, (Option<ValueId>, Option<ValueId>)>;

impl Stores {
    pub(super) fn new(du: &DesignUnit, word: &WordUnit) -> Self {
        let mut is_held: Vec<bool> = Vec::with_capacity(word.exprs.len());
        let mut operands = Vec::new();
        for expr in &word.exprs {
            operands.clear();
            expr.kind.operands(&mut operands);
            let is_user = operands.iter().any(|o| is_held[o.index()]);
            is_held.push(is_user || matches!(expr.kind, ExprKind::Hold));
        }
        Self {
            first: 0,
            is_held,
            held: None,
            unit: None,
            ordinals: ordinals(&du.unit.regions),
            statements: du
                .unit
                .processes
                .iter()
                .scan(0, |count, process| {
                    let before = *count;
                    *count += usize::from(process.origin == ProcessOrigin::Process);
                    Some(before)
                })
                .collect(),
            names: BTreeMap::new(),
        }
    }

    /// Whether expression `i` has the value that a store keeps.
    pub(super) fn is_held(&self, i: usize) -> bool {
        self.is_held[i]
    }

    /// The place of a state among the nets.
    pub(super) fn net(&self, state: StateId) -> u32 {
        self.first + state.0
    }
}

/// Whether an item is a register or latch.
pub(super) fn is_store(item: &Item) -> bool {
    matches!(
        item.kind,
        ItemKind::Register { .. } | ItemKind::Latch { .. }
    )
}

/// The expressions that an item uses, and what of each becomes that of a signal.
pub(super) fn used(item: &Item) -> Vec<(ExprId, Copied)> {
    use Copied::{Nothing, Whole};
    if matches!(item.target.of, Driven::Global(_)) {
        return Vec::new();
    }
    match &item.kind {
        ItemKind::Assign { data } => vec![(*data, Whole)],
        ItemKind::Register {
            asynchronous,
            clocks,
            ..
        } => {
            let arms = asynchronous.iter();
            let arms = arms.flat_map(|a| [(a.condition, Nothing), (a.value, Whole)]);
            let clocks = clocks.iter();
            let clocks = clocks.flat_map(|c| [(c.edge.clock, Nothing), (c.data, Whole)]);
            arms.chain(clocks).collect()
        }
        ItemKind::Latch { enable, data, .. } | ItemKind::Tristate { enable, data, .. } => {
            vec![(*enable, Nothing), (*data, Whole)]
        }
    }
}

impl<'a> Body<'_, 'a> {
    /// Adds the nets of the states, and names what stores and the instances.
    pub(super) fn declare_states(&mut self) {
        self.name_cells();
        self.stores.first = id(self.nets.len());
        for state in &self.word.states {
            let name = self.word.object(self.du, state.variable).name.as_str();
            let net = match self.types.get(state.ty.index()) {
                Some(Entry::Known(shape)) => {
                    let (shape, at) = (Rc::clone(shape), self.place(state.span));
                    // An item drives all of it.
                    Ok(Some(Net::new(name, shape, at, Vec::new())))
                }
                Some(Entry::Bad(why)) => Err(format!("variable `{name}`: {why}")),
                _ => Err(format!("variable `{name}`: open index range")),
            };
            self.nets.push(net);
        }
    }

    /// A signal and an instance have the labels of the blocks around them before the name, and a
    /// variable the number of its process. A label can read as another one or as such a number,
    /// so of several stores and instances with one name the first has it, and each other one that
    /// of a copy. The stores come first, then the instances, each in the order of elaboration.
    fn name_cells(&mut self) {
        let mut own: BTreeMap<ObjectId, String> = BTreeMap::new();
        for item in &self.word.items {
            if !is_store(item) {
                continue;
            }
            let (id, process) = match item.target.of {
                Driven::Object(object) => (object, None),
                Driven::State(state) => {
                    let state = &self.word.states[state.index()];
                    (state.variable, Some(state.process))
                }
                Driven::Global(_) => continue,
            };
            own.entry(id).or_insert_with(|| {
                let of = self.word.object(self.du, id);
                if let Some(process) = process {
                    let number = self.stores.statements[process.index()];
                    return format!("p{number}${}", of.name);
                }
                let blocks = prefix(&self.du.unit.regions, &self.stores.ordinals, of.region);
                format!("{blocks}{}", of.name)
            });
        }
        let placed = &mut self.links.placed;
        let all: Vec<&str> = (own.values().map(String::as_str))
            .chain(placed.iter().map(|p| p.name.as_str()))
            .collect();
        let mut names = distinct_names(&all, |_| false).into_iter();
        for (name, new) in own.values_mut().zip(names.by_ref()) {
            *name = new;
        }
        for (placed, new) in placed.iter_mut().zip(names) {
            placed.name = new;
        }
        self.stores.names = own;
    }

    /// Gives `q`, a register or latch of `item`, the flag when what it holds has the attribute
    /// `keep`.
    fn keep(&mut self, item: &Item, q: ValueId) -> R<()> {
        let Some((_, held)) = self.holder(item).and_then(|o| self.kept.get_mut(&o)) else {
            return Ok(());
        };
        *held += self.ops.ir.value_width(q);
        let done = self.ops.ir.set_op_keep(self.ops.ir.value_op(q), true);
        self.ops.done(done)
    }

    /// Notes each signal and variable with the attribute `keep` that no register or latch holds,
    /// or only a part of it.
    pub(super) fn note_kept(&mut self) {
        for (&object, &(at, held)) in &self.kept {
            let object = self.word.object(self.du, object);
            let shape = object.ty.known().and_then(|ty| self.types.get(ty.index()));
            let name = &object.name;
            let text = match shape {
                Some(Entry::Known(shape)) if held > 0 && held >= shape.width() => continue,
                _ if held > 0 => format!(
                    "a register or latch holds only a part of `{name}`, so its attribute `keep` has \
                     no effect on the rest"
                ),
                _ => format!(
                    "no register or latch holds `{name}`, so its attribute `keep` has no effect"
                ),
            };
            self.log.note_object(NoteKind::Ignored, at, text);
        }
    }

    /// The lowest bit of each register of an item but the first one.
    pub(super) fn starts(&self, item: &Item) -> Vec<u32> {
        match self.types.get(item.ty.index()) {
            Some(Entry::Known(shape)) => parts(shape).iter().skip(1).map(|p| p.0).collect(),
            _ => Vec::new(),
        }
    }

    /// The value of a state: that of its net.
    pub(super) fn state(&mut self, state: StateId, at: Place<'_>) -> R<Val> {
        let object = self.stores.net(state);
        match self.nets.get(object as usize) {
            Some(Ok(Some(net))) => {
                let shape = Rc::clone(&net.shape);
                Ok(Val::new(Node::Net { object, low: 0 }, shape))
            }
            Some(Err(why)) => {
                let why = why.clone();
                self.refuse(at, why)
            }
            _ => Err(Stop),
        }
    }

    /// The value that the store in hand keeps.
    pub(super) fn held(&mut self, ty: TypeId, at: Place<'_>) -> R<Val> {
        let Some(val) = self.stores.held.clone() else {
            return self.refuse(at, "value that is kept without a store");
        };
        let shape = self.typed(ty, val.shape.dim(), at)?;
        self.fit_to(&val, &shape, at)
    }

    /// Puts the value of a register or latch in the place of what it drives.
    pub(super) fn store(&mut self, item: &Item, holes: &[Hole]) -> R<()> {
        let at = self.item_place(item);
        let shape = self.typed(item.ty, None, at)?;
        if shape.width() == 0 {
            return Ok(());
        }
        let parts: Vec<ValueId> = holes.iter().rev().map(|h| h.placeholder).collect();
        let width: u32 = parts.iter().map(|p| self.ops.width(*p)).sum();
        if width != shape.width() {
            // Another item or an input has the rest, and the refusal is reported.
            return Err(Stop);
        }
        let (value, initial) = match &item.kind {
            ItemKind::Register {
                asynchronous,
                clocks,
                initial,
            } => {
                let held = self.ops.concat(&parts, at)?;
                let value = self.register(item, asynchronous, clocks, (held, &shape))?;
                (value, initial)
            }
            ItemKind::Latch {
                enable,
                data,
                initial,
            } => {
                if matches!(self.get(*enable)?.node, Node::Number(0)) {
                    let value = self.constant_store(item, initial, &shape, at)?;
                    return self.fill(holes, value, at);
                }
                (self.latch(item, *enable, *data, &shape)?, initial)
            }
            ItemKind::Assign { .. } | ItemKind::Tristate { .. } => return Err(Stop),
        };
        if initial.given {
            let text = format!(
                "the initial value of `{}` has no effect: a register or latch starts unknown",
                self.called(item)
            );
            self.log.note_object(NoteKind::Ignored, at, text);
        }
        self.fill(holes, value, at)
    }

    /// The value of a latch that is never open.
    fn constant_store(
        &mut self,
        item: &Item,
        initial: &Initial,
        shape: &Rc<Shape>,
        at: Place<'_>,
    ) -> R<ValueId> {
        let cells = shape.cells(&initial.value);
        let cells = cells.or_else(|e| self.refuse(at, e))?;
        if cells.iter().any(|c| is_meta(*c)) {
            let text = format!("`{}` has bits that nothing changes", self.called(item));
            self.log.note_object(NoteKind::Undriven, at, text);
        }
        self.ops.driven(&cells, at)
    }

    /// `if enable then s := data; end if;` Where the data keeps bits, a latch is open only for
    /// those that it writes.
    fn latch(
        &mut self,
        item: &Item,
        enable: ExprId,
        data: ExprId,
        shape: &Rc<Shape>,
    ) -> R<ValueId> {
        let at = self.item_place(item);
        let en = self.get(enable)?;
        let en = self.word_of(&en, at)?;
        let whole = shape.width();
        if !self.stores.is_held(data.index()) {
            let d = self.get(data)?;
            let d = self.bits_of(&d, shape, at)?;
            return self.one_latch(item, (0, whole), (en, d), at);
        }
        let (kept, unit) = self.kept_bits(data, shape, at)?;
        // What a latch gets while it is closed has no effect.
        let free = self.ops.undef(whole, at)?;
        let d = self.data(data, free, shape, at)?;
        let mut latches = Vec::with_capacity((whole / unit) as usize);
        for low in (0..whole).step_by(unit as usize) {
            let kept = self.ops.extract(kept, low, 1, at)?;
            let written = self.ops.not(kept, at)?;
            let en = self.ops.nary(OpKind::And, &[en, written], at)?;
            let d = self.ops.extract(d, low, unit, at)?;
            latches.push(self.one_latch(item, (low, unit), (en, d), at)?);
        }
        latches.reverse();
        self.ops.concat(&latches, at)
    }

    /// The latch of the `width` bits from bit `low` up of an item.
    fn one_latch(
        &mut self,
        item: &Item,
        (low, width): (u32, u32),
        (en, d): (ValueId, ValueId),
        at: Place<'_>,
    ) -> R<ValueId> {
        let name = self.stored_name(item, low, width, None, at)?;
        let name = name.as_str();
        let q = self.ops.value(OpSpec::Latch { name, en, d }, at)?;
        self.keep(item, q)?;
        Ok(q)
    }

    /// The bits of the expression `data` of a store whose value is `held`.
    fn data(
        &mut self,
        data: ExprId,
        held: ValueId,
        shape: &Rc<Shape>,
        at: Place<'_>,
    ) -> R<ValueId> {
        let made = self.hold(&[data], Val::new(Node::Word(held), Rc::clone(shape)));
        let word = self.get(data).and_then(|d| self.bits_of(&d, shape, at));
        for i in made {
            self.made[i] = None;
        }
        self.stores.held = None;
        word
    }

    /// Which bits the data of a latch keeps, as a value with a 1 for each, and a number of bits
    /// that are all written or all kept, from each multiple of it up.
    ///
    /// The data is worked out with ones for the value that the latch keeps and zeros for each one
    /// that it gets, so a 1 is a bit that is kept.
    fn kept_bits(&mut self, data: ExprId, shape: &Rc<Shape>, at: Place<'_>) -> R<(ValueId, u32)> {
        if !self.stays(data) {
            return self.refuse(at, "latch that reads its own value while it is open");
        }
        let ones = self.ops.bits(shape.width(), |_| true, at)?;
        self.stores.unit = Some(shape.width());
        let kept = self.data(data, ones, shape, at);
        let unit = self.stores.unit.take().unwrap_or(1);
        Ok((kept?, unit))
    }

    /// Whether each element that the data of a latch keeps stays in its place, and nothing else
    /// reads one.
    fn stays(&self, data: ExprId) -> bool {
        let is_held = |e: &ExprId| self.stores.is_held(e.index());
        let (mut seen, mut operands) = (BTreeSet::new(), Vec::new());
        let mut todo = vec![data];
        while let Some(expr) = todo.pop() {
            if !is_held(&expr) || !seen.insert(expr.index()) {
                continue;
            }
            let kind = &self.word.exprs[expr.index()].kind;
            let before = todo.len();
            match kind {
                ExprKind::Hold => {}
                ExprKind::Update { base, .. } => todo.push(*base),
                ExprKind::Select { arms, otherwise } => {
                    todo.extend(arms.iter().map(|arm| arm.value).chain([*otherwise]));
                }
                ExprKind::Case { alternatives, .. } => {
                    todo.extend(alternatives.iter().map(|a| a.value));
                }
                _ => return false,
            }
            operands.clear();
            kind.operands(&mut operands);
            let held = operands.iter().filter(|e| is_held(e)).count();
            if held > todo[before..].iter().filter(|e| is_held(e)).count() {
                return false;
            }
        }
        true
    }

    /// The value of an operand that gives bits to the value of its user: zeros while it is worked
    /// out which bits a latch keeps, if it is not what the latch keeps.
    pub(super) fn copied_of(&mut self, id: ExprId, at: Place<'_>) -> R<Val> {
        let val = self.get(id)?;
        if self.stores.unit.is_none() || self.stores.is_held(id.index()) {
            return Ok(val);
        }
        let node = match val.node {
            Node::Number(_) => Node::Number(0),
            Node::Null => Node::Null,
            Node::Word(_) | Node::Net { .. } => {
                Node::Word(self.ops.number(0, val.shape.width(), at)?)
            }
        };
        Ok(Val { node, ..val })
    }

    /// `if c1 then s := v1; elsif EDGE then s := data; end if;`
    fn register(
        &mut self,
        item: &Item,
        arms: &[Arm],
        clocks: &[Clock],
        (held, shape): (ValueId, &Rc<Shape>),
    ) -> R<ValueId> {
        let at = self.item_place(item);
        let [clock] = clocks else {
            return self.refuse(at, "register with several clocks");
        };
        if clock.driven {
            let text = "the delta cycles between a clock and the signal that it is made from have \
                        no effect on the logic";
            self.log
                .note(NoteKind::Ignored, self.place(clock.span), text);
        }
        let mut roots: Vec<ExprId> = arms.iter().map(|a| a.value).collect();
        roots.push(clock.data);
        let made = self.hold(&roots, Val::new(Node::Word(held), Rc::clone(shape)));
        let control = self.control(item, arms, &clock.edge, (held, shape));
        let data = self.get(clock.data);
        let data = data.and_then(|data| self.bits_of(&data, shape, at));
        for i in made {
            self.made[i] = None;
        }
        self.stores.held = None;
        let (control, data) = (control?, data?);

        let mut conditions = Conditions::new();
        let mut values = Vec::new();
        for (low, part) in parts(shape) {
            let runs = control.branches.runs(low, part.width());
            let elem = match (&*part, &*runs) {
                (Shape::Array { elem, .. }, [_]) => Some(elem.width()),
                _ => None,
            };
            for (low, width) in runs {
                let run = (low, width, elem);
                values.push(self.flip_flop(&control, run, (held, data), &mut conditions)?);
            }
        }
        values.reverse();
        self.ops.concat(&values, at)
    }

    /// Makes the expressions below `roots` that have the value `held` which the store in hand
    /// keeps, and lists them.
    fn hold(&mut self, roots: &[ExprId], held: Val) -> Vec<usize> {
        self.stores.held = Some(held);
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        let mut operands = roots.to_vec();
        while let Some(expr) = operands.pop() {
            if self.stores.is_held(expr.index()) && seen.insert(expr.index()) {
                self.word.exprs[expr.index()].kind.operands(&mut operands);
                found.push(expr.index());
            }
        }
        // An operand stands before its user.
        found.sort_unstable();
        for i in &found {
            self.made_or_make(ExprId(id(*i)));
        }
        found
    }

    /// The clock and the asynchronous branches of a register with the value `held`.
    fn control<'i>(
        &mut self,
        item: &'i Item,
        arms: &[Arm],
        edge: &Edge,
        (held, shape): (ValueId, &Rc<Shape>),
    ) -> R<Control<'i, 'a>> {
        let at = self.item_place(item);
        let clock = self.get(edge.clock)?;
        let mut clock = self.word_of(&clock, at)?;
        if edge.direction == EdgeDirection::Falling {
            clock = self.ops.not(clock, at)?;
        }
        let mut branches = Branches {
            conditions: Vec::with_capacity(arms.len()),
            forced: Vec::with_capacity(arms.len()),
        };
        let own: Vec<(Option<ValueId>, u32)> = if arms.is_empty() {
            Vec::new()
        } else {
            let leaves = self.ops.leaves(held, |v| self.settled(v));
            let bits = leaves.iter();
            bits.flat_map(|l| (0..l.width).map(|i| (l.of, l.low + i)))
                .collect()
        };
        for arm in arms {
            let condition = self.get(arm.condition)?;
            branches.conditions.push(self.word_of(&condition, at)?);
            let value = self.get(arm.value)?;
            let value = self.bits_of(&value, shape, at)?;
            branches.forced.push(self.forced(value, &own, at)?);
        }
        Ok(Control {
            item,
            clock,
            branches,
            at,
        })
    }

    /// The bits of `val` as a value of `shape`.
    fn bits_of(&mut self, val: &Val, shape: &Rc<Shape>, at: Place<'_>) -> R<ValueId> {
        let val = self.fit_to(val, shape, at)?;
        self.sized(&val, shape, at)
    }

    /// What `value` of an asynchronous branch does with each bit of a register, which has the bits
    /// `own` itself.
    fn forced(
        &mut self,
        value: ValueId,
        own: &[(Option<ValueId>, u32)],
        at: Place<'_>,
    ) -> R<Vec<Forced>> {
        let mut out = Vec::with_capacity(own.len());
        let mut constants: BTreeMap<ValueId, Option<Bits>> = BTreeMap::new();
        for Leaf { of, low, width } in self.ops.leaves(value, |v| self.settled(v)) {
            let Some(v) = of else {
                out.extend((0..width).map(|_| Forced::To(Some(false), None)));
                continue;
            };
            let constant = constants.entry(v).or_insert_with(|| self.ops.known(v));
            if let Some(bits) = constant {
                let weak = (self.ops.traits(v) & WEAK != 0).then_some(v);
                out.extend((low..low + width).map(|i| Forced::To(Some(bits.bit(i)), weak)));
            } else if self.ops.is_undefined(v) {
                out.extend((0..width).map(|_| Forced::To(None, None)));
            } else if (0..width).all(|i| own.get(out.len() + i as usize) == Some(&(of, low + i))) {
                out.extend((0..width).map(|_| Forced::Hold));
            } else {
                return self.refuse(at, "asynchronous value that is not constant");
            }
        }
        Ok(out)
    }

    /// The register of a run of bits with the same branches: its value, as a word. With the width
    /// of an element it is a register of an array.
    fn flip_flop(
        &mut self,
        control: &Control<'_, 'a>,
        (low, width, elem): (u32, u32, Option<u32>),
        (held, data): (ValueId, ValueId),
        known: &mut Conditions,
    ) -> R<ValueId> {
        let at = control.at;
        let branches = &control.branches;
        let of_first = branches.keeps(low);
        let (forces, keeps) = if let Some(found) = known.get(&of_first) {
            *found
        } else {
            let found = self.conditions(&branches.conditions, &of_first, at)?;
            known.insert(of_first, found);
            found
        };
        let mut d = self.ops.extract(data, low, width, at)?;
        if let Some(keeps) = keeps {
            let held = self.ops.extract(held, low, width, at)?;
            d = self.ops.mux(keeps, [held, d], at)?;
        }
        let value = self.reset_value(branches, low, width, at)?;
        let reset = match forces {
            None => None,
            Some(signal) => {
                let bits = &self.ops.pack(width, |i| value[i as usize])?;
                let spec = match elem {
                    Some(elem) => OpSpec::ConstArray { bits, elem },
                    None => OpSpec::Const(bits),
                };
                let value = self.ops.value(spec, at)?;
                let bits = low as usize..(low + width) as usize;
                let mut of_bits = branches.forced.iter().flat_map(|f| &f[bits.clone()]);
                if let Some(weak) = of_bits.find_map(|forced| match forced {
                    Forced::To(_, weak) => *weak,
                    Forced::Hold => None,
                }) {
                    self.ops.hide(value, WEAK, weak);
                }
                let kind = ResetKind::Async;
                Some(Reset {
                    kind,
                    signal,
                    value,
                })
            }
        };
        if let Some(elem) = elem {
            d = self.ops.rows(d, elem, at)?;
        }
        let name = self.stored_name(control.item, low, width, elem, at)?;
        let spec = OpSpec::Reg {
            name: &name,
            clk: control.clock,
            d,
            en: None,
            reset,
        };
        let q = self.ops.value(spec, at)?;
        self.keep(control.item, q)?;
        match elem {
            Some(_) => self.ops.flat(q, at),
            None => Ok(q),
        }
    }

    /// When the branches set a bit, and when they keep it: a branch counts where no branch before
    /// it does. The reset of a register comes first, so for the other condition only the
    /// branches that keep the bit count.
    fn conditions(
        &mut self,
        conditions: &[ValueId],
        keeps: &[bool],
        at: Place<'_>,
    ) -> R<(Option<ValueId>, Option<ValueId>)> {
        let (mut set, mut kept): (Vec<ValueId>, Vec<ValueId>) = (Vec::new(), Vec::new());
        for (&condition, &keep) in conditions.iter().zip(keeps) {
            if keep {
                kept.push(condition);
            } else if let Some(before) = self.any(&kept, at)? {
                let is_first = self.ops.not(before, at)?;
                set.push(self.ops.nary(OpKind::And, &[condition, is_first], at)?);
            } else {
                set.push(condition);
            }
        }
        Ok((self.any(&set, at)?, self.any(&kept, at)?))
    }

    fn any(&mut self, of: &[ValueId], at: Place<'_>) -> R<Option<ValueId>> {
        Ok(match of {
            [] => None,
            [one] => Some(*one),
            _ => Some(self.ops.nary(OpKind::Or, of, at)?),
        })
    }

    /// The bits that the branches set a run of bits to. The hardware has one value for a bit.
    fn reset_value(
        &mut self,
        branches: &Branches,
        low: u32,
        width: u32,
        at: Place<'_>,
    ) -> R<Vec<bool>> {
        let mut value = Vec::with_capacity(width as usize);
        let mut is_undefined = false;
        for i in low as usize..(low + width) as usize {
            let mut bit = None;
            let mut is_forced = false;
            for forced in &branches.forced {
                let Forced::To(to, _) = forced[i] else {
                    continue;
                };
                is_forced = true;
                if let (Some(a), Some(b)) = (bit, to)
                    && a != b
                {
                    let text = "asynchronous branches that set and clear the same bit";
                    return self.refuse(at, text);
                }
                bit = bit.or(to);
            }
            is_undefined |= is_forced && bit.is_none();
            value.push(bit.unwrap_or(false));
        }
        if is_undefined {
            let text = "a bit whose asynchronous value is a metavalue becomes 0";
            self.log.note(NoteKind::Metavalue, at, text);
        }
        Ok(value)
    }

    /// The declared name of each of the `width` bits from bit `low` up that an item stores, in the
    /// form of the Word IR. An array with elements of `elem` bits has its first element first.
    fn stored_name(
        &mut self,
        item: &Item,
        low: u32,
        width: u32,
        elem: Option<u32>,
        at: Place<'_>,
    ) -> R<String> {
        let (id, part) = match item.target.of {
            Driven::Object(object) => (object, &item.target.part),
            Driven::State(state) => {
                let state = &self.word.states[state.index()];
                (state.variable, &state.part)
            }
            Driven::Global(_) => return Err(Stop),
        };
        let object = self.word.object(self.du, id);
        let whole = object.ty.known().and_then(|ty| self.types.get(ty.index()));
        let Some((first, whole)) = whole.and_then(|whole| match whole {
            Entry::Known(whole) => Some((whole.part(part)?.0 + low, whole)),
            _ => None,
        }) else {
            let text = format!("store of `{}`, whose index range is open", object.name);
            return self.refuse(at, text);
        };
        // A comma is quoted with the steps.
        let base = self.stores.names.get(&id).ok_or(Stop)?;
        let quoted = base.split(',').map(|text| {
            let mut out = String::new();
            quote_name(text, &mut out);
            out
        });
        let base = quoted.collect::<Vec<String>>().join(",");
        let steps = |bit: u32| whole.steps(first + bit);
        let name = match elem {
            Some(elem) => {
                let rows = (0..width / elem).flat_map(|k| (k * elem..(k + 1) * elem).rev());
                name_of_bits(&base, rows.map(steps))
            }
            None => name_of_bits(&base, (0..width).rev().map(steps)),
        };
        name.ok_or(Stop)
    }

    /// The signal or variable that an item drives.
    fn holder(&self, item: &Item) -> Option<ObjectId> {
        match item.target.of {
            Driven::Object(object) => Some(object),
            Driven::State(state) => Some(self.word.states[state.index()].variable),
            Driven::Global(_) => None,
        }
    }

    /// What the source calls that which an item drives.
    fn called(&self, item: &Item) -> &str {
        let object = self.holder(item);
        object.map_or("", |o| self.word.object(self.du, o).name.as_str())
    }
}

impl Branches {
    /// For each branch, whether it keeps bit `i`.
    fn keeps(&self, i: u32) -> Vec<bool> {
        let bits = self.forced.iter().map(|f| f[i as usize]);
        bits.map(|f| f == Forced::Hold).collect()
    }

    /// The runs of the `width` bits from bit `low` up that the same branches keep.
    fn runs(&self, low: u32, width: u32) -> Vec<(u32, u32)> {
        let is_start = |i: u32| {
            let keeps = |f: &Vec<Forced>, i: u32| f[i as usize] == Forced::Hold;
            i > low && self.forced.iter().any(|f| keeps(f, i) != keeps(f, i - 1))
        };
        let mut runs = Vec::new();
        let mut from = low;
        for to in (low..low + width).filter(|i| is_start(*i)) {
            runs.push((from, to - from));
            from = to;
        }
        runs.push((from, low + width - from));
        runs
    }
}

/// The parts of a value that are registers of their own, from the lowest bit up: the elements of
/// a record with an array in it, and else the value.
fn parts(shape: &Rc<Shape>) -> Vec<(u32, Rc<Shape>)> {
    let has_array = |shape: &Shape| {
        let mut todo = vec![shape];
        while let Some(shape) = todo.pop() {
            match shape {
                Shape::Array { .. } => return true,
                Shape::Record { fields, .. } => todo.extend(fields.iter().map(|f| &*f.shape)),
                Shape::Scalar(_) | Shape::Vector { .. } => {}
            }
        }
        false
    };
    let mut out = Vec::new();
    let mut todo = vec![(0, Rc::clone(shape))];
    while let Some((low, shape)) = todo.pop() {
        match &*shape {
            _ if shape.width() == 0 => {}
            Shape::Record { fields, .. } if has_array(&shape) => {
                let fields = fields.iter().rev();
                todo.extend(fields.map(|f| (low + f.low, Rc::clone(&f.shape))));
            }
            _ => out.push((low, shape)),
        }
    }
    out
}

impl Shape {
    /// The declared name of bit `bit` of a value: the steps to it from the whole.
    fn steps(&self, mut bit: u32) -> Option<Vec<NameStep>> {
        let mut steps = Vec::new();
        let mut shape = self;
        loop {
            match shape {
                Self::Scalar(s) => {
                    if s.width > 1 {
                        steps.push(NameStep::Index(bit.into()));
                    }
                    return Some(steps);
                }
                Self::Vector { dim, .. } => {
                    steps.push(NameStep::Index(dim.index(dim.len.checked_sub(bit + 1)?)));
                    return Some(steps);
                }
                Self::Array { dim, elem, .. } => {
                    steps.push(NameStep::Index(dim.index(bit.checked_div(elem.width())?)));
                    bit %= elem.width();
                    shape = elem;
                }
                Self::Record { fields, .. } => {
                    let field = fields.iter().find(|f| bit < f.low + f.shape.width())?;
                    steps.push(NameStep::Field(field.name.clone()));
                    bit -= field.low;
                    shape = &field.shape;
                }
            }
        }
    }
}
