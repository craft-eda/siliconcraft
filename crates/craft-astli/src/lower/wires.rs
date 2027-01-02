//! What a module has on pad wires: its `inout` ports, the pins of its instances, and the
//! assignments that join them.
//!
//! A pad wire has no value. It goes from a port to the `inout` pins of instances beside the
//! graph, as entries of the attach list. The rules, their errors and the entries are those of
//! `craft_frontend::pads`: a port on a pad wire is `inout` whatever it is declared, an assignment
//! with no logic on either side joins wires, and logic on a wire is an error. The instances see
//! the ports of a callee as it was lowered, so the callees come first.

use std::collections::{BTreeMap, BTreeSet};

use astli_ir::{
    Bits, Connection, Direction, Instance, Link, Module, ModuleId, NodeKind, Of, Op, Part,
    SignalId, Source, Uses, ValueId,
};
use craft_api::diag::Diagnostic;
use craft_frontend::pads::{
    Cover, Covered, Piece, Side, Targets, Wiring, attach, body_drives, input_partly_on_pad,
    logic_drives, logic_reads, lowered_as_inout, output_partly_on_pad, partly_on_pad, pin_on_logic,
    unpacked_port,
};
use craft_word::{MAX_WIDTH, OpId, WModuleId, WordIr};

use super::module::Interface;
use super::{names, slices, survey};
use crate::cells::location;
use crate::design::Read;

