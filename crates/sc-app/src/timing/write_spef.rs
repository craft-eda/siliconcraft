//! `timing.write_spef`: the wires of the timer as SPEF.
//!
//! A net with a stored network (`route.extract`, `io.read_spef`) in the first RC corner of the
//! design is written from it: its nodes, resistors and capacitances to ground. Every other net
//! has the tree and the unit RC of the Steiner wire model (`timing.wire = steiner`), as the
//! timing engine design says (section 5): every node of a tree is a SPEF node, a Steiner
//! point is an internal node, each edge is one resistor and its capacitance is split equally
//! between its two nodes. Pin capacitances are left out; a reader takes them from the library.
//! The nets come in net order of the database.

use std::collections::BTreeMap;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_kernel::{Backend, Ctx};
use sc_spef::{SpefCap, SpefConn, SpefDir, SpefHeader, SpefNet, SpefNode, write_spef_string};
use sc_timing::codes::INVARIANT;
use sc_timing::prop::wire::{NetParasitics, key_of};
use sc_timing::source::PinKind;
use sc_timing::{Timer, TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::KNOBS_NO_MODEL;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(WriteSpefCmd));
}

/// The parameters of `timing.write_spef`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteSpefParams {
    /// The SPEF file to write.
    pub path: String,
}

/// The unit resistance and capacitance of one routing direction.
#[derive(Debug, Serialize, JsonSchema)]
pub struct UnitRcOut {
    /// kOhm per micron.
    pub r_kohm_per_um: f64,
    /// fF per micron.
    pub c_ff_per_um: f64,
}

/// The output of `timing.write_spef`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SpefWritten {
    /// The file, as given.
    pub path: String,
    /// The number of nets written.
    pub nets: u64,
    /// The number of resistors written.
    pub resistors: u64,
    /// The number of capacitors written.
    pub capacitors: u64,
    /// The unit RC of horizontal wires.
    pub horizontal: UnitRcOut,
    /// The unit RC of vertical wires.
    pub vertical: UnitRcOut,
}

/// The instance and pin of a flat pin name: the pin is the part after the last `/`.
fn split_pin(name: &str) -> Result<(&str, &str), Diagnostic> {
    name.rsplit_once('/').ok_or_else(|| {
        Diagnostic::new(
            INVARIANT,
            format!("the cell pin `{name}` has no instance part"),
        )
    })
}

/// The SPEF node of tree node `i` of a net.
fn node(t: &Timer, n: &NetParasitics, i: usize) -> Result<SpefNode, Diagnostic> {
    if i < n.pins.len() {
        let v = n.pins[i];
        let name = t.name(v);
        if t.cell_name(v).is_some() {
            let (inst, pin) = split_pin(&name)?;
            Ok(SpefNode::Pin {
                inst: inst.to_owned(),
                pin: pin.to_owned(),
            })
        } else {
            Ok(SpefNode::Port(name))
        }
    } else {
        // Steiner points are numbered from 1 after the pins.
        let k = i - n.pins.len() + 1;
        Ok(SpefNode::Internal(u32::try_from(k).unwrap_or(u32::MAX)))
    }
}

/// The SPEF direction of a pin of a net: the driver is an output of its cell (`O`) or an input
/// port (`I`), a sink an input of its cell (`I`) or an output port (`O`), a bidirectional pin
/// `B`.
fn dir(kind: PinKind) -> SpefDir {
    match kind {
        PinKind::InPort | PinKind::CellIn => SpefDir::Input,
        PinKind::OutPort | PinKind::CellOut => SpefDir::Output,
        PinKind::CellInOut | PinKind::InOutPort => SpefDir::Both,
    }
}

/// What [`records`] gives: the output without its path, the nets and the ports.
type Records = (
    SpefWritten,
    Vec<(sc_core::id::NetId, SpefNet)>,
    BTreeMap<String, SpefDir>,
);

