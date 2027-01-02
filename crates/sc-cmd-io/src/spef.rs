//! `io.read_spef`: SPEF parasitics stored as RC networks, and the two ways between a SPEF net
//! and a stored network that `io.write_spef` shares.
//!
//! Names are those of the database: a net is its name and bit, an instance its name and a pin
//! the name of its master pin; a port is the full name of a port of the top module. A SPEF net
//! becomes one network: a node for each pin, port and internal node it names, a resistor for
//! each `*RES` line and the capacitance to ground of each node. Coupling capacitors are added
//! to the capacitance to ground of their node on this net (the database stores none). A node
//! has the place the file gives (`*C`), the place of the port for a port, and the origin
//! otherwise: the timer finds pins by pin and ports by their place, so the origin of an
//! internal node matters only when a port is also at the origin.
//!
//! The nets are converted in parallel, one task per net (largest first, by capacitors and
//! resistors), and the networks are stored in net order of the database. Memory: the name maps
//! (one entry per net, instance and port of the top module) and per task the network of one
//! net.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_core::geom::Point;
use craft_core::id::{InstId, NetId, PinId, PortId};
use craft_core::names::bus_bit_readings;
use craft_db::library::model::PinDirection;
use craft_db::{Design, MasterRef, PortDir, RcNet, RcNode};
use craft_format::IO0002;
use craft_kernel::{Ctx, try_map_costed};
use sc_spef::{SpefCap, SpefConn, SpefDir, SpefNet, SpefNode, SpefPartner};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes::{
    SPEF_COUPLING_FOLDED, SPEF_KEPT, SPEF_NET_OTHER_READING, SPEF_NET_REFUSED, SPEF_NET_TWICE,
    SPEF_NET_UNKNOWN, SPEF_NODE_UNKNOWN, SPEF_VALUE,
};
use craft_kernel::fail;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(ReadSpefCmd));
}

/// The parameters of `io.read_spef`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadSpefParams {
    /// The SPEF file.
    pub file: String,
    /// The RC corner to store the networks for. Default: the RC corner of the first corner of
    /// the design.
    pub rc_corner: Option<String>,
}

/// The output of `io.read_spef`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SpefRead {
    /// The RC corner the networks are stored for.
    pub rc_corner: String,
    /// The nets of the file.
    pub nets: u64,
    /// The networks stored.
    pub stored: u64,
    /// The nets of the file left out, each with a warning.
    pub skipped: u64,
    /// The nets of the RC corner that keep the network stored before this read, because the file
    /// does not cover them.
    pub kept: u64,
}

/// A name and a bus bit, the key of a net or port by name.
type NameKey<'a> = (Cow<'a, str>, Option<i32>);

/// The brackets the design writes a bus bit with (a Verilog bit select, and the scalar name of an
/// escaped identifier such as `\a[3] `).
const DESIGN_BUS: (char, char) = ('[', ']');

/// The values of `map` for the name `name` with the bit `bit` of a file, in the order of the
/// readings of [`bus_bit_readings`]: the bus bit first, then the scalar of the whole text, or
/// the scalar first when `escaped` (the file escaped the delimiters at the end of the name, so
/// it meant the text). Each reading is tried with the bus delimiter `bus` of the file and then
/// with the brackets of the design, so `c[0]` is bit 0 of `c` and bit 10 of `x[1][req]` is the
/// scalar `x[1][req][10]` also in a file whose delimiter is `< >`. Each value comes with the key
/// that matched; a value is listed once.
fn by_readings<'n, T: Copy + PartialEq>(
    map: &HashMap<NameKey<'_>, T>,
    name: &'n str,
    bit: Option<i32>,
    bus: Option<(char, char)>,
    escaped: bool,
) -> Vec<(T, NameKey<'n>)> {
    let file = bus.filter(|&b| b != DESIGN_BUS);
    let readings: Vec<_> = file
        .into_iter()
        .chain([DESIGN_BUS])
        .map(|b| bus_bit_readings(name, bit, b))
        .collect();
    let bits = readings.iter().filter_map(|r| {
        let (base, k) = r.bit?;
        let key = (Cow::Borrowed(base), Some(k));
        map.get(&key).map(|&v| (v, key))
    });
    let wholes = readings.iter().filter_map(|r| {
        map.get(&(Cow::Borrowed(r.whole.as_ref()), None))
            .map(|&v| (v, (r.whole.clone(), None)))
    });
    let all: Vec<(T, NameKey<'n>)> = if escaped {
        wholes.chain(bits).collect()
    } else {
        bits.chain(wholes).collect()
    };
    let mut out: Vec<(T, NameKey<'n>)> = Vec::with_capacity(all.len());
    for (v, k) in all {
        if out.iter().all(|(w, _)| *w != v) {
            out.push((v, k));
        }
    }
    out
}

/// The nets, instances and ports of the top module of a design by name, for the lookups of one
/// read. A SPEF names the flat design; a net or instance of a module below the top has a local
/// name that is not the flat name, so only the top module is looked up (a name of a lower level
/// is not in the design: `APP1429` or `APP1430`).
///
/// Nets and ports are found by [`by_readings`], so a name
/// that one tool writes as a bus bit (`a[3]`) and another as a scalar with brackets (`a\[3\]`)
/// finds the bus bit of the design and else the scalar of the whole text. Instance and pin
/// names are compared as text without escapes, so `u\[3\]:A` and `u[3]:A` are one pin.
struct Names<'a> {
    d: &'a Design,
    nets: HashMap<NameKey<'a>, NetId>,
    insts: HashMap<Cow<'a, str>, InstId>,
    ports: HashMap<NameKey<'a>, PortId>,
    /// The bus delimiter of the file; `None` for `:` and `.`, which split no bit.
    bus: Option<(char, char)>,
}

