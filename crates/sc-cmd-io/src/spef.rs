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

use std::collections::{BTreeMap, HashMap};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::Point;
use sc_core::id::{InstId, NetId, PinId, PortId};
use sc_db::library::model::PinDirection;
use sc_db::{Design, MasterRef, PortDir, RcNet, RcNode};
use sc_format::IO0002;
use sc_kernel::{Ctx, try_map_costed};
use sc_spef::{SpefCap, SpefConn, SpefDir, SpefNet, SpefNode, SpefPartner};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes::{
    SPEF_COUPLING_FOLDED, SPEF_KEPT, SPEF_NET_REFUSED, SPEF_NET_TWICE, SPEF_NET_UNKNOWN,
    SPEF_NODE_UNKNOWN, SPEF_VALUE,
};
use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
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

/// The nets, instances and ports of the top module of a design by name, for the lookups of one
/// read. A SPEF names the flat design; a net or instance of a module below the top has a local
/// name that is not the flat name, so only the top module is looked up (a name of a lower level
/// is not in the design: `APP1429` or `APP1430`).
struct Names<'a> {
    d: &'a Design,
    nets: HashMap<(&'a str, Option<i32>), NetId>,
    insts: HashMap<&'a str, InstId>,
    ports: HashMap<String, PortId>,
}