/// The SPEF records of the nets of `t`, the ports they reach and the counts of resistors and
/// capacitors.
fn records(
    t: &Timer,
    at: &dyn sc_db::PlacementView,
    stored: Option<&sc_db::Parasitics>,
) -> Result<Records, Diagnostic> {
    let p = t.net_parasitics(at)?.ok_or_else(|| {
        Diagnostic::new(
            INVARIANT,
            "the timer of `timing.write_spef` has no wire model",
        )
    })?;
    let um = |x: i32| f64::from(x) / p.dbu_per_um;
    let mut ports: BTreeMap<String, SpefDir> = BTreeMap::new();
    let mut nets = Vec::with_capacity(p.nets.len());
    let (mut res, mut caps) = (0_u64, 0_u64);
    for n in &p.nets {
        let key = key_of(t.graph(), n.net);
        if stored.is_some_and(|s| s.get(key).is_some()) {
            continue;
        }
        let mut conns = Vec::with_capacity(n.pins.len());
        for (i, &v) in n.pins.iter().enumerate() {
            let xy = t.location(v, at).map(|at| (um(at.x), um(at.y)));
            let d = dir(t.pin_kind(v));
            match (node(t, n, i)?, t.cell_name(v)) {
                (SpefNode::Pin { inst, pin }, Some(cell)) => conns.push(SpefConn::Pin {
                    inst,
                    pin,
                    dir: d,
                    xy,
                    cell: Some(cell),
                }),
                (SpefNode::Port(name), _) => {
                    ports.insert(name.clone(), d);
                    conns.push(SpefConn::Port { name, dir: d, xy });
                }
                _ => return Err(Diagnostic::new(INVARIANT, "a cell pin without a cell")),
            }
        }
        // A capacitor per node in RC tree order; a resistor per edge, from the parent.
        let mut by_rc = vec![0_usize; n.rc.len()];
        for (tree_node, &rc_node) in n.rc.node.iter().enumerate() {
            if let Some(slot) = by_rc.get_mut(rc_node as usize) {
                *slot = tree_node;
            }
        }
        let mut cap = Vec::with_capacity(n.rc.len());
        let mut r = Vec::with_capacity(n.rc.len());
        for k in 0..n.rc.len() {
            let here = node(t, n, by_rc[k])?;
            cap.push(SpefCap {
                a: here.clone(),
                b: None,
                ff: n.rc.c[k],
            });
            if k > 0 {
                let parent = node(t, n, by_rc[n.rc.parent[k] as usize])?;
                r.push((parent, here, n.rc.r[k]));
            }
        }
        res += r.len() as u64;
        caps += cap.len() as u64;
        let (name, bit) = t.net_name_bit(n.net);
        nets.push((
            key,
            SpefNet {
                name,
                bit,
                conns,
                caps: cap,
                res: r,
            },
        ));
    }
    let out = SpefWritten {
        path: String::new(),
        nets: nets.len() as u64,
        resistors: res,
        capacitors: caps,
        horizontal: UnitRcOut {
            r_kohm_per_um: p.unit.h.0,
            c_ff_per_um: p.unit.h.1,
        },
        vertical: UnitRcOut {
            r_kohm_per_um: p.unit.v.0,
            c_ff_per_um: p.unit.v.1,
        },
    };
    Ok((out, nets, ports))
}

struct WriteSpefCmd;

