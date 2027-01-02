//! The instances and the blocks with ports of a unit.
//!
//! A port is a signal. Each association of a port map is a driver: of the port by the actual, or
//! of the actual by the port (IEEE 1076-2008 6.5.7.1, 14.3.5). So every port of an instance is a
//! signal beside those of the unit here, as that of a block is one already, and an association is
//! a [`Tie`] between expressions. What an instance reads and gives is in these signals, and the
//! rest is the same as for an assignment: parts, conversions, several drivers, undriven bits.

use craft_frontend::pads::input_partly_on_pad;
use craft_word::{OpId, OpSpec, ValueId, WModuleId};
use downto::design::{
    Association, Binding, Bounds, Call, Connection, Conversion, DesignUnit, Expr as DesignExpr,
    ExprId, ExprKind as DesignKind, Instance, InstanceId, Known, Mode, ObjectId, Region, RegionId,
    RegionKind, Segment, Selector, SpanId, TypeId, Value,
};
use downto::word::{Assignment, Associated, Expr, ExprKind, Refused, WordUnit};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::cells::Standin;
use super::drivers::Sides;
use super::emit::Place;
use super::expr::Node;
use super::nets::{Net, Part};
use super::shape::{Entry, Shape};
use super::unit::{Body, design_kind, explanation, id};
use super::{Build, Log, R, Stop};
use crate::LINKAGE;
use crate::vhdl::{ordinals, prefix};

/// The type of an expression whose type nothing looks at. It is in no table.
const UNTYPED: TypeId = TypeId(u32::MAX);

/// The signal of a part without bits.
const NOTHING: u32 = u32::MAX;

/// A module as its instances see it.
pub(super) struct Interface {
    pub(super) module: WModuleId,
    /// The ports in the order of the port clause. The packed parts of those of one direction are
    /// the inputs, the outputs or the `inout` ports of the module, in order.
    pub(super) ports: Vec<Formal>,
    /// For a cell: the place in `ports`, which are in the order of its library module, of each
    /// port of the port clause. Empty when `ports` are in the order of the port clause.
    pub(super) order: Vec<usize>,
    /// Whether it is a library cell.
    pub(super) is_cell: bool,
    /// What the values at the inputs and the outputs can be.
    pub(super) sides: Sides,
}

/// A port of a module.
pub(super) struct Formal {
    pub(super) name: String,
    /// The mode that the port has in the module: one on a pad wire is `inout`.
    pub(super) mode: Mode,
    /// The mode of its declaration in words if that is another.
    pub(super) declared: Option<&'static str>,
    pub(super) shape: Rc<Shape>,
    /// The cells of the default value of its declaration.
    pub(super) default: Option<Vec<u8>>,
}

/// What a port map adds to a unit.
#[derive(Default)]
pub(super) struct Links<'a> {
    pub(super) ties: Vec<Tie<'a>>,
    pub(super) placed: Vec<Placed<'a>>,
}

/// An association of a port: `from` drives `to`.
pub(super) struct Tie<'a> {
    pub(super) to: End,
    pub(super) from: ExprId,
    /// The signal of the port.
    pub(super) port: ObjectId,
    /// Whether the two are one wire, and neither drives the other.
    pub(super) is_inout: bool,
    pub(super) at: Place<'a>,
    /// What `to` is, once the names have their values; `None` if that has a report.
    pub(super) part: Option<Part>,
}

/// What an association drives.
pub(super) enum End {
    /// A part of a port, which is the signal `object`.
    Port {
        object: ObjectId,
        part: Vec<Selector>,
    },
    /// The name of a signal in the actual.
    Actual(ExprId),
}

/// An instance and the signals of its ports.
pub(super) struct Placed<'a> {
    pub(super) name: String,
    pub(super) of: Rc<Interface>,
    /// The signal of the first port. Those of the others follow in order.
    pub(super) first: u32,
    /// An expression that nothing makes: it uses what the instance reads, and the signals that
    /// the instance drives depend on it.
    pub(super) inputs: ExprId,
    pub(super) at: Place<'a>,
    /// The placeholder of each output of the module.
    outputs: Vec<ValueId>,
}