/// The `inout` ports of a module as it was lowered, by name: the place among them, and the
/// direction that one is declared with if that is another.
pub(super) type Pads = BTreeMap<Box<str>, (u32, Option<&'static str>)>;

/// What a module has on pad wires.
#[derive(Default)]
pub(super) struct Wires {
    /// The ports that are `inout`, in order, and the direction of one that is declared with
    /// another.
    ports: Vec<(SignalId, Option<&'static str>)>,
    /// The connections on a wire, as an instance and a place in it.
    joined: BTreeSet<(usize, usize)>,
    /// The nodes that are assignments between pad wires.
    assigns: BTreeSet<usize>,
    pieces: Vec<Piece>,
    /// [`Wiring::remap`].
    remap: BTreeMap<(u32, u32), (u32, u32)>,
    /// The note of each port that is declared with another direction.
    pub(super) notes: Vec<Diagnostic>,
}

/// A number of a net or a bit. Nothing on a wire is wider than [`MAX_WIDTH`], which the Word IR
/// checks.
fn small(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn number(signal: SignalId) -> u32 {
    small(signal.index() as u64)
}

/// The nets that `value` is, the most significant first; `None` when it has logic.
fn nets(md: &Module, value: ValueId) -> Option<Side> {
    if md[value].width > u64::from(MAX_WIDTH) {
        return None;
    }
    let mut list = Vec::new();
    let mut todo = vec![(value, (0, md[value].width))];
    while let Some((value, (low, width))) = todo.pop() {
        match &md[value].op {
            Op::Read { signal, low: at } => {
                list.push((number(*signal), small(at + low), small(at + low + width)));
            }
            Op::Extract { of, low: at } => todo.push((*of, (at + low, width))),
            Op::Concat(parts) => todo.extend(slices::under(md, parts, (low, width))),
            _ => return None,
        }
    }
    Some(Side { list })
}

/// The bits of `part`; without a range all of them, or some that are not known.
fn range(part: &Part) -> Option<(u32, u32)> {
    match &part.bits {
        Bits::Range(r) => Some((small(r.start), small(r.end))),
        Bits::All | Bits::Some => None,
    }
}

/// The nets that `parts` are.
fn written(md: &Module, parts: &[Part]) -> Option<Side> {
    let net = |part: &Part| {
        let whole = || Some((0, small(md[part.signal].width()?)));
        let (lo, hi) = match part.bits {
            Bits::Some => None,
            _ => range(part).or_else(whole),
        }?;
        (hi - lo <= MAX_WIDTH).then_some((number(part.signal), lo, hi))
    };
    let list = parts.iter().map(net).collect::<Option<_>>()?;
    Some(Side { list })
}

fn connected(md: &Module, connection: &Connection) -> Option<Side> {
    match &connection.link {
        Link::In(value) => nets(md, *value),
        Link::Out(parts) => written(md, parts),
        Link::Opaque(_) => None,
    }
}

/// A module while its wires are looked for.
struct Scan<'a> {
    read: &'a Read,
    md: &'a Module,
    /// How many elements come before those of each instance.
    first: Vec<usize>,
    wires: Wires,
    errors: Vec<Diagnostic>,
}

impl Wires {
    /// The wires of `md`, whose callees are `interfaces`.
    ///
    /// # Errors
    ///
    /// What is on a pad wire and is no connection.
    pub(super) fn of(
        read: &Read,
        md: &Module,
        interfaces: &BTreeMap<ModuleId, Interface>,
    ) -> Result<Wires, Vec<Diagnostic>> {
        let mut scan = Scan {
            read,
            md,
            first: Vec::new(),
            wires: Wires::default(),
            errors: Vec::new(),
        };
        let has_port = md.ports.iter().any(|p| p.direction == Direction::Inout);
        let mut callees = md.instances.iter().filter_map(|i| callee(interfaces, i));
        if has_port || callees.any(|of| !of.pads.is_empty()) {
            scan.run(interfaces);
        }
        if scan.errors.is_empty() {
            Ok(scan.wires)
        } else {
            Err(scan.errors)
        }
    }

    pub(super) fn has_port(&self, signal: SignalId) -> bool {
        self.ports.iter().any(|(port, _)| *port == signal)
    }

    /// Whether the connection `at` of an instance is on a wire, and so has no value.
    pub(super) fn has_connection(&self, instance: usize, at: usize) -> bool {
        self.joined.contains(&(instance, at))
    }

    /// Whether the node `at` joins wires, and so is no logic.
    pub(super) fn has_node(&self, at: usize) -> bool {
        self.assigns.contains(&at)
    }

    /// Adds the `inout` ports and the attach list to the module `m` of `md`, whose instances are
    /// `elements`, those of an array one by one.
    pub(super) fn write(
        &self,
        (ir, m): (&mut WordIr, WModuleId),
        md: &Module,
        elements: &[Option<OpId>],
    ) -> Result<Pads, Diagnostic> {
        let mut pads = Pads::new();
        for ((signal, declared), at) in self.ports.iter().zip(0..) {
            let signal = &md[*signal];
            let width = small(signal.width().unwrap_or(0));
            ir.add_inout(m, &names::path(&signal.name), width)?;
            if width == 1 && names::ranged(&signal.ty) {
                ir.set_inout_vector(m, at)?;
            }
            pads.insert(signal.name.clone(), (at, *declared));
        }
        let names: BTreeMap<u32, String> = self
            .pieces
            .iter()
            .map(|p| p.var)
            .chain(self.remap.values().map(|(var, _)| *var))
            .map(|var| (var, names::path(&md.signals[var as usize].name)))
            .collect();
        let name = |var: u32| names[&var].as_str();
        attach((ir, m), elements, &self.pieces, &self.remap, name)?;
        Ok(pads)
    }
}

/// The module that `instance` is of, as it was lowered.
fn callee<'i>(
    interfaces: &'i BTreeMap<ModuleId, Interface>,
    instance: &Instance,
) -> Option<&'i Interface> {
    match &instance.of {
        Of::Module(of) => interfaces.get(of),
        Of::Unknown(_) => None,
    }
}

