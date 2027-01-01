//! What a unit has on pad wires: its `inout` ports, the pins of its instances, and the
//! assignments and port maps that join them.
//!
//! A pad wire has no value. It goes from a port to the `inout` pins of instances beside the graph,
//! as entries of the attach list. The rules, their errors and the entries are those of
//! [`sc_frontend::pads`]: a port on a pad wire is `inout` whatever its mode is, an assignment or an
//! association with no logic on either side joins wires, and logic on a wire is an error. The
//! units come after those they instantiate, so the ports of a callee are those of its module.
//!
//! Each packed part of a signal is a net of its own here, as it is a port of its own.

use downto::design::{
    BinaryOp, Call, Callee, ExprId, ExprKind as DesignKind, Mode, ObjectId, Operation, RegionKind,
};
use downto::word::{Driven, Item, ItemKind};
use sc_api::diag::Diagnostic;
use sc_frontend::pads::{
    Cover, Covered, Piece, Side, Targets, Wiring, attach, body_drives, input_partly_on_pad,
    logic_drives, logic_reads, lowered_as_inout, output_partly_on_pad, partly_on_pad, pin_on_logic,
};
use sc_word::OpId;
use std::collections::{BTreeMap, BTreeSet};

use super::cells::location;
use super::emit::Place;
use super::expr::Node;
use super::inst::{Interface, Placed, Tie, is_output};
use super::nets::Part;
use super::unit::{Body, design_kind, id};
use super::{R, Stop};
use crate::vhdl::prefix;

/// What a unit has on pad wires.
#[derive(Default)]
pub(super) struct Wires {
    vars: Vec<Var>,
    /// The first of `vars` of each signal that one is made for.
    first: BTreeMap<u32, u32>,
    /// The ports that are `inout` in the module, each with its mode in words if it has another.
    ports: BTreeMap<ObjectId, Option<&'static str>>,
    /// The items that join wires.
    items: BTreeSet<usize>,
    /// The associations that join wires or have a wire on a pin.
    ties: BTreeSet<usize>,
    /// How many bits of an input of an instance are on a wire.
    loads: BTreeMap<u32, u32>,
    pieces: Vec<Piece>,
    /// [`Wiring::remap`].
    remap: BTreeMap<(u32, u32), (u32, u32)>,
    on: Covered,
}

/// A packed part of a signal.
struct Var {
    object: u32,
    low: u32,
    width: u32,
    name: String,
}

/// A run of bits of a signal: the signal, the lowest bit and the width.
type Run = (u32, u32, u32);

/// An assignment or association without logic in bits of signals: what it is, the target, what the
/// value is made of, the most significant first, and the place.
type Names<'a> = (Of, Run, Vec<Run>, Place<'a>);

/// An assignment or association without logic.
struct Join<'a> {
    of: Of,
    to: Side,
    from: Side,
    at: Place<'a>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Of {
    Item(usize),
    Tie(usize),
    /// An association of a port of mode `inout` of a block: both names are of one wire.
    Name(usize),
}

/// A pin of an instance in an association: the instance, the run of bits of its port, and that of
/// the actual.
struct Pin {
    tie: usize,
    instance: usize,
    formal: Run,
    actual: Run,
}

impl Wires {
    pub(super) fn has_port(&self, object: ObjectId) -> bool {
        self.ports.contains_key(&object)
    }