impl<'a> Names<'a> {
    fn new(d: &'a Design, bus: Option<(char, char)>) -> Self {
        let in_top = |m: craft_core::id::ModuleId| d.top.is_none_or(|t| t == m);
        let mut nets = HashMap::new();
        for i in 0..d.nets.len() {
            let id = NetId::new(i);
            if d.nets.is_alive(id) && in_top(*d.nets.parent.get(i)) {
                let name = d.net_name(i);
                nets.entry((name, d.nets.bit_of(id))).or_insert(id);
            }
        }
        let mut insts = HashMap::new();
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i) && in_top(*d.insts.parent.get(i)) {
                let name = d.inst_name(i);
                insts.entry(name).or_insert(InstId::new(i));
            }
        }
        let mut ports = HashMap::new();
        if let Some(top) = d.top {
            for p in d.module_ports(top) {
                let id = PortId::new(p);
                let name = Cow::Borrowed(&**d.names.get(d.ports.name.get(p).raw()));
                ports.entry((name, d.ports.bit_of(id))).or_insert(id);
            }
        }
        Self {
            d,
            nets,
            insts,
            ports,
            bus,
        }
    }

    /// The port of the top module that the port name `name` of the file names: the first
    /// reading of [`by_readings`].
    fn port(&self, name: &str) -> Option<PortId> {
        by_readings(&self.ports, name, None, self.bus, false)
            .first()
            .map(|&(p, _)| p)
    }

    /// The port that the port name `name` of a node of the SPEF net stored on `net` names: the
    /// first reading whose port is on `net`, else the first reading (a port on another net), or
    /// `None` for no port. The net decides between a bus port and a scalar port of one text,
    /// because the model keeps the port name as one text without its escapes.
    fn port_on(&self, name: &str, net: NetId) -> Option<PortId> {
        let all = by_readings(&self.ports, name, None, self.bus, false);
        all.iter()
            .find(|&&(p, _)| self.d.ports.net_of(p) == Some(net))
            .or(all.first())
            .map(|&(p, _)| p)
    }

    /// The net of the design for a SPEF net: the net of its name and bit (in either reading,
    /// see [`by_readings`]), or else the one net that every port of its `*CONN` is on (a net
    /// named after its port in the design, and after another net in the file). A net with no
    /// port, or with ports on different nets, has none. The text is set when the net was found
    /// in the other reading of its name than the file gives (`APP1469`), and says which.
    fn net_of(&self, s: &SpefNet) -> Option<(NetId, Option<String>)> {
        if let Some((n, (name, bit))) = by_readings(&self.nets, &s.name, s.bit, self.bus, s.escaped)
            .into_iter()
            .next()
        {
            let other = match (s.bit, bit) {
                (Some(k), None) => {
                    let (open, close) = self.bus.unwrap_or(DESIGN_BUS);
                    Some(format!(
                        "`{file}{open}{k}{close}`, bit {k} of `{file}` in the file, is the scalar \
                         net `{name}`",
                        file = s.name,
                    ))
                }
                (None, Some(k)) => {
                    // The delimiters of the reading that matched: those of the header, or the
                    // brackets of the design.
                    let (open, close) = self
                        .bus
                        .into_iter()
                        .chain([DESIGN_BUS])
                        .find(|&(o, c)| s.name == format!("{name}{o}{k}{c}"))
                        .unwrap_or(DESIGN_BUS);
                    Some(format!(
                        "`{}`, a scalar in the file, is bit {k} of the bus `{name}` (read with \
                         `{open}{close}`)",
                        s.name
                    ))
                }
                _ => None,
            };
            return Some((n, other));
        }
        let mut found = None;
        for c in &s.conns {
            if let SpefConn::Port { name, .. } = c {
                let net = self.d.ports.net_of(self.port(name)?)?;
                if *found.get_or_insert(net) != net {
                    return None;
                }
            }
        }
        found.map(|n| (n, None))
    }

    fn pin(&self, inst: &str, pin: &str) -> Option<PinId> {
        let i = *self.insts.get(inst)?;
        self.d
            .pins_of(i)
            .into_iter()
            .find(|&p| &**self.d.names.get(self.d.pins.port.get(p.raw()).raw()) == pin)
    }
}

/// The place of a port: the point of its I/O pin.
fn port_at(d: &Design, port: PortId) -> Option<Point> {
    let ios: Vec<u32> = d.io_pins_of(port).iter().map(|i| i.raw()).collect();
    d.port_point_in(port, &ios).ok()
}

/// A node of a SPEF net in the order the network is built.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Pin(u32),
    Port(String),
    Internal(u32),
}

/// Why a SPEF net is left out.
enum Left {
    Unknown(String),
    Node(String),
    Value(String),
    Refused(String),
}

