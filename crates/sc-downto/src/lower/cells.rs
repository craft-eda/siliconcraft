//! The components and entities that stand for a library cell.
//!
//! A component without a design entity is the cell of its name, or the one that an entry of the
//! black boxes gives for its generics. An entity that an entry names is not looked into. The
//! rules for both are those of [`sc_frontend::cells`]. A name of VHDL has no case, so one is
//! first looked for as `downto` gives it and then without case.

use downto::design::{
    Binding, BlackBoxGeneric, BlackBoxGenericKind, DeclarationId, Design, DesignUnit, GenericKind,
    Init, Known, Mode, Region, RegionKind, Segment, SpanId, TypeId, TypeKind, Value,
};
use downto::word::WordUnit;
use sc_api::diag::{Diagnostic, Location};
use sc_core::id::LibCellId;
use sc_core::names::split_bus_bit;
use sc_frontend::cells::{
    BlackBox, BlackBoxes, CellModule, CellPort, Cells, Dir, Library, Standing, parameter_twice,
};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::drivers::Sides;
use super::emit::Place;
use super::inst::{Formal, Interface};
use super::shape::{self, Entry, Shape};
use super::{Build, Log, R, Stop};
use crate::LINKAGE;
use crate::vhdl::{Class, literal};

/// The cells of a run.
pub(super) struct Boxes<'a> {
    library: Library<'a>,
    entries: BlackBoxes<'a>,
    cells: Cells<'a>,
    /// The cell for each name that was looked for.
    named: BTreeMap<String, Option<&'a str>>,
    /// The modules of the units.
    units: BTreeSet<String>,
    pub(super) errors: Vec<Diagnostic>,
}

/// What stands for a cell: a component or an entity.
pub(super) struct Standin<'s, 'a> {
    /// The library of an entity. A component has none.
    pub(super) library: Option<&'s str>,
    pub(super) name: &'s str,
    /// The generics with their values as text.
    pub(super) generics: Vec<(String, String)>,
    /// The ports, each with its place.
    pub(super) ports: Vec<(Formal, Place<'a>)>,
    pub(super) is_top: bool,
    pub(super) at: Place<'a>,
}

impl<'a> Boxes<'a> {
    pub(super) fn new(library: Library<'a>) -> Self {
        Self {
            library,
            entries: BlackBoxes::new(library.black_boxes),
            cells: Cells::new(library.libs),
            named: BTreeMap::new(),
            units: BTreeSet::new(),
            errors: Vec::new(),
        }
    }

    /// Takes the names of the modules of the units, which no cell can have.
    pub(super) fn modules<'n>(&mut self, names: impl Iterator<Item = &'n str>) {
        self.units.extend(names.map(str::to_owned));
    }