impl Command<Ctx> for WriteSpefCmd {
    type Params = WriteSpefParams;
    type Output = SpefWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.write_spef",
            "Write the wires of the timer as SPEF",
            CommandKind::Mutation,
            Stability::Experimental,
            KNOBS_NO_MODEL,
            &[],
        )
        .with_description(
            "Writes the wires of the timer as SPEF to `path`. A net with a stored network (`route.extract`, `io.read_spef`) in the first RC corner of the design is written from it: its nodes, resistors and capacitances to ground. Every other net that the Steiner wire model times has its Steiner tree and the unit RC, whatever `timing.wire` says (a SPEF file holds wires).\n\n\
            Every pin of a net is a node, every Steiner point an internal node `<net>:<n>`, every tree edge one resistor, and the wire capacitance of an edge is split equally between its two nodes. Pin capacitances are not written: a reader takes them from the library. Nets of the clock network, which the timer keeps ideal, and nets without a driver or without a sink are not written. Capacitances are in fF, resistances in kOhm, and every number is the exact value the timer uses. A net that is a bus bit is written as its bus name, brackets escaped, followed by the bit.\n\n\
            The output gives the counts and the unit RC of each direction, and so do the metrics `timing.spef.nets`, `timing.spef.resistors`, `timing.spef.capacitors`, `timing.spef.r_kohm_per_um.horizontal|vertical` and `timing.spef.c_ff_per_um.horizontal|vertical`.\n\n\
            The design must have constraints (the clock network, whose nets have no wires, comes from them) and be placed; a pin without a location is `TIM0401`. The command changes nothing in the design and provides the fact `parasitics`; any later move invalidates it.",
        )
        .with_examples(const { &[
            Example::flow(
                "Write the wires of a placed design",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "legalize"
command = "place.legalize"
params = { scope = "all" }

[[step]]
path = "spef"
command = "timing.write_spef"
params = { path = "out/help/flat.spef" }
"#,
            ),
        ]})
        .with_see_also(&["timing.report", "place.legalize"])
        .with_diagnostics(&["TIM0401", "TIM0403", "TIM0408", "SPF0001", "SPF0002", "SPF0003", "SPF0004", "SPF0005", "SPF0006", "SPF0007", "SPF0008", "IO0002"])
        .with_outputs(&["path"])
        .with_summary(&["timing.spef.nets", "timing.spef.capacitors"])
        .with_facts(
            &[
                Fact::Library,
                Fact::Netlist,
                Fact::Constraints,
                Fact::Placed,
            ],
            &[Fact::Parasitics],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: WriteSpefParams) -> Result<SpefWritten, Diagnostic> {
        ctx.env.backend("sta", &[Backend::Cpu])?;
        let knobs = TimingKnobs {
            wire: "steiner".to_owned(),
            ..TimingKnobs::from_values(&ctx.env.knobs)?
        };
        let wire = WireKnobs::from_values(&ctx.env.knobs)?;
        let snap = ctx.db.snapshot();
        let (t, notes) = Timer::new(&snap, &knobs, &wire, &ctx.env.job)?;
        for n in notes {
            ctx.env.emit(n);
        }
        let design = snap.design.top.map_or_else(String::new, |m| {
            ctx.db
                .name(*snap.design.modules.name.get(m.raw()))
                .to_owned()
        });
        let d = &snap.design;
        let stored = d
            .corners
            .first()
            .and_then(|c| d.parasitics.iter().find(|p| p.rc_corner == c.rc))
            .map(|p| &**p);
        let (mut out, mut nets, mut ports) =
            records(&t, &sc_db::DesignPlacement::new(&snap), stored)?;
        if let Some(stored) = stored {
            // The stored networks: ports and pins of each net from the design.
            let pins = d.net_pins();
            let mut port_nets: BTreeMap<u32, Vec<sc_core::id::PortId>> = BTreeMap::new();
            if let Some(top) = d.top {
                for q in d.module_ports(top) {
                    let id = sc_core::id::PortId::new(q);
                    if let Some(n) = d.ports.net_of(id) {
                        port_nets.entry(n.raw()).or_default().push(id);
                    }
                }
            }
            for (net, rc) in stored.iter() {
                let on_net = port_nets.get(&net.raw()).map_or(&[][..], Vec::as_slice);
                let sn = crate::io::spef_net(d, net, rc, on_net, &mut ports, pins.row(net.index()));
                out.resistors += sn.res.len() as u64;
                out.capacitors += sn.caps.len() as u64;
                nets.push((net, sn));
            }
            nets.sort_by_key(|(n, _)| *n);
            out.nets = nets.len() as u64;
        }
        let nets: Vec<SpefNet> = nets.into_iter().map(|(_, n)| n).collect();
        let text = write_spef_string(
            &SpefHeader {
                design,
                name_map: false,
                ports: ports.into_iter().collect(),
            },
            &nets,
        )?;
        std::fs::write(&p.path, text)
            .map_err(|e| Diagnostic::new(sc_io::IO0002, format!("cannot write {}: {e}", p.path)))?;
        #[allow(clippy::cast_precision_loss, reason = "a count for reporting")]
        for (name, v) in [
            ("timing.spef.nets", out.nets as f64),
            ("timing.spef.resistors", out.resistors as f64),
            ("timing.spef.capacitors", out.capacitors as f64),
            (
                "timing.spef.r_kohm_per_um.horizontal",
                out.horizontal.r_kohm_per_um,
            ),
            (
                "timing.spef.c_ff_per_um.horizontal",
                out.horizontal.c_ff_per_um,
            ),
            (
                "timing.spef.r_kohm_per_um.vertical",
                out.vertical.r_kohm_per_um,
            ),
            ("timing.spef.c_ff_per_um.vertical", out.vertical.c_ff_per_um),
        ] {
            ctx.env.events.metric(None, name, v);
        }
        out.path = p.path;
        Ok(out)
    }
}
