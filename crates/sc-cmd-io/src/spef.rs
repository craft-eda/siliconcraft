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
route.extract -rules crates/craft-rcx-rules/data/sky130hd-rcx_patterns.rules -label extract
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
    // Ports and pins of each net from the design.
    let pins = d.net_pins();
    let mut port_nets: BTreeMap<u32, Vec<PortId>> = BTreeMap::new();
    if let Some(top) = d.top {
        for q in d.module_ports(top) {
            let id = PortId::new(q);
            if let Some(n) = d.ports.net_of(id) {
                port_nets.entry(n.raw()).or_default().push(id);
            }
        }
    }
    let cost = |rc: &RcNet| (rc.nodes.len() + rc.res.len() + rc.couple.len()) as u64;
    let made = try_map_costed(
        nets,
        |(_, rc)| cost(rc),
        |_, &(net, rc)| {
            let on_net = port_nets.get(&net.raw()).map_or(&[][..], Vec::as_slice);
            Ok(spef_net(d, net, rc, on_net, pins.row(net.index())))
        },
    )?;
    // The partners need the names of the nodes of the other nets, so they come second.
    let coupled = try_map_costed(
        nets,
        |(_, rc)| rc.couple.len() as u64,
        |i, &(net, rc)| {
            rc.couple
                .iter()
                .map(|&(node, other, there, ff)| {
                    let a = made[i].1.get(node as usize);
                    let b = nets
                        .binary_search_by_key(&other, |n| n.0)
                        .ok()
                        .and_then(|k| Some((&made[k].0.net, made[k].1.get(there as usize)?)));
                    let (Some(a), Some((other, b))) = (a, b) else {
                        return Err(Diagnostic::new(
                            sc_timing::codes::INVARIANT,
                            format!(
                                "net {} has a coupling capacitor to a node that is not in the networks to write",
                                d.net_name(net)
                            ),
                        ));
                    };
                    Ok(SpefCap {
                        a: a.clone(),
                        b: Some(partner(other, b)),
                        ff,
                    })
                })
                .collect::<Result<Vec<SpefCap>, Diagnostic>>()
        },
    )?;
    Ok(made
        .into_iter()
        .zip(coupled)
        .map(|((mut w, _), caps)| {
            w.net.caps.extend(caps);
            w
        })
        .collect())
}

/// The node `node` of `net` as the partner of a coupling capacitor.
fn partner(net: &SpefNet, node: &SpefNode) -> SpefPartner {
    match node {
        SpefNode::Port(name) => SpefPartner::Port(name.clone()),
        SpefNode::Pin { inst, pin } => SpefPartner::Pin {
            inst: inst.clone(),
            pin: pin.clone(),
        },
        SpefNode::Internal(n) => SpefPartner::Node {
            net: net.name.clone(),
            bit: net.bit,
            n: *n,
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

/// The SPEF net of the network `rc` of `net` without its coupling capacitors, and the names of
/// its nodes.
///
/// The ports of the net come first in `*CONN`, then its pins in pin order. A pin is the first
/// node with that pin (a second node of a pin becomes an internal node); a port is the only
/// node without a pin at the place of its I/O pin, the rule of the timer, and a port with no such
/// node or with two is in `*CONN` but names no node (`ports_without_node`). Every other node is
/// internal, numbered from 1 in node order. Cost: the nodes sorted once, then a search for each
/// port and pin.
#[allow(
    clippy::too_many_lines,
    reason = "ports, pins, internal nodes, capacitors and resistors of one net in order"
)]
fn spef_net(
    d: &Design,
    net: NetId,
    rc: &RcNet,
    ports: &[PortId],
    pins_of_net: &[PinId],
) -> (WrittenNet, Vec<SpefNode>) {
    let um = f64::from(d.libs.as_ref().map_or(1000, |l| l.dbu_per_micron()));
    let mut by_pin: Vec<(u32, u32)> = Vec::new();
    let mut by_at: Vec<((i32, i32), u32)> = Vec::new();
    for (i, n) in rc.nodes.iter().enumerate() {
        let i = u32::try_from(i).unwrap_or(u32::MAX);
        match n.pin {
            Some(p) => by_pin.push((p.raw(), i)),
            None => by_at.push(((n.at.x, n.at.y), i)),
        }
    }
    by_pin.sort_unstable();
    by_at.sort_unstable();
    let mut node: Vec<Option<SpefNode>> = vec![None; rc.nodes.len()];
    let mut conns = Vec::new();
    let mut header = Vec::with_capacity(ports.len());
    let mut without = 0_u64;
    for &port in ports {
        let (name, _) = d.port_names(port.raw());
        let dir = match *d.ports.dir.get(port.raw()) {
            PortDir::Input => SpefDir::Input,
            PortDir::Output => SpefDir::Output,
            PortDir::Inout => SpefDir::Both,
        };
        let at = port_at(d, port);
        let found = at
            .and_then(|a| only_of(&by_at, (a.x, a.y)))
            .filter(|&i| node[i as usize].is_none());
        if let Some(i) = found {
            node[i as usize] = Some(SpefNode::Port(name.clone()));
        } else {
            without += 1;
        }
        header.push((name.clone(), dir));
        conns.push(SpefConn::Port {
            name,
            dir,
            xy: at.map(|a| (f64::from(a.x) / um, f64::from(a.y) / um)),
        });
    }
    for &pin in pins_of_net {
        let inst = d.pins.inst.get(pin.raw()).raw();
        let inst_name = d.inst_name(inst).to_string();
        let pin_name = d.names.get(d.pins.port.get(pin.raw()).raw()).to_string();
        let (cell, dir) = match *d.insts.master.get(inst) {
            MasterRef::LibCell(c) => d.libs.as_ref().filter(|l| c.raw() < l.cell_count()).map_or(
                (None, SpefDir::Both),
                |l| {
                    let m = l.master(c);
                    (
                        Some(m.name.clone()),
                        m.pins
                            .iter()
                            .find(|p| p.name == pin_name)
                            .map_or(SpefDir::Both, |p| pin_dir(p.direction)),
                    )
                },
            ),
            MasterRef::Module(_) => (None, SpefDir::Both),
        };
        let first = first_of(&by_pin, pin.raw());
        let at = first.map(|i| rc.nodes[i as usize].at);
        if let Some(i) = first {
            node[i as usize] = Some(SpefNode::Pin {
                inst: inst_name.clone(),
                pin: pin_name.clone(),
            });
        }
        conns.push(SpefConn::Pin {
            inst: inst_name,
            pin: pin_name,
            dir,
            xy: at.map(|a| (f64::from(a.x) / um, f64::from(a.y) / um)),
            cell,
        });
    }
    let mut internal = 0_u32;
    let nodes: Vec<SpefNode> = node
        .into_iter()
        .map(|n| {
            n.unwrap_or_else(|| {
                internal += 1;
                SpefNode::Internal(internal)
            })
        })
        .collect();
    let caps = rc
        .gnd
        .iter()
        .enumerate()
        .map(|(i, &ff)| SpefCap {
            a: nodes[i].clone(),
            b: None::<SpefPartner>,
            ff,
        })
        .collect();
    let res = rc
        .res
        .iter()
        .map(|&(a, b, r)| (nodes[a as usize].clone(), nodes[b as usize].clone(), r))
        .collect();
    let written = WrittenNet {
        net: SpefNet {
            name: d.net_name(net).to_string(),
            bit: d.nets.bit_of(net),
            escaped: false,
            conns,
            caps,
            res,
        },
        ports: header,
        ports_without_node: without,
    };
    (written, nodes)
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