/// The network of one SPEF net and the coupling capacitance it folded.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over connections, capacitors and resistors, in order"
)]
fn network(
    names: &Names<'_>,
    net: NetId,
    s: &SpefNet,
    dbu_per_um: f64,
) -> Result<(RcNet, u64), Left> {
    let d = names.d;
    let at_of = |xy: Option<(f64, f64)>| {
        xy.map_or(Point { x: 0, y: 0 }, |(x, y)| {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a place in the die in database units"
            )]
            Point {
                x: (x * dbu_per_um).round() as i32,
                y: (y * dbu_per_um).round() as i32,
            }
        })
    };
    let mut nodes: Vec<RcNode> = Vec::new();
    let mut index: BTreeMap<Key, u32> = BTreeMap::new();
    let mut folded = 0_u64;
    let who = |what: &str| Left::Node(format!("net `{}`: {what}", s.name));
    let mut node_of =
        |key: Key, xy: Option<(f64, f64)>, nodes: &mut Vec<RcNode>| -> Result<u32, Left> {
            if let Some(&i) = index.get(&key) {
                return Ok(i);
            }
            let (pin, at) = match &key {
                Key::Pin(p) => (Some(PinId::new(*p)), at_of(xy)),
                Key::Port(name) => {
                    let port = names
                        .port_on(name, net)
                        .ok_or_else(|| who(&format!("the port `{name}` is not in the design")))?;
                    if d.ports.net_of(port) != Some(net) {
                        return Err(who(&format!("the port `{name}` is on another net")));
                    }
                    (None, port_at(d, port).unwrap_or_else(|| at_of(xy)))
                }
                Key::Internal(_) => (None, at_of(xy)),
            };
            let i = u32::try_from(nodes.len()).map_err(|_| {
                Left::Refused(format!(
                    "net `{}`: more nodes than the database indexes",
                    s.name
                ))
            })?;
            nodes.push(RcNode {
                pin,
                at,
                layer: None,
            });
            index.insert(key, i);
            Ok(i)
        };
    let key_of = |node: &SpefNode| -> Result<Key, Left> {
        match node {
            SpefNode::Port(name) => Ok(Key::Port(name.clone())),
            SpefNode::Internal(k) => Ok(Key::Internal(*k)),
            SpefNode::Pin { inst, pin } => {
                let p = names
                    .pin(inst, pin)
                    .ok_or_else(|| who(&format!("the pin `{inst}:{pin}` is not in the design")))?;
                if d.pins.net.get(p.raw()) != &Some(net) {
                    return Err(who(&format!("the pin `{inst}:{pin}` is on another net")));
                }
                Ok(Key::Pin(p.raw()))
            }
        }
    };
    for c in &s.conns {
        match c {
            SpefConn::Port { name, xy, .. } => {
                node_of(Key::Port(name.clone()), *xy, &mut nodes)?;
            }
            SpefConn::Pin { inst, pin, xy, .. } => {
                let k = key_of(&SpefNode::Pin {
                    inst: inst.clone(),
                    pin: pin.clone(),
                })?;
                node_of(k, *xy, &mut nodes)?;
            }
        }
    }
    let value = |v: f64, what: &str| {
        if v.is_finite() && v >= 0.0 {
            // Negative zero is stored as zero.
            Ok(if v == 0.0 { 0.0 } else { v })
        } else {
            Err(Left::Value(format!(
                "net `{}`: {what} {v} is not a finite number of at least 0",
                s.name
            )))
        }
    };
    let mut ground: Vec<(u32, f64)> = Vec::new();
    for c in &s.caps {
        let i = node_of(key_of(&c.a)?, None, &mut nodes)?;
        ground.push((i, value(c.ff, "a capacitance")?));
        if c.b.is_some() {
            folded += 1;
        }
    }
    let mut res: Vec<(u32, u32, f64)> = Vec::new();
    for (a, b, r) in &s.res {
        let ia = node_of(key_of(a)?, None, &mut nodes)?;
        let ib = node_of(key_of(b)?, None, &mut nodes)?;
        res.push((ia, ib, value(*r, "a resistance")?));
    }
    let mut gnd = vec![0.0; nodes.len()];
    for (i, v) in ground {
        gnd[i as usize] += v;
    }
    let rc = RcNet {
        nodes,
        res,
        gnd,
        couple: Vec::new(),
    };
    // The rules of the database, so that the store never refuses the list for one net.
    craft_db::parasitics::check_net(d, net, &rc)
        .map_err(|rule| Left::Refused(format!("net `{}`: {rule}", s.name)))?;
    Ok((rc, folded))
}

/// One folded diagnostic: the number of nets, and the first message.
#[derive(Default)]
struct Fold {
    count: u64,
    first: String,
}

impl Fold {
    fn add(&mut self, text: String) {
        if self.count == 0 {
            self.first = text;
        }
        self.count += 1;
    }
}

struct ReadSpefCmd;

impl Command<Ctx> for ReadSpefCmd {
    type Params = ReadSpefParams;
    type Output = SpefRead;