    /// The names of the entries with a library, or of those without one. The dot of an entry is
    /// always the end of a library, so no extended identifier with a dot has one.
    fn names(&self, has_library: bool) -> impl Iterator<Item = &'a str> + Clone {
        let all = self.library.black_boxes.iter().map(|b| b.module.as_str());
        all.filter(move |name| name.contains('.') == has_library)
    }

    /// The names of the entries for the entity `name` of `library`, or for a component, which has
    /// no library. An entry with the library comes before one without it. There are several names
    /// when they differ in their case only and none is equal to `name`.
    pub(super) fn entries_of(&self, library: Option<&str>, name: &str) -> Vec<&'a str> {
        let (name, is_extended) = plain(name);
        let library = library.map(|library| plain(library).0);
        if let Some(library) = library.filter(|library| !library.contains('.')) {
            let whole = (format!("{library}.{name}"), is_extended);
            let found = fitting(&whole, self.names(true));
            if !found.is_empty() {
                return found;
            }
        }
        fitting(&(name, is_extended), self.names(false))
    }

    pub(super) fn is_cell(&self, name: &str) -> bool {
        self.library.libs.is_some_and(|l| l.cell(name).is_some())
    }

    pub(super) fn unused(&self) -> Vec<Diagnostic> {
        self.entries.unused()
    }

    /// The entries of [`Self::unused`] that are sure for a design that is refused, where a unit
    /// with an error can hide what it instantiates: those whose name no unit and no component has.
    pub(super) fn absent(&self, design: &Design) -> Vec<Diagnostic> {
        let mut names = BTreeSet::new();
        for du in &design.units {
            let unit = &du.unit;
            // A statement that is not elaborated hides its instances.
            let is_hidden = |region: &Region| matches!(region.kind, RegionKind::Unknown(_));
            if unit.regions.iter().any(is_hidden) {
                return Vec::new();
            }
            names.extend(self.entries_of(Some(unit.library.as_str()), unit.entity.as_str()));
            for instance in &unit.instances {
                match instance.binding {
                    Binding::Unit { .. } => {}
                    Binding::BlackBox { component, .. } => {
                        if let Some(name) = component_name(du, component) {
                            names.extend(self.entries_of(None, name));
                        }
                    }
                    // Nothing says what it would be.
                    Binding::Unknown(_) => return Vec::new(),
                }
            }
        }
        self.entries
            .unused_where(|b| !names.contains(b.module.as_str()))
    }

    /// The library cell of the name `name`.
    fn named(&mut self, name: &str) -> Option<&'a str> {
        let libs = self.library.libs?;
        *self.named.entry(name.to_owned()).or_insert_with(|| {
            let all = (0..libs.cell_count()).map(LibCellId::new);
            spelled(name, all.map(|id| libs.master(id).name.as_str()))
        })
    }

    /// The cell of the entry with a name of `entries` that fits the generics of `of`, and none
    /// without a name. `names` has the generics with the names of all entries. An entry that fits
    /// `names` comes first, and then one that fits with names that are its own without case.
    fn cell_of(
        &mut self,
        of: &Standin<'_, 'a>,
        entries: &[&str],
        names: &[(String, String)],
        at: &Location,
    ) -> Result<Option<&'a str>, Diagnostic> {
        let Some(module) = entries.first() else {
            return Ok(None);
        };
        let pairs = texts(names);
        let fits = |b: &BlackBox, pairs: &[(&str, &str)]| {
            entries.contains(&b.module.as_str()) && b.matches(&b.module, pairs)
        };
        let is_equal = |b: &BlackBox| fits(b, &pairs);
        if self.library.black_boxes.iter().any(is_equal) {
            return (self.entries).cell_by(module, &pairs, of.is_top, at, is_equal);
        }
        self.entries.cell_by(module, &pairs, of.is_top, at, |b| {
            let own = renamed(&of.generics, std::iter::once(b));
            fits(b, &texts(&own))
        })
    }

    /// The port `name` as the cell spells it: the name of a pin, or that of a bus of them.
    fn port(&self, cell: &str, name: &str) -> String {
        let pins = self.cells.master(cell).map_or(&[][..], |m| &m.pins);
        let names = pins.iter().flat_map(|pin| {
            let bus = split_bus_bit(&pin.name, ('[', ']')).map(|(base, _)| base);
            [Some(pin.name.as_str()), bus].into_iter().flatten()
        });
        spelled(name, names).map_or_else(|| plain(name).0, str::to_owned)
    }
}

/// The ports `formals` of a component or an entity in the order of the library module `made`,
/// where `at` has the place of each that has bits, and one for each port of `made` that they
/// leave out. Those without bits come last. The second value is the place of each of `formals`.
fn in_library_order(
    formals: Vec<Formal>,
    made: &CellModule,
    at: &[usize],
) -> (Vec<Formal>, Vec<usize>) {
    let mut slots: Vec<Option<Formal>> = made.ports.iter().map(|_| None).collect();
    let mut at = at.iter();
    let mut nulls = Vec::new();
    let mut order = Vec::with_capacity(formals.len());
    for formal in formals {
        if let Some(&k) = (formal.shape.width() > 0).then(|| at.next()).flatten() {
            order.push(k);
            slots[k] = Some(formal);
        } else {
            order.push(made.ports.len() + nulls.len());
            nulls.push(formal);
        }
    }
    let all = slots.into_iter().zip(&made.ports).map(|(formal, port)| {
        formal.unwrap_or_else(|| Formal {
            name: port.name.clone(),
            mode: match port.dir {
                Dir::In => Mode::In,
                Dir::Out => Mode::Out,
                Dir::InOut => Mode::Inout,
            },
            declared: None,
            shape: Rc::new(if port.width == 1 {
                Shape::bit(Class::Logic)
            } else {
                Shape::integer(port.width, false)
            }),
            default: None,
        })
    });
    (all.chain(nulls).collect(), order)
}

