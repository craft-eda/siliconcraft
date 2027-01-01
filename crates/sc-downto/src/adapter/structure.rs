//! The parts of a module around its statements: parameters, ports, signals, blocks and
//! instances.

use downto::design::{
    Binding, Connection, GenericKind, Init, Instance, Known, Mode, ObjectId, ObjectKind, Region,
    RegionId, RegionKind, Segment, SpanId, TypeKind, Value,
};
use sc_frontend::exchange::model::{Assign, Inst, ParamValue, Port, PortDir, Var, VarKind};

use std::collections::{BTreeMap, BTreeSet};

use super::expr::Val;
use super::shape::{Shape, positions, standard_resolution};
use super::{Adapter, R, Stop, index};
use crate::LINKAGE;

/// The port of a callee as the port map sees it.
struct Formal {
    name: String,
    mode: Mode,
    shape: Shape,
    /// The value of an open port.
    default: Option<Value>,
}

impl Adapter<'_> {
    /// The generic constants of the design entity with their values as text.
    pub(super) fn params(&mut self) {
        let du = self.du();
        for generic in &du.unit.generics {
            let GenericKind::Constant(object) = &generic.kind else {
                continue;
            };
            let object = &du.unit.objects[object.index()];
            let value = match (&object.init, object.ty.known()) {
                (Some(Init::Value(Known::Known(value))), Some(ty)) => {
                    self.value_text(value, ty.index())
                }
                _ => "<value>".to_owned(),
            };
            self.module.params.push(ParamValue {
                name: generic.name.to_string(),
                value,
            });
        }
    }

    fn value_text(&self, value: &Value, ty: usize) -> String {
        let unit = &self.du().unit;
        let literal = |ty: usize, p: i64| match &unit.types[ty].kind {
            TypeKind::Enumeration { literals, .. } => usize::try_from(p)
                .ok()
                .and_then(|p| literals.get(p))
                .map(ToString::to_string),
            _ => None,
        };
        match (value, &unit.types[ty].kind) {
            (Value::Integer(p), TypeKind::Integer { .. }) => p.to_string(),
            (Value::Integer(p), TypeKind::Enumeration { .. }) => {
                literal(ty, *p).unwrap_or_else(|| "<value>".to_owned())
            }
            (Value::Array(_), TypeKind::Array { element, .. }) => {
                let text = positions(value).and_then(|elements| {
                    elements
                        .iter()
                        .map(|&p| {
                            let name = literal(element.index(), p)?;
                            Some(name.strip_prefix('\'')?.strip_suffix('\'')?.to_owned())
                        })
                        .collect::<Option<String>>()
                });
                text.map_or_else(|| "<array>".to_owned(), |t| format!("\"{t}\""))
            }
            _ => "<value>".to_owned(),
        }
    }

    /// The variables of the ports and of the signals.
    pub(super) fn objects(&mut self) {
        let du = self.du();
        for port in &du.unit.ports {
            let done = self.port(port.object, port.mode);
            self.close(&done);
        }
        let ports: BTreeSet<ObjectId> = du.unit.ports.iter().map(|p| p.object).collect();
        let mut inputs = BTreeSet::new();
        for region in &du.unit.regions {
            if let RegionKind::Block { ports, .. } = &region.kind {
                for port in ports.iter().filter(|p| p.mode == Mode::Linkage) {
                    self.report(du.unit.objects[port.object.index()].span, LINKAGE);
                }
                inputs.extend(
                    ports
                        .iter()
                        .filter(|p| p.mode == Mode::In)
                        .map(|p| p.object),
                );
            }
        }
        for (i, object) in du.unit.objects.iter().enumerate() {
            let id = ObjectId(index(i));
            let done = match &object.kind {
                ObjectKind::Port { .. } if ports.contains(&id) => Ok(()),
                // The port map of a block drives its ports of mode `in`.
                ObjectKind::Port { .. } | ObjectKind::Signal { .. } => {
                    let init = !inputs.contains(&id);
                    self.variable(id, VarKind::Variable, init).map(|_| ())
                }
                ObjectKind::Variable { shared: true } => {
                    self.refuse(object.span, "shared variable")
                }
                ObjectKind::File { .. } => self.refuse(object.span, "file object"),
                // A constant is written where it is read; the others belong to a process or a
                // subprogram, which is reported where it is.
                ObjectKind::Constant
                | ObjectKind::Variable { shared: false }
                | ObjectKind::LoopParameter
                | ObjectKind::Parameter
                | ObjectKind::Bound => Ok(()),
            };
            self.close(&done);
        }
    }

    fn port(&mut self, id: ObjectId, mode: Mode) -> R<()> {
        let object = &self.du().unit.objects[id.index()];
        // `buffer` is driven inside and read inside and outside, like `out` (IEEE 1076-2008
        // 6.5.2). `linkage` has no direction there, so it has none here.
        let (dir, kind) = match mode {
            Mode::In => (PortDir::In, VarKind::Wire),
            Mode::Out | Mode::Buffer => (PortDir::Out, VarKind::Variable),
            Mode::Inout => (PortDir::InOut, VarKind::Tri),
            Mode::Linkage => return self.refuse(object.span, LINKAGE),
        };
        let var = self.variable(id, kind, mode != Mode::In)?;
        self.module.ports.push(Port {
            name: object.name.to_string(),
            dir,
            var,
        });
        Ok(())
    }

    /// The variable of a signal or port, with its explicit initial value when `init` is set.
    fn variable(&mut self, id: ObjectId, kind: VarKind, init: bool) -> R<u32> {
        let du = self.du();
        let object = &du.unit.objects[id.index()];
        let resolution = match &object.kind {
            ObjectKind::Signal {
                guarded: Some(_), ..
            } => return self.refuse(object.span, "guarded signal"),
            ObjectKind::Port { resolution } | ObjectKind::Signal { resolution, .. } => resolution,
            _ => return self.refuse(object.span, "object that is no signal"),
        };
        if object.package.is_some() {
            return self.refuse(object.span, "signal of a package");
        }
        if !standard_resolution(du, resolution) {
            return self.refuse(
                object.span,
                "resolution function other than that of std_logic",
            );
        }
        let shape = self.known_shape(self.unit, object.ty, object.span)?;
        if shape.width() == Some(0) {
            return self.refuse(object.span, "signal that is a null array");
        }
        let init = match &object.init {
            Some(Init::Value(Known::Known(value))) if init => {
                let value = self.constant(value, &shape, object.span)?;
                Some(self.fit_to(&value, &shape, object.span)?)
            }
            Some(Init::Value(Known::Unknown(_))) => return Err(Stop),
            _ => None,
        };
        let name = format!("{}{}", self.prefix(object.region), object.name);
        let var = self.new_var(name, kind, &shape, init, object.span);
        self.vars.insert(id, var);
        Ok(var)
    }

    fn new_var(
        &mut self,
        name: String,
        kind: VarKind,
        shape: &Shape,
        init: Option<u32>,
        span: SpanId,
    ) -> u32 {
        let ty = self.declared(shape);
        self.module.vars.push(Var {
            name,
            kind,
            ty,
            init,
            keep: false,
            span: self.span(span),
        });
        index(self.module.vars.len() - 1)
    }

    /// A net that the design does not have.
    pub(super) fn net(&mut self, name: &str, shape: &Shape, span: SpanId) -> Val {
        let name = format!("${name}{}", self.temps);
        self.temps += 1;
        let var = self.new_var(name, VarKind::Wire, shape, None, span);
        self.reference(var, shape, span)
    }

    /// The names of the blocks around a declaration of `region`, each followed by `$`.
    fn prefix(&self, region: RegionId) -> String {
        let regions = &self.du().unit.regions;
        let mut names = Vec::new();
        let mut at = Some(region);
        while let Some(id) = at {
            let r = &regions[id.index()];
            if let Some(label) = &r.label {
                names.push(match r.kind {
                    RegionKind::ForGenerate { .. } => {
                        let ordinal = self.ordinals[id.index()];
                        format!("{label}_{ordinal}$")
                    }
                    _ => format!("{label}$"),
                });
            }
            at = r.parent;
        }
        names.into_iter().rev().collect()
    }

    /// The port maps of the block statements.
    pub(super) fn blocks(&mut self) {
        for region in &self.du().unit.regions {
            let RegionKind::Block {
                guard,
                ports,
                connections,
                ..
            } = &region.kind
            else {
                continue;
            };
            if guard.is_some() {
                let done = self.refuse(region.span, "guarded block");
                self.close(&done);
            }
            for connection in connections {
                let port = &ports[connection.port as usize];
                let done = self.block_port(port.object, port.mode, connection, region.span);
                self.close(&done);
            }
        }
    }

    fn block_port(
        &mut self,
        port: ObjectId,
        mode: Mode,
        connection: &Connection,
        span: SpanId,
    ) -> R<()> {
        if !connection.part.is_empty() || !connection.conversions.is_empty() {
            return self.refuse(span, "block port associated in parts or converted");
        }
        let object = &self.du().unit.objects[port.index()];
        let var = *self.vars.get(&port).ok_or(Stop)?;
        let shape = self.known_shape(self.unit, object.ty, object.span)?;
        match (mode, connection.actual) {
            (Mode::In, Some(actual)) => {
                let lhs = self.reference(var, &shape, span);
                let rhs = self.expr(actual)?;
                self.assign(&lhs, &rhs, span)
            }
            (Mode::In, None) => {
                let Some(Init::Value(Known::Known(value))) = &object.init else {
                    return self.refuse(span, "open block port without a default");
                };
                let lhs = self.reference(var, &shape, span);
                let rhs = self.constant(value, &shape, span)?;
                self.assign(&lhs, &rhs, span)
            }
            (Mode::Out | Mode::Buffer, Some(actual)) => {
                let lhs = self.target(actual)?;
                let rhs = self.reference(var, &shape, span);
                self.assign(&lhs, &rhs, span)
            }
            (Mode::Out | Mode::Buffer, None) => Ok(()),
            (Mode::Inout, _) => self.refuse(span, "block port of mode inout"),
            // `objects` reports it at the port.
            (Mode::Linkage, _) => Err(Stop),
        }
    }

    /// A continuous assignment of `rhs` to `lhs`.
    pub(super) fn assign(&mut self, lhs: &Val, rhs: &Val, span: SpanId) -> R<()> {
        let (l, r) = self.assignment(lhs, rhs, span)?;
        let span = self.span(span);
        self.module.assigns.push(Assign {
            lhs: l,
            rhs: r,
            span,
        });
        Ok(())
    }

    pub(super) fn instance(&mut self, instance: &Instance) -> R<()> {
        let design = self.design;
        let du = self.du();
        let span = instance.span;
        let mut formals = Vec::new();
        let (module, cell) = match &instance.binding {
            Binding::Unit { unit, .. } => {
                let callee = du.children[unit.index()];
                let unit = &design.units[callee.index()].unit;
                for port in &unit.ports {
                    let object = &unit.objects[port.object.index()];
                    let ty = *object.ty.known().ok_or(Stop)?;
                    let shape = self
                        .shape(callee.index(), ty, None)
                        .or_else(|e| self.refuse(span, e))?;
                    formals.push(Formal {
                        name: object.name.to_string(),
                        mode: port.mode,
                        shape,
                        default: match &object.init {
                            Some(Init::Value(Known::Known(v))) => Some(v.clone()),
                            _ => None,
                        },
                    });
                }
                (Some(callee.0), None)
            }
            Binding::BlackBox {
                component,
                generics,
                ports,
            } => {
                if !generics.is_empty() {
                    return self.refuse(span, "generics of a component that is not bound");
                }
                for port in ports.iter().filter(|p| p.mode == Mode::Linkage) {
                    self.report(port.span, LINKAGE);
                }
                for port in ports {
                    let shape = self.known_shape(self.unit, port.ty, span)?;
                    let default = match &port.default {
                        Some(Known::Known(v)) => Some(v.clone()),
                        Some(Known::Unknown(_)) => return Err(Stop),
                        None => None,
                    };
                    formals.push(Formal {
                        name: port.name.to_string(),
                        mode: port.mode,
                        shape,
                        default,
                    });
                }
                let path = &du.unit.declarations[component.index()].path;
                let Some(Segment::Name { name, .. }) = path.last() else {
                    return self.refuse(span, "component without a name");
                };
                if self.entities.contains(name.as_str()) {
                    let text = format!(
                        "component `{name}` without a design entity in a design that has a \
                         design entity of this name"
                    );
                    return self.refuse(span, text);
                }
                (None, Some(name.to_string()))
            }
            Binding::Unknown(_) => return Err(Stop),
        };
        let mut conns = Vec::with_capacity(formals.len());
        for (i, formal) in formals.iter().enumerate() {
            let connections: Vec<&Connection> = instance
                .connections
                .iter()
                .filter(|c| c.port as usize == i)
                .collect();
            conns.push(self.connection(formal, &connections, span)?);
        }
        let conn_names = if cell.is_some() {
            formals.into_iter().map(|f| f.name).collect()
        } else {
            Vec::new()
        };
        let name = format!("{}{}", self.prefix(instance.region), instance.label);
        let span = self.span(span);
        self.module.insts.push(Inst {
            name,
            module,
            library_cell: cell,
            conn_names,
            conns,
            span,
        });
        Ok(())
    }

    /// The expression at a port of an instance.
    fn connection(
        &mut self,
        formal: &Formal,
        connections: &[&Connection],
        span: SpanId,
    ) -> R<Option<u32>> {
        if formal.mode == Mode::Linkage {
            // Reported at the port, by the unit of the port or for the component.
            return Err(Stop);
        }
        let input = formal.mode == Mode::In;
        let connection = match connections {
            [] => None,
            [c] if c.part.is_empty() && c.conversions.is_empty() => Some(*c),
            // `downto` reports these itself and gives no actual.
            _ => return self.refuse(span, "port associated in parts or converted"),
        };
        let Some(actual) = connection.and_then(|c| c.actual) else {
            let Some(value) = formal.default.as_ref().filter(|_| input) else {
                return Ok(None);
            };
            let value = self.constant(value, &formal.shape, span)?;
            return self.fit_to(&value, &formal.shape, span).map(Some);
        };
        if input {
            let value = self.expr(actual)?;
            return self.fit_to(&value, &formal.shape, span).map(Some);
        }
        let ty = self.declared(&formal.shape);
        let target = self.target(actual)?;
        if target.ty == ty {
            return self.node(&target, span).map(Some);
        }
        if formal.mode == Mode::Inout {
            return self.refuse(span, "inout port with an actual of another type");
        }
        let net = self.net("po", &formal.shape, span);
        self.assign(&target, &net, span)?;
        let net = self.again(&net);
        self.node(&net, span).map(Some)
    }
}

/// How many blocks of the same `for` generate statement are before each region.
pub(super) fn ordinals(regions: &[Region]) -> Vec<usize> {
    let mut seen = BTreeMap::new();
    regions
        .iter()
        .map(|r| {
            if !matches!(r.kind, RegionKind::ForGenerate { .. }) {
                return 0;
            }
            let count = seen
                .entry((
                    r.parent.map(RegionId::index),
                    r.label.as_ref().map(ToString::to_string),
                ))
                .or_insert(0);
            *count += 1;
            *count - 1
        })
        .collect()
}