impl<'a> Names<'a> {
    fn new(d: &'a Design) -> Self {
        let in_top = |m: sc_core::id::ModuleId| d.top.is_none_or(|t| t == m);
        let mut nets = HashMap::new();
        for i in 0..d.nets.len() {
            let id = NetId::new(i);
            if d.nets.is_alive(id) && in_top(*d.nets.parent.get(i)) {
                let name: &str = d.names.get(d.nets.name.get(i).raw());
                nets.entry((name, d.nets.bit_of(id))).or_insert(id);
            }
        }
        let mut insts = HashMap::new();
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i) && in_top(*d.insts.parent.get(i)) {
                let name: &str = d.names.get(d.insts.name.get(i).raw());
                insts.entry(name).or_insert(InstId::new(i));
            }
        }
        let mut ports = HashMap::new();
        if let Some(top) = d.top {
            for p in d.module_ports(top) {
                ports.entry(d.port_names(p).0).or_insert(PortId::new(p));
            }
        }
        Self {
            d,
            nets,
            insts,
            ports,
        }
    }

    /// The net of the design for a SPEF net: the net of its name and bit, or else the one net
    /// that every port of its `*CONN` is on (a net named after its port in the design, and after
    /// another net in the file). A net with no port, or with ports on different nets, has none.
    fn net_of(&self, s: &SpefNet) -> Option<NetId> {
        if let Some(&n) = self.nets.get(&(s.name.as_str(), s.bit)) {
            return Some(n);
        }
        let mut found = None;
        for c in &s.conns {
            if let SpefConn::Port { name, .. } = c {
                let net = self.d.ports.net_of(*self.ports.get(name)?)?;
                if *found.get_or_insert(net) != net {
                    return None;
                }
            }
        }
        found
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
                        .ports
                        .get(name)
                        .ok_or_else(|| who(&format!("the port `{name}` is not in the design")))?;
                    if d.ports.net_of(*port) != Some(net) {
                        return Err(who(&format!("the port `{name}` is on another net")));
                    }
                    (None, port_at(d, *port).unwrap_or_else(|| at_of(xy)))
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
    sc_db::parasitics::check_net(d, net, &rc)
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
            "Reads a SPEF file and stores one RC network for each of its nets, for an RC corner. The timer reads a stored network before its estimate, whatever `timing.wire` says, and `io.write_spef` writes it.\n\n\
            Names are the names of the design: a net is its name and bit, an instance its name, a pin the name of its cell pin and a port the name of a port of the top module. The units of the file are converted to fF and kOhm. Pin capacitances are not in the networks (the timer takes them from the library). Coupling capacitors are added to the capacitance to ground of their node on the net that lists them, because the database stores no coupling (`APP1432` says so).\n\n\
            A net of the file that the design does not have by name or by the ports of its `*CONN` (`APP1429`; a net that the design names after its port is found by the port, if all its ports are on one net), a second net of the file that reaches the same net of the design (`APP1438`), a net with a pin or port that is not on that net of the design (`APP1430`), a value the database cannot store (`APP1431`) or a network the database refuses, an empty `*D_NET` or a resistor from a node to itself (`APP1435`), is left out with a warning that names the net and the reason, and the others are stored. A failed read stores nothing.\n\n\
            A read replaces the network of each net it stores and leaves the other nets of the RC corner as they are: the nets the file does not cover keep the network of `route.extract` or of an earlier read, and the timer uses it. The output gives their number as `kept`, and `APP1436` says so when it is not 0. Only the top module is looked up by name.\n\n\
            `rc_corner` defaults to the RC corner of the first corner of the design.",
        )
        .with_examples(const { &[
            Example::flow(
                "Extract, write SPEF and read it back",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "global"
command = "route.global"
params = { tile_um = 6.9, min_layer = "met1", max_layer = "met5" }

[[step]]
path = "detailed"
command = "route.detailed"
params = { }

[[step]]
path = "extract"
command = "route.extract"
params = { rules = "crates/sc-rcx-rules/data/sky130hd-rcx_patterns.rules" }

[[step]]
path = "spef"
command = "io.write_spef"
params = { path = "out/help/extracted.spef" }

[[step]]
path = "read"
command = "io.read_spef"
params = { file = "out/help/extracted.spef" }
"#,
            ),
        ]})
        .with_see_also(&["route.extract", "io.write_spef"])
        .with_diagnostics(&[
            "SPF0101", "SPF0102", "SPF0103", "SPF0104", "SPF0105", "SPF0106", "SPF0107",
            "SPF0108", "SPF0109", "SPF0110", "SPF0111", "SPF0112", "SPF0113", "SPF0114",
            "SPF0115", "SPF0117", "SPF0118", "SPF0119", "SPF0120", "SPF0121", "APP1428",
            "APP1429", "APP1430", "APP1431", "APP1432", "APP1435", "APP1436", "APP1438", "DB0221", "DB0222", "IO0002",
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
        let bytes = std::fs::read(&p.file)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {}: {e}", p.file)))?;
        let (spef, notes) = match sc_spef::read(&bytes, &p.file) {
            Ok(r) => r,
            Err(d) => return Err(fail(ctx, d, "reading SPEF")),
        };
        for n in notes {
            ctx.env.emit(n);
        }
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let rc_corner = match p.rc_corner {
            Some(c) => c,
            None => d.corners.first().map(|c| c.rc.clone()).ok_or_else(|| {
                Diagnostic::new(
                    sc_kernel::codes::NO_RC_CORNER,
                    "the design has no corner, so no RC corner to store the networks for",
                )
            })?,
        };
        let dbu_per_um = f64::from(d.libs.as_ref().map_or(1000, |l| l.dbu_per_micron()));
        let names = Names::new(d);
        // One task per net, the costliest first; the results come back in the order of the file.
        let made = try_map_costed(
            &spef.nets,
            |s| (s.caps.len() + s.res.len() + s.conns.len()) as u64,
            |_, s| {
                let Some(net) = names.net_of(s) else {
                    let shown = s
                        .bit
                        .map_or_else(|| s.name.clone(), |b| format!("{}[{b}]", s.name));
                    return Ok(Err(Left::Unknown(shown)));
                };
                Ok(network(&names, net, s, dbu_per_um).map(|(rc, f)| (net, rc, f)))
            },
        )?;
        let (mut unknown, mut node, mut value, mut refused, mut twice) = (
            Fold::default(),
            Fold::default(),
            Fold::default(),
            Fold::default(),
            Fold::default(),
        );
        let mut folded = 0_u64;
        let mut stored: Vec<(NetId, RcNet)> = Vec::new();
        // The first net of the file that reaches a net of the design has it.
        let mut owner: HashMap<NetId, &str> = HashMap::new();
        for (r, s) in made.into_iter().zip(&spef.nets) {
            match r {
                Ok((net, rc, f)) => {
                    if let Some(first) = owner.get(&net) {
                        twice.add(format!(
                            "`{}` and `{first}` are one net of the design",
                            s.name
                        ));
                        continue;
                    }
                    owner.insert(net, &s.name);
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
        if kept > 0 {
            ctx.env.emit(Diagnostic::new(
                SPEF_KEPT,
                format!(
                    "{kept} nets of the RC corner `{rc_corner}` keep the network stored before, \
                     because the file does not cover them"
                ),
            ));
        }
        let out = SpefRead {
            rc_corner: rc_corner.clone(),
            nets: spef.nets.len() as u64,
            stored: stored.len() as u64,
            skipped,
            kept,
        };
        let mut t = ctx.db.begin();
        match t.set_parasitics(&rc_corner, stored) {
            Ok(()) => {
                let _ = t.commit("io.read_spef");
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
pub(crate) struct WrittenNet {
    /// The net.
    pub net: SpefNet,
    /// The ports of the net with their direction, for the header.
    pub ports: Vec<(String, SpefDir)>,
    /// The ports of the net that no node of the network stands for.
    pub ports_without_node: u64,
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

/// The SPEF net of the stored network `rc` of `net`.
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
pub(crate) fn spef_net(
    d: &Design,
    net: NetId,
    rc: &RcNet,
    ports: &[PortId],
    pins_of_net: &[PinId],
) -> WrittenNet {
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
        let inst_name = d.names.get(d.insts.name.get(inst).raw()).to_string();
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
    WrittenNet {
        net: SpefNet {
            name: d.names.get(d.nets.name.get(net.raw()).raw()).to_string(),
            bit: d.nets.bit_of(net),
            conns,
            caps,
            res,
        },
        ports: header,
        ports_without_node: without,
    }
}