impl Placed<'_> {
    /// The signals of the ports of some modes, with the ports.
    pub(super) fn ports(
        &self,
        is_wanted: impl Fn(Mode) -> bool,
    ) -> impl Iterator<Item = (u32, &Formal)> {
        let all = (self.first..).zip(&self.of.ports);
        all.filter(move |(_, port)| is_wanted(port.mode))
    }
}

/// Whether the inside of a unit drives a port of this mode. `buffer` differs from `out` only in
/// what the source may do with it (IEEE 1076-2008 6.5.2).
pub(super) fn is_output(mode: Mode) -> bool {
    matches!(mode, Mode::Out | Mode::Buffer)
}

/// A port with its signal.
struct Port<'p> {
    object: ObjectId,
    name: &'p str,
    mode: Mode,
    has_default: bool,
}

/// Adds the port maps to the words of a unit.
struct Linker<'l, 'a> {
    build: &'l mut Build<'a>,
    du: &'a DesignUnit,
    word: &'l mut WordUnit,
    /// The signal that stands for the actual of an association.
    anonymous: BTreeMap<Associated, ObjectId>,
    /// The type of an index.
    number: TypeId,
    links: Links<'a>,
}

/// Puts the port maps of `du` into `word`: the expressions of the actuals and the items of the
/// anonymous signals are among the others then. `types` has the shapes of the types of both.
pub(super) fn link<'a>(
    build: &mut Build<'a>,
    du: &'a DesignUnit,
    word: &mut WordUnit,
    types: &mut Vec<Entry>,
    home: Place<'a>,
) -> Links<'a> {
    let number = TypeId(id(types.len()));
    types.push(Entry::Known(Rc::new(Shape::integer(32, true))));
    let own = du.unit.objects.len();
    let mut anonymous = BTreeMap::new();
    for (i, signal) in word.anonymous.iter_mut().enumerate() {
        anonymous.insert(signal.of, ObjectId(id(own + i)));
        // A refusal is among those of the unit.
        if let Assignment::Items(items) = &mut signal.outcome {
            word.items.append(items);
        }
    }
    // The refusals of these say why, so they are not looked at.
    let (mut blocks, mut instances) = (BTreeSet::new(), BTreeSet::new());
    for refusal in &word.refusals {
        match refusal.of {
            Refused::Block(region) => drop(blocks.insert(region)),
            Refused::Instance(instance) => drop(instances.insert(instance)),
            _ => {}
        }
    }
    let mut linker = Linker {
        build,
        du,
        word,
        anonymous,
        number,
        links: Links::default(),
    };
    for (region, i) in du.unit.regions.iter().zip(0..) {
        if !blocks.contains(&RegionId(i)) {
            linker.block(RegionId(i), region, home);
        }
    }
    let ordinals = ordinals(&du.unit.regions);
    let mut first = own + linker.word.anonymous.len();
    for (instance, i) in du.unit.instances.iter().zip(0..) {
        let at = linker.place(instance.span).unwrap_or(home);
        let interface = if instances.contains(&InstanceId(i)) {
            Err(Stop)
        } else {
            linker.interface(instance, types, at)
        };
        let Ok(interface) = interface else {
            linker.build.is_short = true;
            continue;
        };
        let name = prefix(&du.unit.regions, &ordinals, instance.region);
        let name = format!("{name}{}", instance.label);
        let next = first + interface.ports.len();
        linker.instance((InstanceId(i), instance), name, interface, id(first), at);
        first = next;
    }
    linker.links
}

