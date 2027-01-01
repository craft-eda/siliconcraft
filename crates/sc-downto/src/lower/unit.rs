//! Building one Word module from one unit of the design.

use downto::design::{
    DesignUnit, ExprId, Init, Known, Mode, ObjectId, ObjectKind, SpanId, UnknownId,
};
use downto::word::{Driven, ExprKind, Item, WordUnit};
use sc_word::{OpSpec, ValueId};
use std::collections::BTreeMap;
use std::rc::Rc;

use super::emit::{Ops, Place};
use super::expr::{Copied, Val, of_operands};
use super::inst::{End, Formal, Interface, Links, is_output, link};
use super::nets::{Hole, Net, Part, Run, assignment};
use super::shape::{self, Entry, Leaf, Shape};
use super::state::{Stores, used};
use super::{Build, Log, R, Stop};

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
    /// The signal or port of each object; `None` for any other object. The ports of the instances
    /// follow.
    pub(super) nets: Vec<Result<Option<Net<'a>>, String>>,
    /// The value of each expression that is built.
    pub(super) made: Vec<Option<R<Val>>>,
    /// The value of each constant object that was read, and whether it is a global one.
    pub(super) constants: BTreeMap<(bool, u32), Val>,
    /// What each placeholder stands for.
    pub(super) replaced: BTreeMap<ValueId, ValueId>,
    /// The signals and variables with the attribute `keep`, each with the place of the attribute
    /// and how many of its bits are in a register or latch, which has the flag.
    pub(super) kept: BTreeMap<ObjectId, (Place<'a>, u32)>,
    pub(super) stores: Stores,
}

/// Builds the module `name` of `du`. An error is in the log or is the fault of the build. With an
/// error inside the unit its instances still have the ports, so that they are looked at too.
pub(super) fn build<'a>(
    build: &mut Build<'a>,
    du: &'a DesignUnit,
    mut word: WordUnit,
    name: &str,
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
        nets: Vec::new(),
        made: word.exprs.iter().map(|_| None).collect(),
        constants: BTreeMap::new(),
        replaced: BTreeMap::new(),
        kept: BTreeMap::new(),
        stores: Stores::new(du, word),
    };
    body.survey();
    body.declare();
    let ports = body.formals();
    let done = body.make();
    build.is_short |= done.is_err();
    Ok(Interface {
        module: m,
        ports: ports?,
    })
}

impl<'a> Body<'_, 'a> {
    /// Makes the ops.
    fn make(&mut self) -> R<()> {
        self.declare_instances()?;
        self.declare_states();
        let inputs = self.inputs();
        self.need();
        let holes = self.targets()?;
        self.exprs();
        let items = self.items(&holes);
        let ties = self.ties(&holes[self.word.items.len()..]);
        let stores = self.stores(&holes);
        inputs.and(items).and(ties).and(stores)?;
        self.instances()?;
        self.outputs()?;
        self.settle()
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
            body.ops.op(OpSpec::Output { name, value }, at)
        })
    }

    /// Makes the ports of some modes with `make`, one for each packed part.
    fn ports(
        &mut self,
        is_wanted: impl Fn(Mode) -> bool,
        make: impl Fn(&mut Self, ObjectId, &str, &Leaf, Place<'a>) -> R<sc_word::OpId>,
    ) -> R<()> {
        let mut done = Ok(());
        for port in self.du.unit.ports.iter().filter(|p| is_wanted(p.mode)) {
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
        for item in &self.word.items {
            let at = self.item_place(item);
            for (expr, copied) in used(item) {
                self.places[expr.index()].get_or_insert(at);
                let of = &mut self.copied[expr.index()];
                *of = copied.max(*of);
            }
        }
        for tie in &self.links.ties {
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
            let copied = of_operands(&self.du.unit, &expr.kind, self.copied[i]);
            for operand in &operands {
                let of = &mut self.copied[operand.index()];
                *of = copied.max(*of);
            }
        }
    }

    /// What the items and then the associations of the port maps drive: the placeholders of each.
    fn targets(&mut self) -> R<Vec<Vec<Hole>>> {
        let mut assigns: BTreeMap<u32, Vec<ExprId>> = BTreeMap::new();
        for (i, item) in self.word.items.iter().enumerate() {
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
            if let Some(data) = assignment(item) {
                assigns.entry(object.0).or_default().push(data);
            }
        }
        self.names();
        self.ends();
        let count = self.word.items.len() + self.links.ties.len();
        for (tie, item) in self.links.ties.iter().zip(self.word.items.len()..) {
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
        for (item, holes) in self.word.items.iter().zip(holes) {
            if let Some(data) = assignment(item) {
                let at = self.item_place(item);
                done = done.and(self.item(item, data, holes, at));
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
            if assignment(item).is_none() {
                done = done.and(self.store(item, holes));
            }
        }
        self.note_kept();
        done
    }

    fn item(&mut self, item: &Item, data: ExprId, holes: &[Hole], at: Place<'a>) -> R<()> {
        let shape = self.typed(item.ty, None, at)?;
        self.put(data, &shape, holes, at)
    }

    /// Puts the value of each association of a port map in the place of what it drives.
    fn ties(&mut self, holes: &[Vec<Hole>]) -> R<()> {
        let mut done = Ok(());
        let ties = std::mem::take(&mut self.links.ties);
        for (tie, holes) in ties.iter().zip(holes) {
            let put = match &tie.part {
                Some(part) => self.put(tie.from, &part.shape, holes, tie.at),
                None => Err(Stop),
            };
            done = done.and(put);
        }
        done
    }

    /// The ports as an instance of the module sees them.
    fn formals(&mut self) -> R<Vec<Formal>> {
        let unit = &self.du.unit;
        let mut all = Vec::with_capacity(unit.ports.len());
        for port in &unit.ports {
            let object = &unit.objects[port.object.index()];
            let at = self.place(object.span);
            let net = self.net(port.object, at)?;
            all.push(Formal {
                name: object.name.to_string(),
                mode: port.mode,
                shape: Rc::clone(&net.shape),
                default: object.init.is_some().then(|| net.initial.clone()),
            });
        }
        Ok(all)
    }

    /// Puts the value of `data` in the place of `holes`, as a value of `shape`.
    fn put(&mut self, data: ExprId, shape: &Rc<Shape>, holes: &[Hole], at: Place<'a>) -> R<()> {
        let val = self.get(data)?;
        let val = self.fit_to(&val, shape, at)?;
        if holes.is_empty() {
            return Ok(());
        }
        let value = self.sized(&val, shape, at)?;
        self.fill(holes, value, at)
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
