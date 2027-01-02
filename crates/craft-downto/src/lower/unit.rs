//! Building one Word module from one unit of the design.

use craft_frontend::tri_merge::export_enables;
use craft_word::{OpId, OpSpec, ValueId, WModuleId};
use downto::design::{
    DesignUnit, ExprId, ExprKind as DesignKind, Init, Known, Mode, ObjectId, ObjectKind, SpanId,
    UnknownId,
};
use downto::word::{Driven, Expr, ExprKind, Item, ItemKind, WordUnit};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::drivers::{Shared, Sides};
use super::emit::{Ops, Place};
use super::expr::{Copied, Val, is_move, of_operands};
use super::inst::{End, Formal, Interface, Links, is_output, link};
use super::nets::{Hole, Net, Part, Run, assignment};
use super::shape::{self, Entry, Leaf, Shape};
use super::state::{Stores, is_store, used};
use super::trace::Question;
use super::wires::Wires;
use super::{Build, Log, R, Stop};
use crate::vhdl::LOGIC_OFF;

/// A unit in the making.
pub(super) struct Body<'b, 'a> {
    pub(super) log: &'b mut Log<'a>,
    pub(super) ops: Ops<'b>,
    pub(super) du: &'a DesignUnit,
    pub(super) word: &'b WordUnit,
    /// What the port maps add to the words.
    pub(super) links: Links<'a>,
    /// The place of the entity, for what has none of its own.
    pub(super) home: Place<'a>,
    /// The shape of each type.
    pub(super) types: Vec<Entry>,
    /// The place of each expression that an item needs.
    pub(super) places: Vec<Option<Place<'a>>>,
    /// What of the value of each expression becomes that of a signal as it is.
    pub(super) copied: Vec<Copied>,
    /// Whether the value of each expression is that of an assignment, which a `'Z'` turns off.
    pub(super) is_assigned: Vec<bool>,
    /// The signal or port of each object; `None` for any other object. The ports of the instances
    /// follow.
    pub(super) nets: Vec<Result<Option<Net<'a>>, String>>,
    /// The value of each expression that is built.
    pub(super) made: Vec<Option<R<Val>>>,
    /// The items that are `'Z'` in each alternative of their value.
    pub(super) never: BTreeSet<usize>,
    /// The value of each constant object that was read, and whether it is a global one.
    pub(super) constants: BTreeMap<(bool, u32), Val>,
    /// What each placeholder stands for.
    pub(super) replaced: BTreeMap<ValueId, ValueId>,
    /// The signals and variables with the attribute `keep`, each with the place of the attribute
    /// and how many of its bits are in a register or latch, which has the flag.
    pub(super) kept: BTreeMap<ObjectId, (Place<'a>, u32)>,
    pub(super) stores: Stores,
    /// The bits that several items and port maps drive.
    pub(super) shared: Vec<Shared>,
    /// Where the source asks whether a value is `'Z'`.
    pub(super) questions: Vec<Question>,
    pub(super) wires: Wires,
}

/// Builds the module `name` of `du`. An error is in the log or is the fault of the build. With an
/// error inside the unit its instances still have the ports, so that they are looked at too.
pub(super) fn build<'a>(
    build: &mut Build<'a>,
    du: &'a DesignUnit,
    mut word: WordUnit,
    (name, is_top): (&str, bool),
) -> R<Interface> {
    let home = build.log.place(du.span(du.unit.entity_span)).ok_or(Stop)?;
    let mut types = shape::table(du, &word);
    let links = link(build, du, &mut word, &mut types, home);
    let word = &word;
    let m = match build.ir.add_module(name) {
        Ok(m) => m,
        Err(fault) => {
            build.fault.get_or_insert(fault);
            return Err(Stop);
        }
    };
    let mut body = Body {
        log: &mut build.log,
        ops: Ops::new(&mut build.ir, m, &mut build.fault),
        du,
        word,
        links,
        home,
        types,
        places: vec![None; word.exprs.len()],
        copied: vec![Copied::Nothing; word.exprs.len()],
        is_assigned: vec![false; word.exprs.len()],
        nets: Vec::new(),
        made: word.exprs.iter().map(|_| None).collect(),
        never: BTreeSet::new(),
        constants: BTreeMap::new(),
        replaced: BTreeMap::new(),
        kept: BTreeMap::new(),
        stores: Stores::new(du, word),
        shared: Vec::new(),
        questions: Vec::new(),
        wires: Wires::default(),
    };
    body.survey();
    body.declare();
    let done = body.make();
    let ports = body.formals();
    build.is_short |= done.is_err();
    let mut sides = done.unwrap_or_default();
    if !is_top {
        export(build, m, &mut sides)?;
    }
    Ok(Interface {
        module: m,
        ports: ports?,
        order: Vec::new(),
        is_cell: false,
        sides,
    })
}