    /// Keeps the power intent: it stores RC networks on existing nets; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_spef",
            "Read a SPEF file as stored RC networks",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["file"],
        )
        .with_keeps_power_intent()
        .with_description(
            "Reads a SPEF file and stores one RC network for each of its nets, for an RC corner. The timer reads a stored network before its estimate, whatever `timing.wire` says, and `io.write_spef` writes it. A file that is gzip-compressed (found by its first bytes, not its name) is read as the text it holds (`SPF0122` for a damaged stream).\n\n\
            Names are the names of the design: a net is its name and bit, an instance its name, a pin the name of its cell pin and a port the name of a port of the top module. A net or port name of the file is looked up as a bus bit first and then as a scalar whose name is the whole text, each with the bus delimiter of the header and then with `[ ]`, the brackets of the design: `a[3]` and `a\\[3\\]` are both bit 3 of the bus `a` of the design, or else the scalar `a[3]` (an escaped Verilog identifier). When the design has both, the spelling of the file decides: `a[3]` is the bus bit and `a\\[3\\]`, whose delimiters the file escaped, the scalar; a port name is the port on the net. A net stored in the other reading than the file gives is counted by the note `APP1469`. Instance and pin names are compared without escapes, so `u\\[3\\]:A` and `u[3]:A` are one pin. The units of the file are converted to fF and kOhm. Pin capacitances are not in the networks (the timer takes them from the library). Coupling capacitors are added to the capacitance to ground of their node on the net that lists them, because the database stores no coupling (`APP1432` says so).\n\n\
            A net of the file that the design does not have by name or by the ports of its `*CONN` (`APP1429`; a net that the design names after its port is found by the port, if all its ports are on one net), a second net of the file that reaches the same net of the design (`APP1438`), a net with a pin or port that is not on that net of the design (`APP1430`), a value the database cannot store (`APP1431`) or a network the database refuses, an empty `*D_NET` or a resistor from a node to itself (`APP1435`), is left out with a warning that names the net and the reason, and the others are stored. A failed read stores nothing.\n\n\
            A read replaces the network of each net it stores and leaves the other nets of the RC corner as they are: the nets the file does not cover keep the network of `route.extract` or of an earlier read, and the timer uses it. The output gives their number as `kept`, and `APP1436` says so when it is not 0. Only the top module is looked up by name.\n\n\
            `rc_corner` defaults to the RC corner of the first corner of the design.",
        )
        .with_examples(const { &[
            Example::script(
                "Extract, write SPEF and read it back",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def crates/sc-io/testdata/def/sky130_flat.def -label place
io.read_sdc -files crates/sc-app/help/data/flat.sdc -label constraints
route.global -tile_um 6.9 -min_layer met1 -max_layer met5 -label global
route.detailed -label detailed
route.extract -rules crates/sc-rcx-rules/data/sky130hd-rcx_patterns.rules -label extract
io.write_spef -path out/help/extracted.spef -label spef
io.read_spef -file out/help/extracted.spef -label read
",
            ),
        ]})
        .with_see_also(&["route.extract", "io.write_spef"])
        .with_diagnostics(&[
            "SPF0101", "SPF0102", "SPF0103", "SPF0104", "SPF0105", "SPF0106", "SPF0107",
            "SPF0108", "SPF0109", "SPF0110", "SPF0111", "SPF0112", "SPF0113", "SPF0114",
            "SPF0115", "SPF0117", "SPF0118", "SPF0119", "SPF0120", "SPF0121", "APP1428",
            "APP1429", "APP1430", "APP1431", "APP1432", "APP1435", "APP1436", "APP1438", "APP1469", "DB0221", "DB0222", "IO0002",
        ])
        .with_plain_strings(&["rc_corner"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[Fact::Parasitics],
            &[],
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "read, map in parallel, report, store: one sequence"
    )]
    fn run(&self, ctx: &mut Ctx, p: ReadSpefParams) -> Result<SpefRead, Diagnostic> {
        // A plain file is read by position a window at a time, neither copied nor mapped; a
        // gzip file is decompressed into an unlinked scratch file that is mapped, whose pages go
        // as its nets are read. Neither the text nor the nets of a large file are all in memory,
        // only the networks made of them.
        let text = text_of(&p.file, ctx.env.scratch.as_deref())?;
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let dbu_per_um = f64::from(d.libs.as_ref().map_or(1000, |l| l.dbu_per_micron()));
        let read = sc_spef::read_each(
            text.text(),
            &p.file,
            |bus| {
                let names = Names::new(d, bus);
                move |s: SpefNet| {
                    let made = match names.net_of(&s) {
                        Some((net, other)) => {
                            network(&names, net, &s, dbu_per_um).map(|(rc, f)| (net, rc, f, other))
                        }
                        None => Err(Left::Unknown(s.bit.map_or_else(
                            || s.name.clone(),
                            |b| craft_core::names::bus_bit_name(&s.name, b),
                        ))),
                    };
                    (s.name, made)
                }
            },
            |r| text.release(r),
        );
        let (spef, notes) = match read {
            Ok(r) => r,
            Err(d) => return Err(fail(ctx, d, "reading SPEF")),
        };
        drop(text);
        for n in notes {
            ctx.env.emit(n);
        }
        let rc_corner = match p.rc_corner {
            Some(c) => c,
            None => d.corners.first().map(|c| c.rc.clone()).ok_or_else(|| {
                Diagnostic::new(
                    craft_kernel::codes::NO_RC_CORNER,
                    "the design has no corner, so no RC corner to store the networks for",
                )
            })?,
        };
        let (mut unknown, mut node, mut value, mut refused, mut twice, mut other_reading) = (
            Fold::default(),
            Fold::default(),
            Fold::default(),
            Fold::default(),
            Fold::default(),
            Fold::default(),
        );
        let mut folded = 0_u64;
        let mut stored: Vec<(NetId, RcNet)> = Vec::new();
        // The first net of the file that reaches a net of the design has it.
        let mut owner: HashMap<NetId, String> = HashMap::new();
        let nets = spef.nets.len() as u64;
        for (name, r) in spef.nets {
            match r {
                Ok((net, rc, f, other)) => {
                    if let Some(first) = owner.get(&net) {
                        twice.add(format!("`{name}` and `{first}` are one net of the design"));
                        continue;
                    }
                    owner.insert(net, name);
                    if let Some(m) = other {
                        other_reading.add(m);
                    }
                    folded += f;
                    stored.push((net, rc));
                }
                Err(Left::Unknown(n)) => unknown.add(format!("`{n}`")),
                Err(Left::Node(m)) => node.add(m),
                Err(Left::Value(m)) => value.add(m),
                Err(Left::Refused(m)) => refused.add(m),
            }
        }
        let skipped = unknown.count + node.count + value.count + refused.count + twice.count;
        for (code, f, what) in [
            (
                SPEF_NET_UNKNOWN,
                &unknown,
                "nets of the file are not in the design",
            ),
            (
                SPEF_NODE_UNKNOWN,
                &node,
                "nets of the file have a pin or port that does not fit the design",
            ),
            (
                SPEF_VALUE,
                &value,
                "nets of the file have a value the database cannot store",
            ),
            (
                SPEF_NET_REFUSED,
                &refused,
                "nets of the file have a network the database refuses",
            ),
            (
                SPEF_NET_TWICE,
                &twice,
                "nets of the file reach a net of the design that an earlier net has",
            ),
            (
                SPEF_NET_OTHER_READING,
                &other_reading,
                "nets of the file are nets of the design in the other reading of their name",
            ),
        ] {
            if f.count > 0 {
                ctx.env.emit(Diagnostic::new(
                    code,
                    format!("{} {what}; the first: {}", f.count, f.first),
                ));
            }
        }
        if folded > 0 {
            ctx.env.emit(Diagnostic::new(
                SPEF_COUPLING_FOLDED,
                format!(
                    "{folded} coupling capacitors are added to the capacitance to ground of their node"
                ),
            ));
        }
        stored.sort_by_key(|(n, _)| *n);
        // The nets of the corner that this read does not replace keep their network.
        let kept = d
            .parasitics
            .iter()
            .find(|p| p.rc_corner == rc_corner)
            .map_or(0, |p| {
                p.iter()
                    .filter(|(n, _)| stored.binary_search_by_key(n, |(m, _)| *m).is_err())
                    .count() as u64
            });
        let out = SpefRead {
            rc_corner: rc_corner.clone(),
            nets,
            stored: stored.len() as u64,
            skipped,
            kept,
        };
        let mut t = ctx.db.begin();
        match t.set_parasitics(&rc_corner, stored) {
            Ok(()) => {
                let _ = t.commit("io.read_spef");
                if kept > 0 {
                    ctx.env.emit(Diagnostic::new(
                        SPEF_KEPT,
                        format!(
                            "{kept} nets of the RC corner `{rc_corner}` keep the network stored before, \
                             because the file does not cover them"
                        ),
                    ));
                }
                Ok(out)
            }
            Err(e) => {
                drop(t);
                Err(e.into())
            }
        }
    }
}

/// The direction of a cell pin in SPEF.
fn pin_dir(d: PinDirection) -> SpefDir {
    match d {
        PinDirection::Input => SpefDir::Input,
        PinDirection::Output => SpefDir::Output,
        PinDirection::Inout | PinDirection::Internal => SpefDir::Both,
    }
}