impl Scan<'_> {
    fn run(&mut self, interfaces: &BTreeMap<ModuleId, Interface>) {
        let md = self.md;
        let mut elements = 0;
        for instance in &md.instances {
            self.first.push(elements);
            elements += survey::count(instance) as usize;
        }
        let pins = self.pins(interfaces);
        let wiring = self.join(&pins);
        self.ports(&wiring);
        for ((instance, at), pin, side) in &pins {
            self.wires.joined.insert((*instance, *at));
            self.cover(*instance, side, |inst| Cover::Pin { inst, pin: *pin });
        }
        self.wires.remap = wiring.remap();
        let on = Covered::new(&self.wires.pieces, &wiring);
        self.other_pins(interfaces, &on);
        self.logic(&on);
    }

    fn say(&mut self, source: Source, error: Diagnostic) {
        let place = self.read.place(source.file, source.span);
        self.errors.push(error.at(location(place)));
    }

    /// The connections of `inout` pins: where each is, the pin and the nets.
    fn pins(
        &mut self,
        interfaces: &BTreeMap<ModuleId, Interface>,
    ) -> Vec<((usize, usize), u32, Side)> {
        let md = self.md;
        let mut pins = Vec::new();
        for (i, instance) in md.instances.iter().enumerate() {
            let Some(of) = callee(interfaces, instance) else {
                continue;
            };
            for (c, connection) in instance.connections.iter().enumerate() {
                let Some((pin, declared)) = of.pads.get(&connection.port) else {
                    continue;
                };
                if let Some(side) = connected(md, connection) {
                    pins.push(((i, c), *pin, side));
                } else {
                    let pad =
                        declared.map_or(String::new(), |d| format!(" (a pad port, declared {d})"));
                    let pin = format!("`{}`{pad}", connection.port);
                    self.say(instance.source, pin_on_logic(&pin, &instance.name));
                }
            }
        }
        pins
    }

    /// The wires, with the assignments that join them.
    fn join(&mut self, pins: &[((usize, usize), u32, Side)]) -> Wiring {
        let md = self.md;
        let ports = md.ports.iter().filter(|p| p.direction == Direction::Inout);
        let ports = ports.flat_map(|p| {
            let width = small(md[p.signal].width().unwrap_or(0)).min(MAX_WIDTH);
            (0..width).map(move |bit| (number(p.signal), bit))
        });
        let ports: Vec<(u32, u32)> = ports.collect();
        let pins: Vec<(u32, u32)> = pins.iter().flat_map(|(_, _, side)| side.bits()).collect();
        let mut joins = Vec::new();
        for (at, node) in md.nodes.iter().enumerate() {
            if let NodeKind::Assign(value) = node.kind
                && let Some(from) = nets(md, value)
                && let Some(to) = written(md, &node.uses.writes)
            {
                joins.push((at, to, from));
            }
        }
        let is_port: BTreeSet<u32> = md.ports.iter().map(|p| number(p.signal)).collect();
        let sides = joins.iter().map(|(_, to, from)| (to, from));
        let wiring = Wiring::new(&ports, &pins, sides, |net| is_port.contains(&net));
        let mut targets = Targets::new(&wiring, joins.iter().map(|(_, to, from)| (to, from)));
        for part in drivers(md) {
            let (lo, hi) = range(part).unwrap_or((0, MAX_WIDTH));
            targets.drive(number(part.signal), lo, hi);
        }
        let name = |net: u32| &*md.signals[net as usize].name;
        for (join, (at, to, from)) in joins.iter().enumerate() {
            if let Some(errors) = wiring.connection(join, (to, from), &targets, "assignment", name)
            {
                self.wires.assigns.insert(*at);
                for error in errors {
                    self.say(md.nodes[*at].source, error);
                }
            }
        }
        wiring
    }

    /// The ports on a wire.
    fn ports(&mut self, wiring: &Wiring) {
        let (read, md) = (self.read, self.md);
        let design = read.elaboration.design();
        let module = &design.symbol(md.definition).name.text;
        let on: BTreeSet<u32> = wiring.pad_bits().into_iter().map(|(net, _)| net).collect();
        for port in &md.ports {
            let (signal, net) = (&md[port.signal], number(port.signal));
            let declared = match port.direction {
                Direction::Inout => None,
                _ if !on.contains(&net) => continue,
                Direction::Input => Some("input"),
                Direction::Output | Direction::Ref => Some("output"),
            };
            let source = Source {
                frame: md.frame,
                file: signal.declared.file,
                span: design.symbol(signal.declared).name.span,
            };
            let leaves = names::leaves(&signal.ty).map_or(0, |leaves| leaves.len());
            if leaves != 1 {
                self.say(source, unpacked_port(&signal.name, declared, leaves));
                continue;
            }
            let hi = small(signal.width().unwrap_or(0));
            if let Some(dir) = declared {
                if !(0..hi).all(|bit| wiring.is_pad(net, bit)) {
                    self.say(source, partly_on_pad(&signal.name, dir));
                }
                let note = lowered_as_inout(&signal.name, module, dir);
                let place = read.place(source.file, source.span);
                self.wires.notes.push(note.at(location(place)));
            }
            self.wires.pieces.push(Piece {
                var: net,
                lo: 0,
                hi,
                of: Cover::Port {
                    port: small(self.wires.ports.len() as u64),
                    name: names::path(&signal.name),
                },
                off: 0,
            });
            self.wires.ports.push((port.signal, declared));
        }
    }

    /// Puts a pin of each element of `instance` on the nets `side`. The first element has the
    /// most significant bits.
    fn cover(&mut self, instance: usize, side: &Side, of: impl Fn(usize) -> Cover) {
        let count = survey::count(&self.md.instances[instance]);
        let width = side.width();
        let each = (width / count.max(1)).max(1);
        let mut top = width;
        for &(var, low, hi) in &side.list {
            top -= hi - low;
            // The bits of the pins that are on this net, from the top.
            let mut end = top + hi - low;
            while end > top {
                let below = (end - 1) / each;
                let start = top.max(below * each);
                let element = count.saturating_sub(1 + below);
                self.wires.pieces.push(Piece {
                    var,
                    lo: low + start - top,
                    hi: low + end - top,
                    of: of(self.first[instance] + element as usize),
                    off: start - below * each,
                });
                end = start;
            }
        }
    }

    /// The pins that are no `inout`: those of cells are on the wires, the others are logic.
    fn other_pins(&mut self, interfaces: &BTreeMap<ModuleId, Interface>, on: &Covered) {
        let md = self.md;
        for (i, instance) in md.instances.iter().enumerate() {
            for (c, connection) in instance.connections.iter().enumerate() {
                let Some(name) = touched(md, on, &connection.uses).next() else {
                    continue;
                };
                if self.wires.has_connection(i, c) {
                    continue;
                }
                let cell = callee(interfaces, instance).filter(|of| of.is_cell);
                let side = connected(md, connection);
                let is_whole = side.as_ref().is_some_and(|side| {
                    let mut nets = side.list.iter();
                    nets.all(|&(net, lo, hi)| on.covers(net, lo, hi))
                });
                let (port, inst) = (&*connection.port, &*instance.name);
                let is_output = matches!(connection.link, Link::Out(_));
                let error = match (cell.and_then(|of| of.place(port, is_output)), side) {
                    (Some(at), Some(side)) if is_whole => {
                        self.wires.joined.insert((i, c));
                        self.cover(i, &side, |inst| {
                            if is_output {
                                Cover::Drive { inst, result: at }
                            } else {
                                Cover::Load { inst, pin: at }
                            }
                        });
                        continue;
                    }
                    (Some(_), _) if is_output => output_partly_on_pad(port, inst, name),
                    (None, _) if is_output => body_drives(port, inst, name),
                    (Some(_), Some(_)) => input_partly_on_pad(port, inst),
                    _ => logic_reads(name),
                };
                self.say(instance.source, error);
            }
        }
    }

    /// The nodes that read or drive a wire.
    fn logic(&mut self, on: &Covered) {
        let md = self.md;
        for (at, node) in md.nodes.iter().enumerate() {
            if matches!(node.kind, NodeKind::Simulation) || self.wires.has_node(at) {
                continue;
            }
            for name in parts_on(md, on, &node.uses.reads) {
                self.say(node.source, logic_reads(name));
            }
            for name in parts_on(md, on, &node.uses.writes) {
                self.say(node.source, logic_drives(name));
            }
        }
    }
}