impl<'a> Linker<'_, 'a> {
    fn log(&mut self) -> &mut Log<'a> {
        &mut self.build.log
    }

    fn place(&self, span: SpanId) -> Option<Place<'a>> {
        self.build.log.place(self.du.span(span))
    }

    fn add(&mut self, ty: TypeId, kind: DesignKind, span: SpanId) -> ExprId {
        self.word.exprs.push(Expr {
            ty,
            kind: ExprKind::Design(kind),
            span,
            call: None,
        });
        ExprId(id(self.word.exprs.len() - 1))
    }

    fn block(&mut self, of: RegionId, region: &'a Region, home: Place<'a>) {
        let RegionKind::Block {
            ports, connections, ..
        } = &region.kind
        else {
            return;
        };
        let objects = &self.du.unit.objects;
        let at = self.place(region.span).unwrap_or(home);
        let mut all = Vec::with_capacity(ports.len());
        for port in ports {
            let object = &objects[port.object.index()];
            if port.mode == Mode::Linkage {
                let at = self.place(object.span).unwrap_or(at);
                self.log().report(at, LINKAGE);
            }
            all.push(Port {
                object: port.object,
                name: object.name.as_str(),
                mode: port.mode,
                has_default: object.init.is_some(),
            });
        }
        let of = |connection| Associated::Block {
            region: of,
            connection,
        };
        self.ties((&all, &[]), connections, of, at);
    }

    /// What `instance` is an instance of. An error is reported.
    fn interface(
        &mut self,
        instance: &'a Instance,
        types: &[Entry],
        at: Place<'a>,
    ) -> R<Rc<Interface>> {
        let du = self.du;
        match &instance.binding {
            Binding::Unit { unit, .. } => {
                let unit = du.children[unit.index()].index();
                // One without a module has the error in its own sources.
                self.build.units[unit].clone().ok_or(Stop)
            }
            Binding::BlackBox {
                component,
                generics,
                ports,
            } => {
                let path = &du.unit.declarations[component.index()].path;
                let Some(Segment::Name { name, .. }) = path.last() else {
                    self.log().report(at, "component without a name");
                    return Err(Stop);
                };
                let generics = self.log().generics(du, generics, at);
                let mut formals = Ok(Vec::with_capacity(ports.len()));
                for port in ports {
                    let of = (
                        port.name.as_str(),
                        port.mode,
                        port.ty,
                        port.default.as_ref(),
                    );
                    let formal = self.log().formal(du, types, of, port.span, at);
                    formals = formals.and_then(|mut all| {
                        all.push(formal?);
                        Ok(all)
                    });
                }
                let interface = self.build.cell(Standin {
                    library: None,
                    name: name.as_str(),
                    generics: generics?,
                    ports: formals?,
                    is_top: false,
                    at,
                });
                interface.map(Rc::new)
            }
            Binding::Unknown(unknown) => {
                let why = explanation(du, *unknown);
                self.log().report(at, why);
                Err(Stop)
            }
        }
    }

    fn instance(
        &mut self,
        (of, instance): (InstanceId, &'a Instance),
        name: String,
        interface: Rc<Interface>,
        first: u32,
        at: Place<'a>,
    ) {
        let ports = (first..).zip(&interface.ports);
        let ports: Vec<Port<'_>> = ports
            .map(|(object, port)| Port {
                object: ObjectId(object),
                name: &port.name,
                mode: port.mode,
                has_default: port.default.is_some(),
            })
            .collect();
        let of = |connection| Associated::Instance {
            instance: of,
            connection,
        };
        self.ties((&ports, &interface.order), &instance.connections, of, at);
        let mut inputs = Vec::with_capacity(ports.len());
        for port in ports.iter().filter(|p| p.mode == Mode::In) {
            inputs.push(Association {
                choices: Vec::new(),
                value: self.add(UNTYPED, DesignKind::Object(port.object), instance.span),
            });
        }
        drop(ports);
        let inputs = self.add(UNTYPED, DesignKind::Aggregate(inputs), instance.span);
        self.links.placed.push(Placed {
            name,
            of: interface,
            first,
            inputs,
            at,
            outputs: Vec::new(),
        });
    }

    /// Adds the associations `connections` of the ports `ports`. A connection names its port by
    /// the place in the port clause, which `order` gives the place of in `ports` unless empty.
    fn ties(
        &mut self,
        (ports, order): (&[Port<'_>], &[usize]),
        connections: &'a [Connection],
        of: impl Fn(u32) -> Associated,
        at: Place<'a>,
    ) {
        let mut is_open = vec![true; ports.len()];
        for (connection, i) in connections.iter().zip(0..) {
            let at_port = connection.port as usize;
            let at_port = order.get(at_port).copied().unwrap_or(at_port);
            let port = &ports[at_port];
            let Some(actual) = connection.actual else {
                continue;
            };
            is_open[at_port] = false;
            let span = self.du.unit.exprs[actual.index()].span;
            let at = self.place(span).unwrap_or(at);
            // The signal that has the value of the expression is the actual in its place.
            let actual = match self.anonymous.get(&of(i)) {
                Some(signal) => Ok(self.add(UNTYPED, DesignKind::Object(*signal), span)),
                None => self.copied(actual),
            };
            let Ok(actual) = actual else {
                self.build.is_short = true;
                continue;
            };
            let (to, from) = match port.mode {
                Mode::In if connection.conversions.is_empty() => {
                    let to = End::Port {
                        object: port.object,
                        part: connection.part.clone(),
                    };
                    (to, actual)
                }
                Mode::Out | Mode::Buffer | Mode::Inout => {
                    let of_actual = self.word.exprs[actual.index()].ty;
                    let from = self.part(port.object, &connection.part, span);
                    (
                        End::Actual(actual),
                        self.converted(from, &connection.conversions, of_actual, span),
                    )
                }
                Mode::In => {
                    let text = format!("conversion of the port `{}` of mode in", port.name);
                    self.log().report(at, text);
                    continue;
                }
                // Reported at the port.
                Mode::Linkage => continue,
            };
            self.links.ties.push(Tie {
                to,
                from,
                port: port.object,
                is_inout: port.mode == Mode::Inout,
                at,
                part: None,
            });
        }
        for (port, is_open) in ports.iter().zip(is_open) {
            if is_open && port.mode == Mode::In && !port.has_default {
                let text = format!("open port `{}` of mode in without a default", port.name);
                self.log().report(at, text);
            }
        }
    }

    /// The expression for a part of a port.
    fn part(&mut self, object: ObjectId, part: &[Selector], span: SpanId) -> ExprId {
        let mut prefix = self.add(UNTYPED, DesignKind::Object(object), span);
        for step in part {
            let kind = match step {
                Selector::Index(indexes) => {
                    let of = |i: &i64| DesignKind::Value(Value::Integer(*i));
                    let indexes = indexes.iter();
                    let indexes = indexes
                        .map(|i| self.add(self.number, of(i), span))
                        .collect();
                    DesignKind::Index { prefix, indexes }
                }
                Selector::Slice(range) => DesignKind::Slice {
                    prefix,
                    range: Bounds::Static(*range),
                },
                Selector::Field(field) => DesignKind::Field {
                    prefix,
                    field: *field,
                },
            };
            prefix = self.add(UNTYPED, kind, span);
        }
        prefix
    }

    /// `value` after the conversions of a formal part, the last of which gives the type `to`.
    fn converted(
        &mut self,
        mut value: ExprId,
        conversions: &[Conversion],
        to: TypeId,
        span: SpanId,
    ) -> ExprId {
        for (i, conversion) in conversions.iter().enumerate() {
            let (ty, kind) = match conversion {
                Conversion::Type(ty) => (*ty, DesignKind::Convert(value)),
                Conversion::Function(callee) => {
                    let is_last = i + 1 == conversions.len();
                    let call = Call {
                        callee: callee.clone(),
                        object: None,
                        arguments: vec![Some(value)],
                    };
                    let ty = if is_last { to } else { UNTYPED };
                    (ty, DesignKind::Call(call))
                }
            };
            value = self.add(ty, kind, span);
        }
        value
    }

    /// The expression `of` of the design unit as one of the words. Without a form for it there is
    /// a report.
    fn copied(&mut self, of: ExprId) -> R<ExprId> {
        let all = &self.du.unit.exprs;
        let mut used = BTreeSet::new();
        let mut todo = vec![of];
        while let Some(next) = todo.pop() {
            if used.insert(next) {
                operands(&all[next.index()].kind, &mut todo);
            }
        }
        // Each stands after its operands, in both tables.
        let mut new = BTreeMap::new();
        for old in used {
            let DesignExpr { ty, kind, span } = &all[old.index()];
            let made = match (ty, renamed(kind, |x| new.get(&x).copied())) {
                (Known::Known(ty), Some(kind)) => Ok((*ty, kind)),
                (Known::Unknown(why), _) => Err(explanation(self.du, *why)),
                (_, None) => Err("expression of this form as an actual".to_owned()),
            };
            match made {
                Ok((ty, kind)) => {
                    let id = self.add(ty, kind, *span);
                    new.insert(old, id);
                }
                Err(why) => {
                    let at = self.place(*span).ok_or(Stop)?;
                    self.log().report(at, why);
                    return Err(Stop);
                }
            }
        }
        new.get(&of).copied().ok_or(Stop)
    }
}

/// Adds the operands of an expression that an actual can be to `out`.
fn operands(kind: &DesignKind, out: &mut Vec<ExprId>) {
    match kind {
        DesignKind::Index { prefix, indexes } => {
            out.push(*prefix);
            out.extend(indexes);
        }
        DesignKind::Slice { prefix, .. } | DesignKind::Field { prefix, .. } => out.push(*prefix),
        DesignKind::Convert(x) | DesignKind::Qualify(x) => out.push(*x),
        DesignKind::Call(call) => out.extend(call.arguments.iter().flatten()),
        _ => {}
    }
}

/// The expression with other operands. An actual is a name, which is static, or a conversion of
/// one (IEEE 1076-2008 6.5.7.1); any other expression has an anonymous signal, or no form.
fn renamed(kind: &DesignKind, to: impl Fn(ExprId) -> Option<ExprId>) -> Option<DesignKind> {
    Some(match kind {
        DesignKind::Value(_)
        | DesignKind::Object(_)
        | DesignKind::Global(_)
        | DesignKind::Unknown(_) => kind.clone(),
        DesignKind::Index { prefix, indexes } => DesignKind::Index {
            prefix: to(*prefix)?,
            indexes: indexes.iter().map(|i| to(*i)).collect::<Option<_>>()?,
        },
        DesignKind::Slice {
            prefix,
            range: Bounds::Static(range),
        } => DesignKind::Slice {
            prefix: to(*prefix)?,
            range: Bounds::Static(*range),
        },
        DesignKind::Field { prefix, field } => DesignKind::Field {
            prefix: to(*prefix)?,
            field: *field,
        },
        DesignKind::Convert(x) => DesignKind::Convert(to(*x)?),
        DesignKind::Qualify(x) => DesignKind::Qualify(to(*x)?),
        DesignKind::Call(Call {
            callee,
            object: None,
            arguments,
        }) => DesignKind::Call(Call {
            callee: callee.clone(),
            object: None,
            arguments: arguments
                .iter()
                .map(|x| x.map_or(Some(None), |x| to(x).map(Some)))
                .collect::<Option<_>>()?,
        }),
        _ => return None,
    })
}

impl<'a> Body<'_, 'a> {
    /// The signals of the ports of the instances. Each output of a module has a placeholder.
    pub(super) fn declare_instances(&mut self) -> R<()> {
        for placed in &mut self.links.placed {
            for port in &placed.of.ports {
                let initial = match &port.default {
                    Some(cells) => cells.clone(),
                    None => port.shape.default_cells(),
                };
                let name = format!("{}.{}", placed.name, port.name);
                let mut net = Net::new(name, Rc::clone(&port.shape), placed.at, initial);
                if is_output(port.mode) {
                    for leaf in port.shape.leaves() {
                        let value = self.ops.undef(leaf.width, placed.at)?;
                        net.input(leaf.low, leaf.width, value);
                        placed.outputs.push(value);
                    }
                }
                self.nets.push(Ok(Some(net)));
            }
        }
        Ok(())
    }

    /// Finds what each association drives.
    pub(super) fn ends(&mut self) {
        let mut ties = std::mem::take(&mut self.links.ties);
        let placed = std::mem::take(&mut self.links.placed);
        for tie in &mut ties {
            tie.part = self.end(tie, &placed).ok();
        }
        self.links.ties = ties;
        self.links.placed = placed;
    }

    fn end(&mut self, tie: &Tie<'a>, placed: &[Placed<'a>]) -> R<Part> {
        if tie.is_inout {
            let from = self.made[tie.from.index()].as_ref();
            let is_name = from.is_some_and(|val| {
                let node = val.as_ref().map(|val| val.node);
                matches!(node, Ok(Node::Net { .. } | Node::Null))
            });
            if !is_name {
                return self.refuse(
                    tie.at,
                    "conversion of a port of mode inout that changes bits",
                );
            }
        }
        let (object, low, shape) = match &tie.to {
            End::Port { object, part } => {
                let net = self.net(*object, tie.at)?;
                let Some((low, shape)) = net.shape.part(part) else {
                    return self.refuse(tie.at, "part outside its port");
                };
                (object.0, low, shape)
            }
            End::Actual(actual) => {
                let val = self.made[actual.index()].clone().transpose()?;
                match val.map(|val| (val.node, val.shape)) {
                    Some((Node::Net { object, low }, shape)) => (object, low, shape),
                    Some((Node::Null, shape)) => (NOTHING, 0, shape),
                    // It is refused when its value is made.
                    None if self.is_outside(*actual) => return Err(Stop),
                    _ if tie.is_inout => {
                        self.no_name(tie, placed);
                        return Err(Stop);
                    }
                    _ => {
                        let text = "actual of an output that is not the static name of a signal";
                        return self.refuse(tie.at, text);
                    }
                }
            }
        };
        Ok(Part { object, low, shape })
    }

    /// Whether the actual of an output is a part of something that is no signal of the unit.
    fn is_outside(&self, mut actual: ExprId) -> bool {
        loop {
            actual = match design_kind(&self.word.exprs[actual.index()].kind) {
                Some(DesignKind::Global(_)) => return true,
                Some(DesignKind::Object(object)) => {
                    return matches!(self.nets.get(object.index()), Some(Err(_)));
                }
                Some(
                    DesignKind::Index { prefix, .. }
                    | DesignKind::Slice { prefix, .. }
                    | DesignKind::Field { prefix, .. },
                ) => *prefix,
                _ => return false,
            };
        }
    }

    /// Makes the instances, when the signals that they read have their values.
    pub(super) fn instances(&mut self) -> R<Vec<(Placed<'a>, OpId)>> {
        let mut all = Vec::with_capacity(self.links.placed.len());
        for mut placed in std::mem::take(&mut self.links.placed) {
            let at = placed.at;
            let mut args = Vec::new();
            for (object, port) in placed.ports(|mode| mode == Mode::In) {
                if self.net(ObjectId(object), at)?.has_gap() {
                    let text = format!("port `{}` of which a part has no actual", port.name);
                    return self.refuse(at, text);
                }
                let on_wire = self.wires.loads(object);
                if on_wire > 0 && on_wire < port.shape.width() {
                    let error = input_partly_on_pad(&port.name, &placed.name);
                    self.pad_error(at, error);
                    return Err(Stop);
                }
                for leaf in port.shape.leaves() {
                    if on_wire > 0 {
                        // The pin is a load of the wire, and the operand has no value.
                        args.push(self.ops.undef(leaf.width, at)?);
                        continue;
                    }
                    args.push(self.read(object, leaf.low, leaf.width, at)?);
                }
            }
            let spec = OpSpec::Inst {
                callee: placed.of.module,
                name: &placed.name,
                args: &args,
            };
            let op = self.ops.op(spec, at)?;
            let results = self.ops.ir.op_results(op).map(ValueId::new);
            let outputs = std::mem::take(&mut placed.outputs);
            self.replaced.extend(outputs.into_iter().zip(results));
            all.push((placed, op));
        }
        Ok(all)
    }
}