/// The SPEF net of a stored network, with what the header and the counts need.
pub struct WrittenNet {
    /// The net.
    pub net: SpefNet,
    /// The ports of the net with their direction, for the header.
    pub ports: Vec<(String, SpefDir)>,
    /// The ports of the net that no node of the network stands for.
    pub ports_without_node: u64,
}

/// The SPEF nets of `nets`, which are in net order, one task per net.
///
/// A coupling capacitor of a network ([`RcNet::couple`]) is written in both nets, as their
/// networks have it, with the node of the other net as its partner. The networks of the database
/// have none; those of `sc_extract::Extraction::coupled` do.
///
/// # Errors
/// `TIM0001` when a capacitor names a net that is not in `nets` or a node that it lacks.
pub fn spef_nets(d: &Design, nets: &[(NetId, &RcNet)]) -> Result<Vec<WrittenNet>, Diagnostic> {
    let nodes: Vec<_> = nets
        .iter()
        .map(|(n, rc)| (*n, rc.nodes.as_slice()))
        .collect();
    let of = SpefNets::new(d, &nodes)?;
    try_map_costed(
        nets,
        |(_, rc)| (rc.nodes.len() + rc.res.len() + rc.couple.len()) as u64,
        |i, (_, rc)| of.net(i, rc),
    )
}

/// What a node of a network is in a SPEF file. The text of it is in the design.
#[derive(Clone, Copy)]
enum NodeName {
    Port(PortId),
    Pin(PinId),
    /// Numbered from 1 in node order.
    Internal(u32),
}

/// The names that the networks of some nets need in a SPEF file, so that each net can be made by itself. A coupling
/// capacitor needs the name of a node on another net. This keeps 8 bytes for each node of all nets and no text.
pub struct SpefNets<'a> {
    d: &'a Design,
    /// In net order.
    nets: Vec<NetId>,
    pins: craft_db::Csr<PinId>,
    ports: BTreeMap<u32, Vec<PortId>>,
    /// The names of the nodes of each net, and how many of its ports have none.
    nodes: Vec<(Box<[NodeName]>, u64)>,
}

impl<'a> SpefNets<'a> {
    /// Of nets with the nodes of their networks, in net order.
    ///
    /// # Errors
    /// The diagnostic of a cancelled job.
    pub fn new(d: &'a Design, nets: &[(NetId, &[RcNode])]) -> Result<Self, Diagnostic> {
        let pins = d.net_pins();
        let mut ports: BTreeMap<u32, Vec<PortId>> = BTreeMap::new();
        if let Some(top) = d.top {
            for q in d.module_ports(top) {
                let id = PortId::new(q);
                if let Some(n) = d.ports.net_of(id) {
                    ports.entry(n.raw()).or_default().push(id);
                }
            }
        }
        let nodes = try_map_costed(
            nets,
            |(_, nodes)| nodes.len() as u64,
            |_, (net, nodes)| {
                let ports = ports.get(&net.raw()).map_or(&[][..], Vec::as_slice);
                Ok(node_names(d, nodes, ports, pins.row(net.index())))
            },
        )?;
        Ok(Self {
            d,
            nets: nets.iter().map(|n| n.0).collect(),
            pins,
            ports,
            nodes,
        })
    }

    /// How many nets there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nets.len()
    }

    /// Whether there is none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nets.is_empty()
    }

    fn ports_of(&self, net: NetId) -> &[PortId] {
        self.ports.get(&net.raw()).map_or(&[][..], Vec::as_slice)
    }

    /// The ports of all nets with their direction, by name, for the header.
    #[must_use]
    pub fn ports(&self) -> BTreeMap<String, SpefDir> {
        let all = self.nets.iter().flat_map(|n| self.ports_of(*n));
        all.map(|p| port_of(self.d, *p)).collect()
    }

    /// The net with this index, with its network `rc`, whose nodes are those of [`SpefNets::new`].
    ///
    /// # Errors
    /// `TIM0001` when a capacitor names a net that is not among these or a node that it lacks.
    pub fn net(&self, i: usize, rc: &RcNet) -> Result<WrittenNet, Diagnostic> {
        let mut net = self.bare(i, rc);
        net.caps = self.caps(i, rc, 0..caps_of(rc))?;
        let ports = self.ports_of(self.nets[i]).iter();
        Ok(WrittenNet {
            net,
            ports: ports.map(|p| port_of(self.d, *p)).collect(),
            ports_without_node: self.nodes[i].1,
        })
    }

    /// The net without its capacitors.
    fn bare(&self, i: usize, rc: &RcNet) -> SpefNet {
        let net = self.nets[i];
        let on = (self.ports_of(net), self.pins.row(net.index()));
        spef_net(self.d, net, rc, on, &self.nodes[i].0)
    }

    /// Some of the capacitors of a net: those to ground come first, by node, then the couplings.
    fn caps(
        &self,
        i: usize,
        rc: &RcNet,
        range: std::ops::Range<usize>,
    ) -> Result<Vec<SpefCap>, Diagnostic> {
        let (d, names) = (self.d, &self.nodes[i].0);
        let count = rc.gnd.len();
        let mut caps = Vec::with_capacity(range.len());
        for k in range {
            if k < count {
                caps.push(SpefCap {
                    a: node_text(d, names[k]),
                    b: None,
                    ff: rc.gnd[k],
                });
                continue;
            }
            let (node, other, there, ff) = rc.couple[k - count];
            let partner = || {
                let k = self.nets.binary_search(&other).ok()?;
                Some(partner(d, other, *self.nodes[k].0.get(there as usize)?))
            };
            let (Some(a), Some(b)) = (names.get(node as usize), partner()) else {
                return Err(Diagnostic::new(
                    sc_timing::codes::INVARIANT,
                    format!(
                        "net {} has a coupling capacitor to a node that is not in the networks to write",
                        d.net_name(self.nets[i])
                    ),
                ));
            };
            caps.push(SpefCap {
                a: node_text(d, *a),
                b: Some(b),
                ff,
            });
        }
        Ok(caps)
    }

    /// The name and the bit of each net, in order.
    fn names(&self) -> Vec<(String, Option<i32>)> {
        let of = |n: &NetId| (self.d.net_name(*n).to_string(), self.d.nets.bit_of(*n));
        self.nets.iter().map(of).collect()
    }
}