    /// The mode of a port in words when it is `inout` only in the module.
    pub(super) fn declared(&self, object: ObjectId) -> Option<&'static str> {
        *self.ports.get(&object)?
    }

    /// Whether an item or association is no logic.
    pub(super) fn has_joins(&self) -> bool {
        !self.items.is_empty() || !self.ties.is_empty()
    }

    /// Whether item `i` is no logic.
    pub(super) fn has_item(&self, i: usize) -> bool {
        self.items.contains(&i)
    }

    /// Whether association `i` is no logic.
    pub(super) fn has_tie(&self, i: usize) -> bool {
        self.ties.contains(&i)
    }

    /// How many bits of the input `object` of an instance are on a wire.
    pub(super) fn loads(&self, object: u32) -> u32 {
        self.loads.get(&object).copied().unwrap_or(0)
    }

    /// The packed parts of a run of bits, from the lowest bit up.
    fn parts(&self, (object, low, width): Run) -> Vec<(u32, u32, u32)> {
        let Some(&first) = self.first.get(&object) else {
            return Vec::new();
        };
        let vars = &self.vars[first as usize..];
        let end = low + width;
        let start = vars.partition_point(|v| v.object == object && v.low + v.width <= low);
        let vars = vars.iter().zip(first..).skip(start);
        vars.take_while(|(v, _)| v.object == object && v.low < end)
            .map(|(v, var)| {
                (
                    var,
                    low.max(v.low) - v.low,
                    end.min(v.low + v.width) - v.low,
                )
            })
            .collect()
    }

    fn side(&self, run: Run) -> Side {
        let mut list = self.parts(run);
        list.reverse();
        Side { list }
    }

    /// Whether any of the bits is on a wire, or all of them.
    fn is_on(&self, run: Run) -> (bool, bool) {
        let parts = self.parts(run);
        let any = |&(var, lo, hi): &(u32, u32, u32)| self.on.overlaps(var, Some((lo, hi)));
        let all = |&(var, lo, hi): &(u32, u32, u32)| self.on.covers(var, lo, hi);
        (parts.iter().any(any), parts.iter().all(all))
    }

    /// Puts a pin on the wires of `actual`: `of` gives the one for a packed part of the port.
    fn cover(&mut self, (formal, actual): (Run, Run), of: impl Fn(u32) -> Cover) {
        let first = self.first.get(&formal.0).copied().unwrap_or(0);
        let (formal, actual) = (self.parts(formal), self.parts(actual));
        let (mut f, mut a) = (formal.into_iter(), actual.into_iter());
        let (mut of_formal, mut of_actual) = (f.next(), a.next());
        while let (Some((pin, off, pin_end)), Some((var, lo, hi))) = (of_formal, of_actual) {
            let width = (pin_end - off).min(hi - lo);
            self.pieces.push(Piece {
                var,
                lo,
                hi: lo + width,
                of: of(pin - first),
                off,
            });
            let rest = |(var, lo, hi), next: Option<(u32, u32, u32)>| {
                if lo + width == hi {
                    next
                } else {
                    Some((var, lo + width, hi))
                }
            };
            let next = if off + width == pin_end {
                f.next()
            } else {
                None
            };
            of_formal = rest((pin, off, pin_end), next);
            let next = if lo + width == hi { a.next() } else { None };
            of_actual = rest((var, lo, hi), next);
        }
    }
}

/// The place of the first packed part of each port of `of` among those of the same direction.
fn starts(of: &Interface) -> Vec<u32> {
    let (mut inputs, mut outputs, mut pads) = (0, 0, 0);
    let ports = of.ports.iter().map(|port| {
        let next = match port.mode {
            Mode::Inout => &mut pads,
            mode if is_output(mode) => &mut outputs,
            _ => &mut inputs,
        };
        let first = *next;
        *next += id(port.shape.leaves().len());
        first
    });
    ports.collect()
}