/// Adds the enables of the three-state outputs to the module `m`, so that an instance of it can be
/// one of several drivers.
fn export(build: &mut Build<'_>, m: WModuleId, sides: &mut Sides) -> R<()> {
    let made = export_enables(&mut build.ir, m, &sides.tri, &build.enables);
    let (made, _) = match made {
        Ok(made) => made,
        Err(fault) => {
            build.fault.get_or_insert(fault);
            return Err(Stop);
        }
    };
    if made.is_empty() {
        return Ok(());
    }
    let made: BTreeMap<String, u32> = made.into_iter().collect();
    for (name, driven) in sides.names.iter().zip(&mut sides.outputs) {
        driven.enable = made.get(name).copied();
    }
    let all = sides.outputs.iter().map(|driven| driven.enable);
    build.enables.insert(m.raw(), all.collect());
    Ok(())
}

impl<'a> Body<'_, 'a> {
    /// Makes the ops.
    fn make(&mut self) -> R<Sides> {
        self.declare_instances()?;
        self.declare_states();
        self.never = self.never_on();
        self.need();
        self.names();
        self.ends();
        let wires = self.wire();
        if self.wires.has_joins() {
            // What only joins wires needs no value.
            self.places.fill(None);
            self.copied.fill(Copied::Nothing);
            self.is_assigned.fill(false);
            self.need();
        }
        let inputs = self.inputs();
        let holes = self.targets()?;
        self.exprs();
        let items = self.items(&holes);
        let ties = self.ties(&holes[self.word.items.len()..]);
        let stores = self.stores(&holes);
        inputs.and(items).and(ties).and(stores).and(wires)?;
        let placed = self.instances()?;
        let merges = self.resolve(&placed)?;
        self.outputs()?;
        let sides = self.sides(&placed, &merges);
        let ops: Vec<OpId> = placed.iter().map(|(_, op)| *op).collect();
        self.write_wires(&ops)?;
        self.settle()?;
        Ok(sides)
    }

    /// Reports that `construct` at `at` has no form, and gives up the part in hand.
    pub(super) fn refuse<T>(&mut self, at: Place<'_>, construct: impl Into<String>) -> R<T> {
        self.log.report(at, construct);
        Err(Stop)
    }

    /// The place of a span, or else that of the entity.
    pub(super) fn place(&self, span: SpanId) -> Place<'a> {
        self.log.place(self.du.span(span)).unwrap_or(self.home)
    }

    /// The place of an item: that of its first assignment, or of its process.
    pub(super) fn item_place(&self, item: &Item) -> Place<'a> {
        let mut spans = item.spans.iter();
        let own = spans.find_map(|s| self.log.place(self.du.span(*s)));
        own.unwrap_or_else(|| {
            let process = self.du.unit.processes.get(item.process.index());
            process.map_or(self.home, |p| self.place(p.span))
        })
    }

    /// Why something is not known, in the words of `downto`.
    pub(super) fn explanation(&self, id: UnknownId) -> String {
        explanation(self.du, id)
    }

    /// The signals and ports. One without a shape is refused where it is used.
    fn declare(&mut self) {
        let anonymous = self.word.anonymous.iter().map(|a| &a.object);
        for object in self.du.unit.objects.iter().chain(anonymous) {
            let net = match &object.kind {
                ObjectKind::Port { .. } | ObjectKind::Signal { .. } => self.declared(object),
                _ => Ok(None),
            };
            self.nets.push(net);
        }
    }

    fn declared(&self, object: &downto::design::Object) -> Result<Option<Net<'a>>, String> {
        let name = &object.name;
        if object.package.is_some() {
            return Err(format!("signal `{name}` of a package"));
        }
        let shape = match object.ty {
            Known::Known(ty) => match &self.types[ty.index()] {
                Entry::Known(shape) => Rc::clone(shape),
                Entry::Open { .. } => return Err(format!("signal `{name}`: open index range")),
                Entry::Bad(why) => return Err(format!("signal `{name}`: {why}")),
            },
            Known::Unknown(u) => return Err(self.explanation(u)),
        };
        let initial = match &object.init {
            None => shape.default_cells(),
            Some(Init::Value(Known::Known(value))) => shape.cells(value)?,
            Some(Init::Value(Known::Unknown(u))) => return Err(self.explanation(*u)),
            Some(Init::Expr(_)) => return Err(format!("signal `{name}`: initial value")),
        };
        let at = self.place(object.span);
        Ok(Some(Net::new(name.as_str(), shape, at, initial)))
    }

    fn inputs(&mut self) -> R<()> {
        self.ports(
            |mode| mode == Mode::In,
            |body, object, name, leaf, at| {
                let spec = OpSpec::Input {
                    name,
                    width: leaf.width,
                };
                let op = body.ops.op(spec, at)?;
                let value = ValueId::new(body.ops.ir.op_results(op).start);
                body.net(object, at)?.input(leaf.low, leaf.width, value);
                Ok(op)
            },
        )
    }

    /// The ports that the unit drives.
    fn outputs(&mut self) -> R<()> {
        self.ports(is_output, |body, object, name, leaf, at| {
            let value = body.read(object.0, leaf.low, leaf.width, at)?;
            let value = body.port_value(value, at)?;
            body.ops.op(OpSpec::Output { name, value }, at)
        })
    }

    /// Makes the ports of some modes with `make`, one for each packed part.
    fn ports(
        &mut self,
        is_wanted: impl Fn(Mode) -> bool,
        make: impl Fn(&mut Self, ObjectId, &str, &Leaf, Place<'a>) -> R<craft_word::OpId>,
    ) -> R<()> {
        let mut done = Ok(());
        for port in self.du.unit.ports.iter().filter(|p| is_wanted(p.mode)) {
            if self.wires.has_port(port.object) {
                continue;
            }
            let object = &self.du.unit.objects[port.object.index()];
            let at = self.place(object.span);
            let Ok(net) = self.net(port.object, at) else {
                done = Err(Stop);
                continue;
            };
            let leaves = net.shape.leaves();
            for leaf in leaves {
                let name = format!("{}{}", object.name, leaf.suffix);
                let op = make(self, port.object, &name, &leaf, at)?;
                if leaf.is_vector && leaf.width == 1 {
                    let marked = self.ops.ir.set_port_vector(op);
                    self.ops.done(marked)?;
                }
            }
        }
        done
    }

    /// Marks the expressions that the items need, with a place for each: its own, that of the call
    /// it is inlined from, or that of its user. A user stands after its operands.
    fn need(&mut self) {
        for (i, item) in self.word.items.iter().enumerate() {
            if self.wires.has_item(i) {
                continue;
            }
            if self.never.contains(&i) {
                continue;
            }
            let at = self.item_place(item);
            let is_assign = matches!(item.kind, ItemKind::Assign { .. });
            for (expr, copied) in used(item) {
                self.places[expr.index()].get_or_insert(at);
                if is_assign {
                    self.is_assigned[expr.index()] = true;
                    continue;
                }
                let of = &mut self.copied[expr.index()];
                *of = copied.max(*of);
            }
        }
        for (i, tie) in self.links.ties.iter().enumerate() {
            if self.wires.has_tie(i) {
                continue;
            }
            self.places[tie.from.index()].get_or_insert(tie.at);
            self.copied[tie.from.index()] = Copied::Whole;
            if let End::Actual(actual) = tie.to {
                self.places[actual.index()].get_or_insert(tie.at);
            }
        }
        let mut operands = Vec::new();
        for (i, expr) in self.word.exprs.iter().enumerate().rev() {
            let Some(user) = self.places[i] else {
                continue;
            };
            let mut own = [Some(expr.span), expr.call].into_iter().flatten();
            let own = own.find_map(|s| self.log.place(self.du.span(s)));
            let at = own.unwrap_or(user);
            self.places[i] = Some(at);
            operands.clear();
            expr.kind.operands(&mut operands);
            for operand in &operands {
                self.places[operand.index()].get_or_insert(at);
            }
            if self.is_assigned[i] && self.copied[i] != Copied::Whole && is_move(&expr.kind) {
                for operand in &operands {
                    self.is_assigned[operand.index()] = true;
                }
            }
            let copied = match self.copied(i) {
                _ if is_move(&expr.kind) => self.copied[i],
                copied => copied,
            };
            let copied = of_operands(&self.du.unit, &expr.kind, copied);
            for operand in &operands {
                let of = &mut self.copied[operand.index()];
                *of = copied.max(*of);
            }
        }
    }

    /// What of the value of expression `i` becomes that of a signal as it is.
    pub(super) fn copied(&self, i: usize) -> Copied {
        if self.is_assigned[i] {
            Copied::Whole
        } else {
            self.copied[i]
        }
    }

    /// What the items and then the associations of the port maps drive: the placeholders of each.
    fn targets(&mut self) -> R<Vec<Vec<Hole>>> {
        let mut assigns: BTreeMap<u32, Vec<ExprId>> = BTreeMap::new();
        for (i, item) in self.word.items.iter().enumerate() {
            if self.wires.has_item(i) {
                continue;
            }
            let object = match item.target.of {
                Driven::Object(object) => object,
                Driven::State(state) => ObjectId(self.stores.net(state)),
                Driven::Global(_) => continue,
            };
            let at = self.item_place(item);
            let Ok(net) = self.net(object, at) else {
                continue;
            };
            let Some((low, shape)) = net.shape.part(&item.target.part) else {
                let _: R<()> = self.refuse(at, "target outside its signal");
                continue;
            };
            net.drive(Run {
                low,
                width: shape.width(),
                item: i,
            });
            let from = assignment(item);
            assigns.entry(object.0).or_default().extend(from);
        }
        let count = self.word.items.len() + self.links.ties.len();
        for (i, (tie, item)) in (self.links.ties.iter().zip(self.word.items.len()..)).enumerate() {
            if self.wires.has_tie(i) {
                continue;
            }
            let Some(Part { object, low, shape }) = &tie.part else {
                continue;
            };
            if let Some(Ok(Some(net))) = self.nets.get_mut(*object as usize) {
                let width = shape.width();
                net.drive(Run {
                    low: *low,
                    width,
                    item,
                });
                assigns.entry(*object).or_default().push(tie.from);
            }
        }
        for placed in &self.links.placed {
            for (object, _) in placed.ports(is_output) {
                assigns.entry(object).or_default().push(placed.inputs);
            }
        }
        let cyclic = self.cyclic(&assigns);
        self.close_nets(&cyclic, count)
    }

    /// Puts the value of each assignment in the place of what it drives.
    fn items(&mut self, holes: &[Vec<Hole>]) -> R<()> {
        let mut done = Ok(());
        for (i, (item, holes)) in self.word.items.iter().zip(holes).enumerate() {
            let is_here = !matches!(item.target.of, Driven::Global(_)) && !is_store(item);
            if is_here && !self.wires.has_item(i) {
                let at = self.item_place(item);
                done = done.and(if self.never.contains(&i) {
                    self.turn_off(holes, at)
                } else {
                    self.item(item, holes, at)
                });
            }
        }
        done
    }

    /// Puts the value of each register and latch in the place of what it drives. They come after
    /// the assignments and the port maps, so that a signal with a constant as its value is one in
    /// an asynchronous branch.
    fn stores(&mut self, holes: &[Vec<Hole>]) -> R<()> {
        let mut done = Ok(());
        for (item, holes) in self.word.items.iter().zip(holes) {
            if is_store(item) || matches!(item.target.of, Driven::Global(_)) {
                done = done.and(self.store(item, holes));
            }
        }
        self.note_kept();
        done
    }

    fn item(&mut self, item: &Item, holes: &[Hole], at: Place<'a>) -> R<()> {
        let shape = self.typed(item.ty, None, at)?;
        let data = match &item.kind {
            ItemKind::Assign { data } | ItemKind::Tristate { data, .. } => *data,
            ItemKind::Register { .. } | ItemKind::Latch { .. } => return Err(Stop),
        };
        let Some(data) = self.bits_to_put(data, &shape, holes, at)? else {
            return Ok(());
        };
        let enable = if let ItemKind::Tristate { enable, .. } = &item.kind {
            let enable = self.get(*enable)?;
            self.word_of(&enable, at)?
        } else {
            let cells = self.ops.cells(data);
            if !cells.contains(&LOGIC_OFF) {
                return self.fill(holes, data, at);
            }
            if cells.iter().any(|c| *c != LOGIC_OFF) {
                return self.refuse(at, "'Z' where no three-state driver is");
            }
            // A driver with `'Z'` alone is never on (IEEE 1076-2008 16.8.2.4.10).
            self.ops.number(0, 1, at)?
        };
        match self.ops.known(enable).map(|en| en.bit(0)) {
            Some(true) => self.fill(holes, data, at),
            Some(false) => self.turn_off(holes, at),
            None => {
                for hole in holes {
                    let data = self.ops.extract(data, hole.low, hole.width, at)?;
                    let value = self.ops.value(OpSpec::Tristate { en: enable, data }, at)?;
                    self.replaced.insert(hole.placeholder, value);
                }
                Ok(())
            }
        }
    }

    /// Puts a driver that is never on in the place of `holes`.
    fn turn_off(&mut self, holes: &[Hole], at: Place<'_>) -> R<()> {
        for hole in holes {
            let value = self.off(hole.width, at)?;
            self.replaced.insert(hole.placeholder, value);
        }
        Ok(())
    }

    /// The assignments whose value is a choice with `'Z'` alone in each alternative. `downto` has
    /// no enable for these, since none of them is ever on.
    fn never_on(&self) -> BTreeSet<usize> {
        let alternatives = |kind: &ExprKind| -> Vec<ExprId> {
            match kind {
                ExprKind::Select { arms, otherwise } => {
                    let values = arms.iter().map(|arm| arm.value);
                    values.chain([*otherwise]).collect()
                }
                ExprKind::Case { alternatives, .. } => {
                    alternatives.iter().map(|one| one.value).collect()
                }
                _ => Vec::new(),
            }
        };
        let choice = |item: &Item| match item.kind {
            ItemKind::Assign { data } => {
                let is_choice = !alternatives(&self.word.exprs[data.index()].kind).is_empty();
                is_choice.then_some(data)
            }
            _ => None,
        };
        let items = self.word.items.iter().enumerate();
        let roots: Vec<(usize, ExprId)> = items
            .filter_map(|(i, item)| Some((i, choice(item)?)))
            .collect();
        if roots.is_empty() {
            return BTreeSet::new();
        }
        // A user stands after its operands.
        let mut is_wanted = vec![false; self.word.exprs.len()];
        for (_, root) in &roots {
            is_wanted[root.index()] = true;
        }
        for i in (0..is_wanted.len()).rev() {
            if is_wanted[i] {
                for value in alternatives(&self.word.exprs[i].kind) {
                    is_wanted[value.index()] = true;
                }
            }
        }
        let mut is_off = vec![false; is_wanted.len()];
        for (i, expr) in self.word.exprs.iter().enumerate() {
            if !is_wanted[i] {
                continue;
            }
            let values = alternatives(&expr.kind);
            is_off[i] = if values.is_empty() {
                self.is_literal_off(expr)
            } else {
                values.iter().all(|value| is_off[value.index()])
            };
        }
        let never = roots.into_iter().filter(|(_, root)| is_off[root.index()]);
        never.map(|(i, _)| i).collect()
    }

    /// Whether an expression is a static value of `'Z'` alone.
    fn is_literal_off(&self, expr: &Expr) -> bool {
        let value = match design_kind(&expr.kind) {
            Some(DesignKind::Value(value)) => value,
            Some(DesignKind::Object(object)) => {
                let object = self.word.object(self.du, *object);
                match (&object.kind, &object.init) {
                    (ObjectKind::Constant, Some(Init::Value(Known::Known(value)))) => value,
                    _ => return false,
                }
            }
            _ => return false,
        };
        let Some(Entry::Known(shape)) = self.types.get(expr.ty.index()) else {
            return false;
        };
        let cells = shape.cells(value).unwrap_or_default();
        !cells.is_empty() && cells.iter().all(|cell| *cell == LOGIC_OFF)
    }

    /// Puts the value of each association of a port map in the place of what it drives.
    fn ties(&mut self, holes: &[Vec<Hole>]) -> R<()> {
        let mut done = Ok(());
        let ties = std::mem::take(&mut self.links.ties);
        for (i, (tie, holes)) in ties.iter().zip(holes).enumerate() {
            if self.wires.has_tie(i) {
                continue;
            }
            let put = match &tie.part {
                Some(part) => self.put(tie.from, &part.shape, holes, tie.at),
                None => Err(Stop),
            };
            done = done.and(put);
        }
        self.links.ties = ties;
        done
    }

    /// The ports as an instance of the module sees them.
    fn formals(&mut self) -> R<Vec<Formal>> {
        let unit = &self.du.unit;
        let mut all = Vec::with_capacity(unit.ports.len());
        for port in &unit.ports {
            let object = &unit.objects[port.object.index()];
            let at = self.place(object.span);
            let is_inout = self.wires.has_port(port.object);
            let declared = self.wires.declared(port.object);
            let net = self.net(port.object, at)?;
            all.push(Formal {
                name: object.name.to_string(),
                mode: if is_inout { Mode::Inout } else { port.mode },
                declared,
                shape: Rc::clone(&net.shape),
                default: object.init.is_some().then(|| net.initial.clone()),
            });
        }
        Ok(all)
    }

    /// Puts the value of `data` in the place of `holes`, as a value of `shape`.
    fn put(&mut self, data: ExprId, shape: &Rc<Shape>, holes: &[Hole], at: Place<'a>) -> R<()> {
        match self.bits_to_put(data, shape, holes, at)? {
            Some(value) => self.fill(holes, value, at),
            None => Ok(()),
        }
    }

    /// The bits of `data` as a value of `shape`, if there are `holes` for them.
    fn bits_to_put(
        &mut self,
        data: ExprId,
        shape: &Rc<Shape>,
        holes: &[Hole],
        at: Place<'a>,
    ) -> R<Option<ValueId>> {
        let val = self.get(data)?;
        let val = self.fit_to(&val, shape, at)?;
        if holes.is_empty() {
            return Ok(None);
        }
        self.sized(&val, shape, at).map(Some)
    }
}

/// Why something is not known, in the words of `downto`.
pub(super) fn explanation(du: &DesignUnit, id: UnknownId) -> String {
    let why = &du.explanations[id.index()].message;
    let what = &du.unit.unknowns[id.index()].what;
    if why.contains(what) {
        why.clone()
    } else {
        format!("{what}: {why}")
    }
}

/// The id at a position in a table of the design, which has fewer entries than there are ids.
pub(super) fn id(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// The form of an expression of the design, if it is one.
pub(super) fn design_kind(kind: &ExprKind) -> Option<&downto::design::ExprKind> {
    match kind {
        ExprKind::Design(kind) => Some(kind),
        _ => None,
    }
}

/// The shape of a condition.
pub(super) fn boolean() -> Rc<Shape> {
    Rc::new(Shape::bit(crate::vhdl::Class::Boolean))
}