/// How many capacitors a network has.
fn caps_of(rc: &RcNet) -> usize {
    rc.gnd.len() + rc.couple.len()
}

/// Writes the nets of `of` with their networks as a SPEF file, each made from `rc` when its turn comes. `cost` is how
/// many capacitors, resistors and nodes a net has, or a little more.
///
/// The nets are made in batches, in parallel, and written in order, so the file is the same at any number of threads. What is
/// held beside `of` is the networks and the text of one batch, about 130,000 parts for each thread. A net with more than that
/// is by itself: its network is there as a whole, and its text in parts. An error leaves no file, and an older one at the path
/// as it was.
///
/// # Errors
/// What `rc`, [`SpefNets::net`] and [`sc_spef::NetWriter`] give, `IO0002` when the file cannot be written, and the
/// diagnostic of the job.
pub fn write_spef_nets(
    path: &str,
    design: &str,
    of: &SpefNets<'_>,
    cost: impl Fn(usize) -> u64 + Sync,
    rc: impl Fn(usize) -> RcNet + Sync,
    job: &craft_kernel::Job,
) -> Result<(), Diagnostic> {
    /// The parts of a batch for each thread. Each is a line of the file, of some 100 bytes.
    const BATCH: u64 = 1 << 17;
    let names = of.names();
    let ports: Vec<_> = of.ports().into_iter().collect();
    let all = names.iter().map(|(name, bit)| (name.as_str(), *bit));
    let (writer, head) = sc_spef::NetWriter::new(design, &ports, all)?;
    let most = BATCH * craft_kernel::pool::threads() as u64;
    replace_file(path, |out| {
        // `net` is the one whose text it is.
        let mut put = |text: &str, net: Option<usize>, is_last: bool| {
            let done = out.write_all(text.as_bytes());
            // With the last text of a batch also what the file has not taken yet.
            let done = done.and_then(|()| if is_last { out.flush() } else { Ok(()) });
            done.map_err(|e| {
                let at = net.map(|i| format!(" at net {}", of.d.net_name(of.nets[i])));
                let at = at.unwrap_or_default();
                Diagnostic::new(IO0002, format!("cannot write {path}{at}: {e}"))
            })
        };
        put(&head, None, of.is_empty())?;
        let mut from = 0;
        while from < of.len() {
            job.check()?;
            if cost(from) > BATCH {
                write_large(of, from, &rc(from), &writer, job, &mut put)?;
                from += 1;
                continue;
            }
            let (mut to, mut sum) = (from, 0);
            while to < of.len() && cost(to) <= BATCH && sum + cost(to) <= most {
                sum += cost(to);
                to += 1;
            }
            let batch: Vec<usize> = (from..to).collect();
            let made = try_map_costed(
                &batch,
                |i| cost(*i),
                |_, i| writer.text(&of.net(*i, &rc(*i))?.net),
            )?;
            for (i, text) in batch.iter().zip(made) {
                put(&text, Some(*i), i + 1 == to)?;
            }
            from = to;
        }
        Ok(())
    })
}

/// Writes one net with the text of its capacitors in parts, which are made in parallel, a few for each thread at a time.
fn write_large(
    of: &SpefNets<'_>,
    i: usize,
    rc: &RcNet,
    writer: &sc_spef::NetWriter<'_>,
    job: &craft_kernel::Job,
    put: &mut impl FnMut(&str, Option<usize>, bool) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    const PART: usize = 1 << 14;
    let (net, count) = (of.bare(i, rc), caps_of(rc));
    // In the order of the capacitors, so that it is the sum that `NetWriter::text` makes of them.
    let all = rc.gnd.iter().copied().chain(rc.couple.iter().map(|c| c.3));
    put(&writer.begin(&net, (count, all.sum()))?, Some(i), false)?;
    let parts: Vec<usize> = (0..count).step_by(PART).collect();
    for some in parts.chunks(8 * craft_kernel::pool::threads()) {
        job.check()?;
        let made = craft_kernel::try_map(some, |_, &k| {
            writer.caps(&net, k, &of.caps(i, rc, k..count.min(k + PART))?)
        })?;
        for text in made {
            put(&text, Some(i), false)?;
        }
    }
    put(&writer.end(&net)?, Some(i), true)
}

/// Lets `write` write a file that then takes the place of `path`. Until all is written it is beside it with a name of its own,
/// `<name>.<some letters>.partial`, so two runs do not meet, a reader sees a whole file, and an error leaves nothing; only a
/// run that is killed leaves that file. What is at the path and no plain file, like a pipe, is written to as it is.
fn replace_file(
    path: &str,
    write: impl FnOnce(&mut dyn std::io::Write) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    use std::os::unix::fs::PermissionsExt as _;
    let failed = |e: std::io::Error| {
        Diagnostic::new(craft_format::IO0002, format!("cannot write {path}: {e}"))
    };
    // A link stays one, also when the file that it names is not there yet.
    let mut to = std::path::PathBuf::from(path);
    let mut links = 0;
    while let Ok(next) = std::fs::read_link(&to) {
        links += 1;
        if links > 40 {
            return Err(failed(std::io::Error::other("a link that leads to itself")));
        }
        to = to.parent().map_or_else(|| next.clone(), |p| p.join(&next));
    }
    let old = std::fs::metadata(&to).ok();
    if old.is_some() {
        // A file that may not be written is not replaced, though its folder would allow it.
        let may = std::fs::OpenOptions::new().write(true).open(&to);
        may.map_err(failed)?;
    }
    if old.as_ref().is_some_and(|m| !m.is_file()) {
        let file = std::fs::OpenOptions::new().write(true).open(&to);
        return write(&mut std::io::BufWriter::new(file.map_err(failed)?));
    }
    let dir = to.parent().filter(|p| !p.as_os_str().is_empty());
    // The rights of the old file, or those of any new one.
    let rights = old.map_or_else(
        || std::fs::Permissions::from_mode(0o666),
        |m| m.permissions(),
    );
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    let file = tempfile::Builder::new()
        .prefix(&name)
        .suffix(".partial")
        .permissions(rights)
        .tempfile_in(dir.unwrap_or_else(|| std::path::Path::new(".")))
        .map_err(failed)?;
    let mut out = std::io::BufWriter::new(file);
    write(&mut out)?;
    let file = out.into_inner().map_err(|e| failed(e.into_error()))?;
    // Some file systems say only now that there was no space.
    file.as_file().sync_all().map_err(failed)?;
    file.persist(&to).map_err(|e| failed(e.error))?;
    Ok(())
}