impl<'a> Body<'_, 'a> {
    /// Finds the pad wires of the unit. The names have their values.
    pub(super) fn wire(&mut self) -> R<()> {
        let unit = &self.du.unit;
        let has_port = unit.ports.iter().any(|p| p.mode == Mode::Inout);
        let blocks = self.inout_ports_of_blocks();
        let mut formals = self.links.placed.iter().flat_map(|p| &p.of.ports);
        if !has_port && blocks.is_empty() && !formals.any(|p| p.mode == Mode::Inout) {
            return Ok(());
        }
        let before = self.log.pad_errors.len();
        let ties = std::mem::take(&mut self.links.ties);
        let placed = std::mem::take(&mut self.links.placed);
        let done = self.wire_up(&ties, &placed, &blocks);
        self.links.ties = ties;
        self.links.placed = placed;
        if self.log.pad_errors.len() > before {
            return Err(Stop);
        }
        done
    }

    /// The ports of mode `inout` of the blocks of the unit, each with its place.
    fn inout_ports_of_blocks(&self) -> Vec<(ObjectId, Place<'a>)> {
        let mut all = Vec::new();
        for region in &self.du.unit.regions {
            if let RegionKind::Block { ports, .. } = &region.kind {
                let ports = ports.iter().filter(|p| p.mode == Mode::Inout);
                let object = |o: ObjectId| self.place(self.du.unit.objects[o.index()].span);
                all.extend(ports.map(|p| (p.object, object(p.object))));
            }
        }
        all
    }

    fn wire_up(
        &mut self,
        ties: &[Tie<'a>],
        placed: &[Placed<'a>],
        blocks: &[(ObjectId, Place<'a>)],
    ) -> R<()> {
        let (runs, pins, others) = self.joins(ties, placed);
        // The entries are in the order of the signals.
        let ports = self.du.unit.ports.iter().map(|port| port.object.0);
        let mut objects: BTreeSet<u32> = ports.collect();
        for (_, to, from, _) in &runs {
            objects.extend(from.iter().chain([to]).map(|run| run.0));
        }
        let pairs = pins.iter().chain(&others);
        objects.extend(pairs.flat_map(|pin| [pin.formal.0, pin.actual.0]));
        for object in objects {
            self.vars_of(object);
        }
        let joins: Vec<Join<'_>> = runs
            .into_iter()
            .map(|(of, to, from, at)| {
                let from = from.into_iter().flat_map(|run| self.wires.side(run).list);
                let list = from.collect();
                let to = self.wires.side(to);
                Join {
                    of,
                    to,
                    from: Side { list },
                    at,
                }
            })
            .collect();
        let wiring = self.wiring(&joins, &pins);
        self.join(&joins, &wiring, ties);
        self.pad_ports(&wiring);
        let used: BTreeSet<usize> = pins.iter().chain(&others).map(|pin| pin.instance).collect();
        let starts: BTreeMap<usize, Vec<u32>> = used
            .into_iter()
            .map(|i| (i, starts(&placed[i].of)))
            .collect();
        for pin in &pins {
            let Pin { instance, .. } = *pin;
            let of = &placed[instance];
            let first = starts[&instance][(pin.formal.0 - of.first) as usize];
            self.wires.ties.insert(pin.tie);
            self.wires.cover((pin.formal, pin.actual), |k| Cover::Pin {
                inst: instance,
                pin: first + k,
            });
        }
        self.wires.remap = wiring.remap();
        self.wires.on = Covered::new(&self.wires.pieces, &wiring);
        self.other_pins(&others, &starts, ties, placed);
        self.logic_on_wires(ties, placed);
        let mut done = Ok(());
        for (object, at) in blocks {
            let width = self.net(*object, *at)?.shape.width();
            if width > 0 && !self.wires.is_on((object.0, 0, width)).1 {
                done = self.refuse(*at, "port of mode inout of a block that is on no pad wire");
            }
        }
        done
    }

    pub(super) fn pad_error(&mut self, at: Place<'_>, error: Diagnostic) {
        self.log.pad_errors.push(error.at(location(at)));
    }

    /// Makes the nets of the signal `object`.
    fn vars_of(&mut self, object: u32) {
        let Some(Ok(Some(net))) = self.nets.get(object as usize) else {
            return;
        };
        let blocks = self.du.unit.objects.get(object as usize).map(|of| {
            let (regions, ordinals) = (&self.du.unit.regions, &self.stores.ordinals);
            prefix(regions, ordinals, of.region)
        });
        let name = format!("{}{}", blocks.unwrap_or_default(), net.name);
        self.wires.first.insert(object, id(self.wires.vars.len()));
        for leaf in net.shape.leaves() {
            self.wires.vars.push(Var {
                object,
                low: leaf.low,
                width: leaf.width,
                name: format!("{name}{}", leaf.suffix),
            });
        }
    }

    /// The bits that an expression names, if it is nothing but a name.
    fn named(&self, expr: ExprId) -> Option<Run> {
        match self.made[expr.index()].as_ref()?.as_ref().ok()? {
            super::expr::Val {
                node: Node::Net { object, low },
                shape,
                ..
            } => Some((*object, *low, shape.width())),
            _ => None,
        }
    }

    /// The names that a vector is made of, the most significant first, if it is made of nothing but
    /// names.
    fn names_in(&self, expr: ExprId) -> Option<Vec<Run>> {
        let mut runs = Vec::new();
        let mut todo = vec![expr];
        while let Some(expr) = todo.pop() {
            if let Some(run) = self.named(expr) {
                runs.push(run);
                continue;
            }
            let expr = &self.word.exprs[expr.index()];
            let shape = self.types.get(expr.ty.index())?;
            match design_kind(&expr.kind)? {
                // The elements of any other array are in the order of the bits from the left.
                DesignKind::Call(Call {
                    callee: Callee::Operation(Operation::Binary(BinaryOp::Concat)),
                    arguments,
                    ..
                }) if shape.is_vector() => {
                    for argument in arguments.iter().rev() {
                        todo.push((*argument)?);
                    }
                }
                DesignKind::Convert(x) | DesignKind::Qualify(x) if shape.is_vector() => {
                    todo.push(*x);
                }
                _ => return None,
            }
        }
        Some(runs)
    }

    /// What an item drives.
    fn target(&self, item: &Item) -> Option<Run> {
        let object = match item.target.of {
            Driven::Object(object) => object.0,
            Driven::State(state) => self.stores.net(state),
            Driven::Global(_) => return None,
        };
        let Some(Ok(Some(net))) = self.nets.get(object as usize) else {
            return None;
        };
        let (low, shape) = net.shape.part(&item.target.part)?;
        Some((object, low, shape.width()))
    }

    /// The assignments and associations without logic, the pins of mode `inout`, and the other
    /// pins that have a name as the actual.
    fn joins(
        &mut self,
        ties: &[Tie<'a>],
        placed: &[Placed<'a>],
    ) -> (Vec<Names<'a>>, Vec<Pin>, Vec<Pin>) {
        let mut runs = Vec::new();
        for (i, item) in self.word.items.iter().enumerate() {
            if let ItemKind::Assign { data } = item.kind
                && let (Some(to), Some(from)) = (self.target(item), self.names_in(data))
            {
                runs.push((Of::Item(i), to, from, self.item_place(item)));
            }
        }
        let (mut pins, mut others) = (Vec::new(), Vec::new());
        for (i, tie) in ties.iter().enumerate() {
            let Some(Part { object, low, shape }) = &tie.part else {
                continue;
            };
            // Anything else than a name is logic.
            let Some(from) = self.named(tie.from) else {
                continue;
            };
            let to = (*object, *low, shape.width());
            let Some(instance) = instance(placed, tie.port.0) else {
                let of = if tie.is_inout {
                    Of::Name(i)
                } else {
                    Of::Tie(i)
                };
                runs.push((of, to, vec![from], tie.at));
                continue;
            };
            let is_formal = |run: Run| run.0 == tie.port.0;
            let (formal, actual) = if is_formal(to) {
                (to, from)
            } else {
                (from, to)
            };
            if tie.is_inout && self.is_anonymous(actual.0) {
                self.no_name(tie, placed);
                continue;
            }
            let pin = Pin {
                tie: i,
                instance,
                formal,
                actual,
            };
            if tie.is_inout {
                pins.push(pin);
            } else {
                others.push(pin);
            }
        }
        (runs, pins, others)
    }

    fn wiring(&self, joins: &[Join<'a>], pins: &[Pin]) -> Wiring {
        let ports = &self.du.unit.ports;
        let bits = |run: Run| {
            let all = self.wires.parts(run).into_iter();
            all.flat_map(|(var, lo, hi)| (lo..hi).map(move |bit| (var, bit)))
        };
        let whole = |object: ObjectId| {
            let net = self.nets.get(object.index());
            let width = match net {
                Some(Ok(Some(net))) => net.shape.width(),
                _ => 0,
            };
            (object.0, 0, width)
        };
        let inout = ports.iter().filter(|p| p.mode == Mode::Inout);
        let of_ports: Vec<_> = inout.flat_map(|p| bits(whole(p.object))).collect();
        let of_pins: Vec<_> = pins.iter().flat_map(|pin| bits(pin.actual)).collect();
        let is_port: BTreeSet<u32> = ports.iter().map(|p| p.object.0).collect();
        let sides = joins.iter().map(|j| (&j.to, &j.from));
        Wiring::new(&of_ports, &of_pins, sides, |var| {
            is_port.contains(&self.wires.vars[var as usize].object)
        })
    }

    /// Takes the joins on a wire, with the errors of those that may not be there.
    fn join(&mut self, joins: &[Join<'a>], wiring: &Wiring, ties: &[Tie<'a>]) {
        let sides = joins.iter().filter(|j| !matches!(j.of, Of::Name(_)));
        let mut targets = Targets::new(wiring, sides.map(|j| (&j.to, &j.from)));
        let items = self.word.items.iter().filter_map(|item| self.target(item));
        let ties = ties.iter().filter(|tie| !tie.is_inout);
        let ties = ties.filter_map(|tie| {
            let Part { object, low, shape } = tie.part.as_ref()?;
            Some((*object, *low, shape.width()))
        });
        for run in items.chain(ties) {
            for (var, lo, hi) in self.wires.parts(run) {
                targets.drive(var, lo, hi);
            }
        }
        let mut errors = Vec::new();
        for (i, join) in joins.iter().enumerate() {
            let what = match join.of {
                Of::Item(_) => "assignment",
                Of::Tie(_) | Of::Name(_) => "port map",
            };
            let name = |var: u32| self.wires.vars[var as usize].name.as_str();
            let found = wiring.connection(i, (&join.to, &join.from), &targets, what, name);
            let Some(found) = found else {
                continue;
            };
            match join.of {
                Of::Item(i) => drop(self.wires.items.insert(i)),
                Of::Tie(i) | Of::Name(i) => drop(self.wires.ties.insert(i)),
            }
            // One wire with two names is no short, and has no target.
            if !matches!(join.of, Of::Name(_)) {
                errors.extend(found.into_iter().map(|error| (join.at, error)));
            }
        }
        for (at, error) in errors {
            self.pad_error(at, error);
        }
    }

    /// The ports of the unit on a wire.
    fn pad_ports(&mut self, wiring: &Wiring) {
        let on: BTreeSet<u32> = wiring.pad_bits().into_iter().map(|(var, _)| var).collect();
        let mut count = 0;
        for port in &self.du.unit.ports {
            let object = &self.du.unit.objects[port.object.index()];
            let at = self.place(object.span);
            let Some(Ok(Some(net))) = self.nets.get(port.object.index()) else {
                continue;
            };
            let parts = self.wires.parts((port.object.0, 0, net.shape.width()));
            let declared = match port.mode {
                Mode::Inout => None,
                _ if !parts.iter().any(|(var, ..)| on.contains(var)) => continue,
                mode if is_output(mode) => Some("output"),
                _ => Some("input"),
            };
            if let Some(dir) = declared {
                let mut bits = parts
                    .iter()
                    .flat_map(|&(var, _, hi)| (0..hi).map(move |b| (var, b)));
                if !bits.all(|(var, bit)| wiring.is_pad(var, bit)) {
                    self.pad_error(at, partly_on_pad(object.name.as_str(), dir));
                }
                let note =
                    lowered_as_inout(object.name.as_str(), self.du.unit.entity.as_str(), dir);
                self.log.pads.push(note.at(location(at)));
            }
            for (var, lo, hi) in parts {
                let name = self.wires.vars[var as usize].name.clone();
                self.wires.pieces.push(Piece {
                    var,
                    lo,
                    hi,
                    of: Cover::Port { port: count, name },
                    off: 0,
                });
                count += 1;
            }
            self.wires.ports.insert(port.object, declared);
        }
    }

    /// The pins of mode `in` and `out`: those of cells are on the wires, the others are logic.
    fn other_pins(
        &mut self,
        pins: &[Pin],
        starts: &BTreeMap<usize, Vec<u32>>,
        ties: &[Tie<'a>],
        placed: &[Placed<'a>],
    ) {
        for pin in pins {
            let (is_any, is_all) = self.wires.is_on(pin.actual);
            if !is_any {
                continue;
            }
            let (of, at) = (&placed[pin.instance], ties[pin.tie].at);
            let port = (pin.formal.0 - of.first) as usize;
            let formal = &of.of.ports[port];
            let is_output = is_output(formal.mode);
            if of.of.is_cell && is_all {
                let inst = pin.instance;
                let first = starts[&inst][port];
                self.wires.ties.insert(pin.tie);
                self.wires.cover((pin.formal, pin.actual), |k| {
                    if is_output {
                        Cover::Drive {
                            inst,
                            result: first + k,
                        }
                    } else {
                        Cover::Load {
                            inst,
                            pin: first + k,
                        }
                    }
                });
                if !is_output {
                    *self.wires.loads.entry(pin.formal.0).or_default() += pin.formal.2;
                }
                continue;
            }
            let name = self.wire_name(pin.actual);
            let error = match (of.of.is_cell, is_output) {
                (true, true) => output_partly_on_pad(&formal.name, &of.name, &name),
                (true, false) => input_partly_on_pad(&formal.name, &of.name),
                (false, true) => body_drives(&formal.name, &of.name, &name),
                (false, false) => logic_reads(&name),
            };
            self.pad_error(at, error);
            self.wires.ties.insert(pin.tie);
        }
    }

    /// The name of the first wire in a run of bits.
    fn wire_name(&self, run: Run) -> String {
        let parts = self.wires.parts(run).into_iter();
        let mut on = parts.filter(|&(var, lo, hi)| self.wires.on.overlaps(var, Some((lo, hi))));
        let var = on.next().map_or(0, |(var, ..)| var as usize);
        self.wires.vars[var].name.clone()
    }

    /// The items and associations that drive a wire and are no connection.
    fn logic_on_wires(&mut self, ties: &[Tie<'a>], placed: &[Placed<'a>]) {
        let mut all = Vec::new();
        for (i, item) in self.word.items.iter().enumerate() {
            if !self.wires.has_item(i)
                && let Some(run) = self.target(item)
            {
                all.push((run, None, self.item_place(item)));
            }
        }
        for (i, tie) in ties.iter().enumerate() {
            if !self.wires.has_tie(i)
                && let Some(Part { object, low, shape }) = &tie.part
            {
                let run = (*object, *low, shape.width());
                let pin = instance(placed, tie.port.0).map(|i| (i, tie.port.0));
                all.push((run, pin, tie.at));
            }
        }
        for (run, pin, at) in all {
            if !self.wires.is_on(run).0 {
                continue;
            }
            let name = self.wire_name(run);
            let of = pin.map(|(i, object)| {
                let of = &placed[i];
                (&of.of.ports[(object - of.first) as usize], of)
            });
            let error = match of {
                Some((formal, of)) => body_drives(&formal.name, &of.name, &name),
                None => logic_drives(&name),
            };
            self.pad_error(at, error);
        }
    }

    /// Refuses the read of bits of a signal that are on a wire.
    pub(super) fn off_wires(&mut self, run: Run, at: Place<'_>) -> R<()> {
        if self.wires.pieces.is_empty() || !self.wires.is_on(run).0 {
            return Ok(());
        }
        let error = logic_reads(&self.wire_name(run));
        self.pad_error(at, error);
        Err(Stop)
    }

    /// Whether a signal stands for the expression in a port map.
    fn is_anonymous(&self, object: u32) -> bool {
        let own = self.du.unit.objects.len();
        (own..own + self.word.anonymous.len()).contains(&(object as usize))
    }

    /// Refuses an association of a port of mode `inout` with something else than a name.
    pub(super) fn no_name(&mut self, tie: &Tie<'a>, placed: &[Placed<'a>]) {
        let Some(i) = instance(placed, tie.port.0) else {
            let text = "actual of a port of mode inout that is not the static name of a signal";
            self.log.report(tie.at, text);
            return;
        };
        let of = &placed[i];
        let port = &of.of.ports[(tie.port.0 - of.first) as usize];
        let declared = port.declared;
        let pad = declared.map_or(String::new(), |d| format!(" (a pad port, declared {d})"));
        let error = pin_on_logic(&format!("`{}`{pad}", port.name), &of.name);
        self.pad_error(tie.at, error);
    }

    /// Adds the `inout` ports and the attach list to the module, whose instances are `ops`.
    pub(super) fn write_wires(&mut self, ops: &[OpId]) -> R<()> {
        let wires = std::mem::take(&mut self.wires);
        let m = self.ops.m;
        for port in &self.du.unit.ports {
            if !wires.has_port(port.object) {
                continue;
            }
            let Some(Ok(Some(net))) = self.nets.get(port.object.index()) else {
                return Err(Stop);
            };
            let name = net.name.clone();
            for leaf in net.shape.leaves() {
                let name = format!("{name}{}", leaf.suffix);
                let index = self.ops.ir.add_inout(m, &name, leaf.width);
                let index = self.ops.done(index)?;
                if leaf.is_vector && leaf.width == 1 {
                    let marked = self.ops.ir.set_inout_vector(m, index);
                    self.ops.done(marked)?;
                }
            }
        }
        let ops: Vec<Option<OpId>> = ops.iter().copied().map(Some).collect();
        let name = |var: u32| wires.vars[var as usize].name.as_str();
        let done = attach((self.ops.ir, m), &ops, &wires.pieces, &wires.remap, name);
        self.wires = wires;
        self.ops.done(done)
    }
}

/// The instance with the port that is the signal `object`.
fn instance(placed: &[Placed<'_>], object: u32) -> Option<usize> {
    let after = placed.partition_point(|p| p.first <= object);
    let i = after.checked_sub(1)?;
    let is_port = (object - placed[i].first) < id(placed[i].of.ports.len());
    is_port.then_some(i)
}