/// The characters of a name of VHDL, and whether it is an extended identifier, whose case counts
/// (IEEE 1076-2008 15.4.3).
fn plain(name: &str) -> (String, bool) {
    let inner = name.strip_prefix('\\').and_then(|n| n.strip_suffix('\\'));
    match inner {
        Some(inner) => (inner.replace("\\\\", "\\"), true),
        None => (name.to_owned(), false),
    }
}

/// The one of `all` that the name `name` of VHDL stands for: the equal one, or else the only one
/// that is equal without case.
fn spelled<'n>(name: &str, all: impl Iterator<Item = &'n str> + Clone) -> Option<&'n str> {
    match fitting(&plain(name), all).as_slice() {
        [one] => Some(one),
        _ => None,
    }
}

/// Those of `all` that what [`plain`] gives for a name of VHDL can stand for, each once: the equal
/// one, or else all that are equal without case.
fn fitting<'n>(
    (name, is_extended): &(String, bool),
    all: impl Iterator<Item = &'n str> + Clone,
) -> Vec<&'n str> {
    if let Some(same) = all.clone().find(|n| *n == name) {
        return vec![same];
    }
    let mut found = Vec::new();
    for other in all.filter(|n| !is_extended && n.eq_ignore_ascii_case(name)) {
        if !found.contains(&other) {
            found.push(other);
        }
    }
    found
}

/// The name of the component with the declaration `component` of `du`.
pub(super) fn component_name(du: &DesignUnit, component: DeclarationId) -> Option<&str> {
    match du.unit.declarations[component.index()].path.last() {
        Some(Segment::Name { name, .. }) => Some(name.as_str()),
        _ => None,
    }
}

/// The error for the entry `b` that names one of `generics` twice, which a name without case
/// allows in a text with case.
fn named_twice(b: &BlackBox, generics: &[(String, String)], at: &Location) -> Option<Diagnostic> {
    let names = b.parameters.iter().map(|(name, _)| name).chain(&b.ignore);
    let (first, again) = names.clone().enumerate().find_map(|(i, name)| {
        let mut others = names.clone().skip(i + 1);
        let again = others.find(|other| other.eq_ignore_ascii_case(name))?;
        // A generic for each of them is there when one has an extended identifier.
        let of = generics
            .iter()
            .filter(|(g, _)| plain(g).0.eq_ignore_ascii_case(name));
        (of.count() == 1).then_some((name, again))
    })?;
    Some(parameter_twice(b, first, again).at(at.clone()))
}

/// The generics with the names of the parameters of `entries`, and those that none has as they are.
fn renamed<'b>(
    generics: &[(String, String)],
    entries: impl Iterator<Item = &'b BlackBox> + Clone,
) -> Vec<(String, String)> {
    let names = entries.flat_map(|b| b.parameters.iter().map(|(n, _)| n).chain(&b.ignore));
    let names = names.map(String::as_str);
    let of = |(name, value): &(String, String)| {
        let name = spelled(name, names.clone()).map_or_else(|| plain(name).0, str::to_owned);
        (name, value.clone())
    };
    generics.iter().map(of).collect()
}

fn texts(pairs: &[(String, String)]) -> Vec<(&str, &str)> {
    pairs.iter().map(|(n, v)| (&**n, &**v)).collect()
}

pub(super) fn location(at: Place<'_>) -> Location {
    Location::Span {
        file: at.path.to_string(),
        start: at.start.into(),
        end: at.end.into(),
    }
}