/// The name and the direction of a port.
fn port_of(d: &Design, port: PortId) -> (String, SpefDir) {
    let dir = match *d.ports.dir.get(port.raw()) {
        PortDir::Input => SpefDir::Input,
        PortDir::Output => SpefDir::Output,
        PortDir::Inout => SpefDir::Both,
    };
    (d.port_names(port.raw()).0.clone(), dir)
}

/// The names of the instance and of the pin of it.
fn pin_of(d: &Design, pin: PinId) -> (String, String) {
    let inst = d.pins.inst.get(pin.raw()).raw();
    let name = d.names.get(d.pins.port.get(pin.raw()).raw());
    (d.inst_name(inst).to_string(), name.to_string())
}

fn node_text(d: &Design, node: NodeName) -> SpefNode {
    match node {
        NodeName::Port(p) => SpefNode::Port(port_of(d, p).0),
        NodeName::Pin(p) => {
            let (inst, pin) = pin_of(d, p);
            SpefNode::Pin { inst, pin }
        }
        NodeName::Internal(n) => SpefNode::Internal(n),
    }
}

/// A node of a net as the partner of a coupling capacitor.
fn partner(d: &Design, net: NetId, node: NodeName) -> SpefPartner {
    match node_text(d, node) {
        SpefNode::Port(name) => SpefPartner::Port(name),
        SpefNode::Pin { inst, pin } => SpefPartner::Pin { inst, pin },
        SpefNode::Internal(n) => SpefPartner::Node {
            net: d.net_name(net).to_string(),
            bit: d.nets.bit_of(net),
            n,
        },
    }
}

/// The first entry of `by` (sorted by key, then node) with the key `key`.
fn first_of<K: Ord + Copy>(by: &[(K, u32)], key: K) -> Option<u32> {
    let i = by.partition_point(|e| e.0 < key);
    by.get(i).filter(|e| e.0 == key).map(|e| e.1)
}

/// The node with the key `key` when exactly one node has it, as the timer reads a port: two
/// nodes at one place (on different layers) do not say which one is the port.
fn only_of<K: Ord + Copy>(by: &[(K, u32)], key: K) -> Option<u32> {
    let i = by.partition_point(|e| e.0 < key);
    let here = by.get(i).filter(|e| e.0 == key)?;
    by.get(i + 1).is_none_or(|e| e.0 != key).then_some(here.1)
}

/// What each node of a network is, and how many of `ports` no node stands for. A node with a pin is that pin, the first
/// one when several have it; one without a pin at the place of a port, and the only one there, is the port; all others are
/// internal, numbered from 1 in node order. Cost: the nodes sorted once, then a search for each port and pin.
fn node_names(
    d: &Design,
    nodes: &[RcNode],
    ports: &[PortId],
    pins: &[PinId],
) -> (Box<[NodeName]>, u64) {
    let mut by_at: Vec<((i32, i32), u32)> = Vec::new();
    for (i, n) in (0_u32..).zip(nodes) {
        if n.pin.is_none() {
            by_at.push(((n.at.x, n.at.y), i));
        }
    }
    by_at.sort_unstable();
    let by_pin = nodes_of_pins(nodes);
    let mut names = vec![NodeName::Internal(0); nodes.len()];
    let mut without = 0_u64;
    for &port in ports {
        let found = port_at(d, port)
            .and_then(|a| only_of(&by_at, (a.x, a.y)))
            .filter(|&i| matches!(names[i as usize], NodeName::Internal(_)));
        match found {
            Some(i) => names[i as usize] = NodeName::Port(port),
            None => without += 1,
        }
    }
    for &pin in pins {
        if let Some(i) = first_of(&by_pin, pin.raw()) {
            names[i as usize] = NodeName::Pin(pin);
        }
    }
    let mut count = 0;
    for name in &mut names {
        if let NodeName::Internal(n) = name {
            count += 1;
            *n = count;
        }
    }
    (names.into_boxed_slice(), without)
}

/// The nodes that stand for a pin, by pin and then in order.
fn nodes_of_pins(nodes: &[RcNode]) -> Vec<(u32, u32)> {
    let all = (0_u32..).zip(nodes);
    let mut by_pin: Vec<(u32, u32)> = all.filter_map(|(i, n)| Some((n.pin?.raw(), i))).collect();
    by_pin.sort_unstable();
    by_pin
}

/// The SPEF net of one network with its ports, pins and resistors, without capacitors. `names` are those of its nodes.
fn spef_net(
    d: &Design,
    net: NetId,
    rc: &RcNet,
    (ports, pins): (&[PortId], &[PinId]),
    names: &[NodeName],
) -> SpefNet {
    let um = f64::from(d.libs.as_ref().map_or(1000, |l| l.dbu_per_micron()));
    let xy = |a: Point| (f64::from(a.x) / um, f64::from(a.y) / um);
    let by_pin = nodes_of_pins(&rc.nodes);
    let mut conns = Vec::with_capacity(ports.len() + pins.len());
    for &port in ports {
        let (name, dir) = port_of(d, port);
        conns.push(SpefConn::Port {
            name,
            dir,
            xy: port_at(d, port).map(xy),
        });
    }
    for &pin in pins {
        let (inst, name) = pin_of(d, pin);
        let (cell, dir) = match *d.insts.master.get(d.pins.inst.get(pin.raw()).raw()) {
            MasterRef::LibCell(c) => d.libs.as_ref().filter(|l| c.raw() < l.cell_count()).map_or(
                (None, SpefDir::Both),
                |l| {
                    let m = l.master(c);
                    let of = m.pins.iter().find(|p| p.name == name);
                    let dir = of.map_or(SpefDir::Both, |p| pin_dir(p.direction));
                    (Some(m.name.clone()), dir)
                },
            ),
            MasterRef::Module(_) => (None, SpefDir::Both),
        };
        let at = first_of(&by_pin, pin.raw()).map(|i| rc.nodes[i as usize].at);
        conns.push(SpefConn::Pin {
            inst,
            pin: name,
            dir,
            xy: at.map(xy),
            cell,
        });
    }
    let text = |n: u32| node_text(d, names[n as usize]);
    SpefNet {
        name: d.net_name(net).to_string(),
        bit: d.nets.bit_of(net),
        escaped: false,
        conns,
        caps: Vec::new(),
        res: rc
            .res
            .iter()
            .map(|&(a, b, r)| (text(a), text(b), r))
            .collect(),
    }
}