/// What the nodes and the outputs of instances drive.
fn drivers(md: &Module) -> impl Iterator<Item = &Part> {
    let nodes = md.nodes.iter();
    let nodes = nodes.filter(|node| !matches!(node.kind, NodeKind::Simulation));
    let pins = md.instances.iter().flat_map(|i| &i.connections);
    let outputs = pins.filter(|c| c.direction == Some(Direction::Output));
    nodes
        .map(|node| &node.uses)
        .chain(outputs.map(|c| &c.uses))
        .flat_map(|uses| &uses.writes)
}

/// The names of the nets of `parts` that are on a wire, each once.
fn parts_on<'m>(md: &'m Module, on: &Covered, parts: &[Part]) -> Vec<&'m str> {
    let parts = parts.iter();
    let mut names: Vec<&str> = parts
        .filter(|part| on.overlaps(number(part.signal), range(part)))
        .map(|part| &*md[part.signal].name)
        .collect();
    names.dedup();
    names
}

/// The names of the nets that `uses` have on a wire.
fn touched<'m>(md: &'m Module, on: &Covered, uses: &Uses) -> impl Iterator<Item = &'m str> {
    let reads = parts_on(md, on, &uses.reads).into_iter();
    reads.chain(parts_on(md, on, &uses.writes))
}