impl<'a> Build<'a> {
    /// The library module of the cell that `of` stands for.
    pub(super) fn cell(&mut self, of: Standin<'_, 'a>) -> R<Interface> {
        let entries = self.boxes.entries_of(of.library, of.name);
        let module = entries.first();
        let module = module.map_or_else(|| plain(of.name).0, |entry| (*entry).to_owned());
        let at = location(of.at);
        let own = self.boxes.library.black_boxes.iter();
        let own = own.filter(|b| entries.contains(&b.module.as_str()));
        let twice = own.clone().find_map(|b| named_twice(b, &of.generics, &at));
        if let Some(d) = twice {
            self.boxes.errors.push(d);
            return Err(Stop);
        }
        let generics = renamed(&of.generics, own);
        let cell = match self.boxes.cell_of(&of, &entries, &generics, &at) {
            Ok(Some(cell)) => cell.to_owned(),
            Ok(None) if !generics.is_empty() => {
                let given: Vec<_> = generics.iter().map(|(n, v)| format!("{n}={v}")).collect();
                let text = format!(
                    "component `{}` with the generics {}, which the library cell of its name has \
                     not, and without an entry of the black boxes",
                    of.name,
                    given.join(", ")
                );
                self.log.report(of.at, text);
                return Err(Stop);
            }
            Ok(None) => self
                .boxes
                .named(of.name)
                .map_or_else(|| module.clone(), str::to_owned),
            Err(d) => {
                self.boxes.errors.push(d);
                return Err(Stop);
            }
        };
        if self.boxes.units.contains(&cell) {
            let text = format!(
                "component `{}` as the cell `{cell}` in a design that has a design entity of this \
                 name",
                of.name
            );
            self.log.report(of.at, text);
            return Err(Stop);
        }
        let standing = Standing {
            module: &module,
            cell: &cell,
            at: &at,
        };
        let mut ports = Vec::with_capacity(of.ports.len());
        let mut formals = Vec::with_capacity(of.ports.len());
        let mut is_bad = false;
        for (formal, at) in of.ports {
            let dir = match formal.mode {
                Mode::In => Dir::In,
                Mode::Out | Mode::Buffer => Dir::Out,
                Mode::Inout => Dir::InOut,
                Mode::Linkage => {
                    self.log.report(at, LINKAGE);
                    is_bad = true;
                    continue;
                }
            };
            let width = formal.shape.width();
            let name = self.boxes.port(&cell, &formal.name);
            // A null array has no pin.
            if width > 0 {
                match bits(standing, &name, &formal.shape) {
                    Ok(()) => ports.push(CellPort { name, dir, width }),
                    Err(d) => {
                        self.boxes.errors.push(d);
                        is_bad = true;
                    }
                }
            }
            formals.push(formal);
        }
        if is_bad {
            return Err(Stop);
        }
        let boxes = &mut self.boxes;
        match boxes.cells.black_box(&mut self.ir, standing, ports) {
            Ok((made, at)) => {
                let (formals, order) = in_library_order(formals, made, &at);
                Ok(Interface {
                    module: made.word,
                    ports: formals,
                    order,
                    is_cell: true,
                    sides: Sides::default(),
                })
            }
            Err(d) => {
                boxes.errors.push(d);
                Err(Stop)
            }
        }
    }

    /// The library module that the entity `du` stands for.
    pub(super) fn entity(
        &mut self,
        du: &'a DesignUnit,
        word: &WordUnit,
        is_top: bool,
    ) -> R<Interface> {
        let unit = &du.unit;
        let at = self.log.place(du.span(unit.entity_span)).ok_or(Stop)?;
        let types = shape::table(du, word);
        let mut is_bad = false;
        let mut generics = Vec::with_capacity(unit.generics.len());
        for generic in &unit.generics {
            let value = match &generic.kind {
                GenericKind::Constant(object) => {
                    let object = &unit.objects[object.index()];
                    match (&object.init, object.ty) {
                        (Some(Init::Value(Known::Known(value))), Known::Known(ty)) => {
                            text(du, value, ty).ok_or("generic without a value as text")
                        }
                        _ => Err("generic without a known value"),
                    }
                }
                GenericKind::Type(_) => Err("generic type"),
                GenericKind::Subprogram(_) => Err("generic subprogram"),
                GenericKind::Package(_) => Err("generic package"),
            };
            let name = generic.name.as_str();
            is_bad |= !self
                .log
                .generic(du, (name, generic.span), value, &mut generics, at);
        }
        let mut ports = Vec::with_capacity(unit.ports.len());
        for port in &unit.ports {
            let object = &unit.objects[port.object.index()];
            let default = match &object.init {
                Some(Init::Value(value)) => Some(value),
                _ => None,
            };
            let port = (object.name.as_str(), port.mode, object.ty, default);
            match self.log.formal(du, &types, port, object.span, at) {
                Ok(port) => ports.push(port),
                Err(Stop) => is_bad = true,
            }
        }
        if is_bad {
            return Err(Stop);
        }
        self.cell(Standin {
            library: Some(unit.library.as_str()),
            name: unit.entity.as_str(),
            generics,
            ports,
            is_top,
            at,
        })
    }
}