/// The text of a SPEF file: the file, read by position, or the text of a gzip file in a mapped
/// scratch file.
enum SpefInput {
    File(std::fs::File),
    Gzip(craft_mmap::Mapped),
}

impl SpefInput {
    fn text(&self) -> sc_spef::SpefText<'_> {
        match self {
            SpefInput::File(f) => sc_spef::SpefText::File(f),
            SpefInput::Gzip(m) => sc_spef::SpefText::Bytes(m.bytes()),
        }
    }

    /// Lets the pages of `range` of a mapped text go.
    fn release(&self, range: std::ops::Range<usize>) {
        if let SpefInput::Gzip(m) = self {
            let _ = m.release(range);
        }
    }
}

/// The text of the SPEF file at `path`: the file itself, or, when it starts with the gzip magic
/// bytes, its text decompressed into an unlinked file in `scratch` (the system's temporary
/// directory without one).
fn text_of(path: &str, scratch: Option<&std::path::Path>) -> Result<SpefInput, Diagnostic> {
    use std::io::Read as _;
    let cannot_read =
        |e: std::io::Error| Diagnostic::new(IO0002, format!("cannot read {path}: {e}"));
    let mut file = std::fs::File::open(path).map_err(cannot_read)?;
    if !file.metadata().map_err(cannot_read)?.is_file() {
        return Err(cannot_read(std::io::Error::other("not a regular file")));
    }
    let mut head = Vec::with_capacity(2);
    (&mut file)
        .take(2)
        .read_to_end(&mut head)
        .map_err(cannot_read)?;
    if head != [0x1f, 0x8b] {
        return Ok(SpefInput::File(file));
    }
    let file = std::fs::File::open(path).map_err(cannot_read)?;
    let scratch = scratch.map_or_else(std::env::temp_dir, std::path::Path::to_path_buf);
    let mut damaged = None;
    let text = craft_mmap::Mapped::written(&scratch, |w| {
        sc_io::gzip::stream(file, w).map_err(|e| match e {
            sc_io::gzip::StreamError::Io(e) => e,
            sc_io::gzip::StreamError::Damaged(e) => {
                let io = std::io::Error::new(e.kind(), e.to_string());
                damaged = Some(e);
                io
            }
        })
    });
    match (text, damaged) {
        (Ok(t), _) => Ok(SpefInput::Gzip(t)),
        (Err(_), Some(e)) => Err(Diagnostic::new(
            sc_spef::codes::SPF0122,
            format!("cannot decompress {path}: {e}"),
        )),
        (Err(e), None) => Err(cannot_read(e)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn put(path: &std::path::Path, text: &str) -> Result<(), Diagnostic> {
        replace_file(path.to_str().unwrap(), |out| {
            out.write_all(text.as_bytes()).unwrap();
            Ok(())
        })
    }

    fn files(dir: &std::path::Path) -> Vec<String> {
        let all = std::fs::read_dir(dir).unwrap();
        let mut all: Vec<String> = all
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    }

    /// An error after a part is written: no file, no temporary one, and an older file as it was.
    #[test]
    fn an_error_in_the_middle_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.spef");
        let fail = || {
            replace_file(path.to_str().unwrap(), |out| {
                out.write_all("x".repeat(100_000).as_bytes()).unwrap();
                let is_part = |f: &String| f.starts_with("a.spef.") && f.ends_with(".partial");
                assert!(files(dir.path()).iter().any(is_part));
                Err(Diagnostic::new(IO0002, "the middle"))
            })
        };
        assert_eq!(fail().unwrap_err().message, "the middle");
        assert_eq!(files(dir.path()), [""; 0]);
        put(&path, "old").unwrap();
        fail().unwrap_err();
        assert_eq!(files(dir.path()), ["a.spef"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    }

    /// Two writers of one path at the same time have a temporary file each, and the last one to end is what is there.
    #[test]
    fn two_writers_of_one_path_do_not_meet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.spef");
        replace_file(path.to_str().unwrap(), |out| {
            out.write_all("x".repeat(50_000).as_bytes()).unwrap();
            replace_file(path.to_str().unwrap(), |other| {
                other.write_all(b"the other").unwrap();
                assert_eq!(files(dir.path()).len(), 2);
                Ok(())
            })?;
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "the other");
            out.write_all("y".repeat(50_000).as_bytes()).unwrap();
            Ok(())
        })
        .unwrap();
        let want = "x".repeat(50_000) + &"y".repeat(50_000);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
        assert_eq!(files(dir.path()), ["a.spef"]);
    }

    /// The rights are those that any new file has, or those of the older file, and a link stays one.
    #[test]
    fn the_file_has_the_rights_of_a_plain_write() {
        let dir = tempfile::tempdir().unwrap();
        let (path, plain) = (dir.path().join("a.spef"), dir.path().join("plain"));
        let rights = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode();
        std::fs::write(&plain, "").unwrap();
        put(&path, "new").unwrap();
        assert_eq!(rights(&path), rights(&plain));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        put(&link, "newer").unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "newer");
        assert_eq!(rights(&path) & 0o777, 0o600);
        // The file that the link names is not there yet.
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("a.spef", &link).unwrap();
        put(&link, "first").unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
        // A file that may not be written stays, and so does a link to itself.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert_eq!(put(&path, "no").unwrap_err().code(), IO0002);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
        let own = dir.path().join("own");
        std::os::unix::fs::symlink("own", &own).unwrap();
        let d = put(&own, "no").unwrap_err();
        assert!(d.message.contains("a link that leads to itself"), "{d:?}");
        assert_eq!(files(dir.path()), ["a.spef", "link", "own", "plain"]);
    }
}