impl<'a> Log<'a> {
    /// The generics of a component with their values as text.
    pub(super) fn generics(
        &mut self,
        du: &'a DesignUnit,
        all: &[BlackBoxGeneric],
        at: Place<'a>,
    ) -> R<Vec<(String, String)>> {
        let mut out = Vec::with_capacity(all.len());
        let mut is_bad = false;
        for generic in all {
            let value = match &generic.kind {
                BlackBoxGenericKind::Constant {
                    ty: Known::Known(ty),
                    value: Known::Known(value),
                } => text(du, value, *ty).ok_or("generic without a value as text"),
                BlackBoxGenericKind::Constant { .. } => Err("generic without a known value"),
                BlackBoxGenericKind::Type(_) => Err("generic type"),
                BlackBoxGenericKind::Subprogram(_) => Err("generic subprogram"),
                BlackBoxGenericKind::Package(_) => Err("generic package"),
            };
            let name = generic.name.as_str();
            is_bad |= !self.generic(du, (name, generic.span), value, &mut out, at);
        }
        if is_bad { Err(Stop) } else { Ok(out) }
    }

    /// Adds a generic with its value, or reports why it has none. Gives whether it has one.
    fn generic(
        &mut self,
        du: &'a DesignUnit,
        (name, span): (&str, SpanId),
        value: Result<String, &str>,
        out: &mut Vec<(String, String)>,
        at: Place<'a>,
    ) -> bool {
        match value {
            Ok(value) => {
                out.push((name.to_owned(), value));
                true
            }
            Err(what) => {
                let at = self.place(du.span(span)).unwrap_or(at);
                self.report(at, format!("{what}, `{name}`, of a black box"));
                false
            }
        }
    }

    /// A port of a component or an entity that stands for a cell.
    pub(super) fn formal(
        &mut self,
        du: &'a DesignUnit,
        types: &[Entry],
        (name, mode, ty, default): (&str, Mode, Known<TypeId>, Option<&Known<Value>>),
        span: SpanId,
        at: Place<'a>,
    ) -> R<(Formal, Place<'a>)> {
        let at = self.place(du.span(span)).unwrap_or(at);
        let shape = match ty {
            Known::Known(ty) => match &types[ty.index()] {
                Entry::Known(shape) => Ok(Rc::clone(shape)),
                Entry::Open { .. } => Err("open index range".to_owned()),
                Entry::Bad(why) => Err(why.clone()),
            },
            Known::Unknown(u) => Err(super::unit::explanation(du, u)),
        };
        let formal = shape.and_then(|shape| {
            let default = match default {
                None => None,
                Some(Known::Known(value)) => Some(shape.cells(value)?),
                Some(Known::Unknown(u)) => return Err(super::unit::explanation(du, *u)),
            };
            Ok(Formal {
                name: name.to_owned(),
                mode,
                declared: None,
                shape,
                default,
            })
        });
        match formal {
            Ok(formal) => Ok((formal, at)),
            Err(why) => {
                self.report(at, format!("port `{name}`: {why}"));
                Err(Stop)
            }
        }
    }
}

/// The value of a generic as text: a literal of its type, and of a physical type the number of
/// its primary unit.
fn text(du: &DesignUnit, value: &Value, ty: TypeId) -> Option<String> {
    match (value, &du.unit.types[ty.index()].kind) {
        (Value::Real(r), _) => Some(format!("{:?}", r.get())),
        (Value::Integer(n), TypeKind::Physical { units, .. }) => {
            Some(format!("{n} {}", units.first()?.name))
        }
        _ => literal(&du.unit, value, ty),
    }
}

/// Checks that bit `k` of a port is its element `k`, as the pins are bound.
fn bits(of: Standing<'_>, port: &str, shape: &Shape) -> Result<(), Diagnostic> {
    match shape {
        Shape::Scalar(s) if !matches!(s.class, Class::Integer | Class::Enum) => Ok(()),
        Shape::Scalar(_) => Err(of.unpacked(port, "a number or an enumeration")),
        Shape::Vector { dim, .. } => {
            let range = (dim.left.into(), dim.right.into());
            of.check_ranges(port, &[range], dim.len.into())
        }
        Shape::Array { .. } => Err(of.unpacked(port, "an array of other elements than bits")),
        Shape::Record { .. } => Err(of.unpacked(port, "a record")),
    }
}
