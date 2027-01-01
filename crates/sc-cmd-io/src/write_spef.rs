//! `io.write_spef`: the wires of the timer as SPEF.
//!
//! A net with a stored network (`route.extract`, `io.read_spef`) in the first RC corner of the
//! design is written from it when the timer uses it: its nodes, resistors and capacitances to
//! ground. With `timing.wire = table` a net without one has its network of the global route, as the
//! timer. Every other net has the tree and the unit RC of the Steiner wire model
//! (`timing.wire = steiner`), as the timing engine design says (section 5): every node of a
//! tree is a SPEF node, a Steiner point is an internal node, each edge is one resistor and its
//! capacitance is split equally between its two nodes. A stored network that the timer cannot use
//! (`TIM0423`) is written from the network too: the file keeps what was extracted, and the note
//! says that the timer times the net with the estimate. Pin capacitances are left out; a reader takes them from the library. The nets come in net order of the database.
//!
//! The nets are made in parallel, one task per net (largest first), and put in net order after;
//! the file is the same at any thread count. Memory: the records of all nets, and per task the
//! record of one net.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_core::id::NetId;
use sc_kernel::{Backend, Ctx, try_map_costed};
use sc_spef::{SpefCap, SpefConn, SpefDir, SpefHeader, SpefNet, SpefNode, write_spef_string};
use sc_timing::codes::INVARIANT;
use sc_timing::para::RcState;
use sc_timing::prop::wire::{NetParasitics, key_of};
use sc_timing::source::PinKind;
use sc_timing::{Timer, TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes::SPEF_WRITE_UNUSABLE;
use sc_timing::ctx::KNOBS_NO_MODEL;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(WriteSpefCmd));
}

/// The parameters of `io.write_spef`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteSpefParams {
    /// The SPEF file to write.
    pub path: String,
}

/// The unit resistance and capacitance of one routing direction.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct UnitRcOut {
    /// kOhm per micron.
    pub r_kohm_per_um: f64,
    /// fF per micron.
    pub c_ff_per_um: f64,
}

/// The output of `io.write_spef`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SpefWritten {
    /// The file, as given.
    pub path: String,
    /// The number of nets written.
    pub nets: u64,
    /// The nets written from the stored network the timer uses.
    pub stored: u64,
    /// The nets written as the estimate of the timer: the nets without a stored network.
    pub estimated: u64,
    /// The nets of `estimated` written from their network of the global route (`timing.wire = table`);
    /// the others have their Steiner tree.
    pub routed: u64,
    /// The nets of `stored` that the timer times with the estimate, because it cannot use their
    /// stored network (`TIM0423`).
    pub unusable: u64,
    /// The ports of stored nets that no node of the network stands for: the port is in
    /// `*CONN` and names no capacitor or resistor.
    pub ports_without_node: u64,
    /// The number of resistors written.
    pub resistors: u64,
    /// The number of capacitors written.
    pub capacitors: u64,
    /// The unit RC of horizontal wires: the layer mean or the explicit value. A kit with a table
    /// of the wire capacitance by net length gives each signal net the capacitance of the table
    /// at its own length, so the capacitors of the file carry that rate and not this one.
    pub horizontal: UnitRcOut,
    /// The unit RC of vertical wires (see `horizontal`).
    pub vertical: UnitRcOut,
}

/// The instance and pin of a flat pin name: the pin is the part after the last `/`.
fn split_pin(name: &str) -> Result<(sc_core::hier_name::HierPath, &str), Diagnostic> {
    sc_core::hier_name::HierPath::split_pin(name).ok_or_else(|| {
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
                inst: inst.as_flat().to_owned(),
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
        PinKind::CellInOut | PinKind::CellOther(_) | PinKind::InOutPort => SpefDir::Both,
    }
}

/// One net written from the estimate.
struct Estimated {
    key: NetId,
    net: SpefNet,
    ports: Vec<(String, SpefDir)>,
}

/// The nets the timer times with the estimate, the nets the timer times from a stored network
/// (left to the caller), the ports and the unit RC.
struct Records {
    estimated: Vec<Estimated>,
    /// The nets with a stored network that the timer cannot use.
    unusable: BTreeSet<NetId>,
    unit: (UnitRcOut, UnitRcOut),
}

/// The SPEF records of the nets of `t` that are written from neither a stored network nor one of
/// `routed`, which are in net order, one task per net.
fn records(
    t: &Timer,
    at: &dyn sc_db::PlacementView,
    routed: &[(u32, Arc<sc_db::RcNet>)],
) -> Result<Records, Diagnostic> {
    let p = t.net_parasitics(at)?.ok_or_else(|| {
        Diagnostic::new(INVARIANT, "the timer of `io.write_spef` has no wire model")
    })?;
    let um = |x: i32| f64::from(x) / p.dbu_per_um;
    let made = try_map_costed(
        &p.nets,
        |n| (n.pins.len() + n.rc.len()) as u64,
        |_, n| -> Result<Option<Estimated>, Diagnostic> {
            let has_route = routed.binary_search_by_key(&n.net, |r| r.0).is_ok();
            if n.source != RcState::Estimated || has_route {
                return Ok(None);
            }
            Ok(Some(estimate(t, at, &um, n)?))
        },
    )?;
    let estimated: Vec<Estimated> = made.into_iter().flatten().collect();
    let unusable = p
        .nets
        .iter()
        .filter(|n| n.source == RcState::Unusable)
        .map(|n| key_of(t.graph(), n.net))
        .collect();
    Ok(Records {
        estimated,
        unusable,
        unit: (
            UnitRcOut {
                r_kohm_per_um: p.unit.h.0,
                c_ff_per_um: p.unit.h.1,
            },
            UnitRcOut {
                r_kohm_per_um: p.unit.v.0,
                c_ff_per_um: p.unit.v.1,
            },
        ),
    })
}

/// The record of net `n` from its Steiner tree.
fn estimate(
    t: &Timer,
    at: &dyn sc_db::PlacementView,
    um: &dyn Fn(i32) -> f64,
    n: &NetParasitics,
) -> Result<Estimated, Diagnostic> {
    let mut ports = Vec::new();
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
                ports.push((name.clone(), d));
                conns.push(SpefConn::Port { name, dir: d, xy });
            }
            _ => return Err(Diagnostic::new(INVARIANT, "a cell pin without a cell")),
        }
    }
    // A capacitor per node in RC tree order; a resistor per edge, from the parent. A node of
    // the RC tree that no tree node names (the place of a pin that has a sink stub) is an
    // internal node numbered after the Steiner points, in RC tree order.
    let mut by_rc = vec![usize::MAX; n.rc.len()];
    for (tree_node, &rc_node) in n.rc.node.iter().enumerate() {
        if let Some(slot) = by_rc.get_mut(rc_node as usize) {
            *slot = tree_node;
        }
    }
    let mut next = n.tree.nodes.len();
    for slot in &mut by_rc {
        if *slot == usize::MAX {
            *slot = next;
            next += 1;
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
    let key = key_of(t.graph(), n.net);
    let (name, bit) = t.net_name_bit(n.net);
    Ok(Estimated {
        key,
        net: SpefNet {
            name,
            bit,
            escaped: false,
            conns,
            caps: cap,
            res: r,
        },
        ports,
    })
}

struct WriteSpefCmd;

impl Command<Ctx> for WriteSpefCmd {
    type Params = WriteSpefParams;
    type Output = SpefWritten;

    /// Keeps the power intent: it writes a file and changes no cell or net.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_spef",
            "Write the wires of the timer as SPEF",
            CommandKind::Mutation,
            Stability::Experimental,
            KNOBS_NO_MODEL,
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Writes the wires of the timer as SPEF to `path`. A net with a stored network (`route.extract`, `io.read_spef`) in the first RC corner of the design is written from it: its nodes, resistors (a loop of resistors included) and capacitances to ground. Every other net that has a wire model is written with the estimate the timer uses: with `timing.wire = table` the network of the global route, where the table has one for the net, and else its Steiner tree and the unit RC, also for `timing.wire = none` (a SPEF file holds wires). A stored network that the timer cannot use (`TIM0423`) is written as it is stored, although the timer times that net with the estimate (`APP1437` gives their number). The output counts the nets of each source (`stored`, `estimated`, and in `routed` those of `estimated` from the global route) and those of `stored` that the timer has a wire for but times with the estimate (`unusable`); a net that is not timed is not in `unusable`.\n\n\
            Every pin of a net is a node, every Steiner point an internal node `<net>:<n>`, every tree edge one resistor, and the wire capacitance of an edge is split equally between its two nodes. With the resistance per segment of the layers (no `wire.signal_r_kohm_per_um`) a resistor holds the wire of its tree edge and the via stacks on it (a bend, a branch off a wire of the other direction), the driver has one more resistor, the stack from the pin to its wires, and each sink one more, the stack down to the pin, from an internal node at the place of the pin in the tree (numbered after the Steiner points) to the pin. A sink stub (`wire.signal_c_sink_ff`) is on that last resistor, its capacitance split the same way. Pin capacitances are not written: a reader takes them from the library. Nets of the clock network, which the timer keeps ideal, and nets without a driver or without a sink are not written from the estimate; a stored network is written for every net that has one. A port of a stored net that no single node without a pin stands for (the timer reads a port the same way) is in `*CONN` and names no node; `ports_without_node` counts them. Capacitances are in fF, resistances in kOhm, and every number is the exact value the timer uses. A net that is a bus bit is written as its bus name, brackets escaped, followed by the bit.\n\n\
            The output gives the counts and the unit RC of each direction (the value of the layers or the explicit value; with a kit table of the wire capacitance by net length, `wire.signal_c_table`, each signal net has the capacitance of the table at its own length, which its capacitors carry; the resistance given is the rate per um of the layer of each direction, without the via stacks; with `wire.signal_c_slope_ff` each signal net has the rise of the capacitance with the wire density over the box of its pins, which its capacitors carry, while the unit RC given is the rate without it), and so do the metrics `io.spef.nets`, `io.spef.stored`, `io.spef.estimated`, `io.spef.routed`, `io.spef.resistors`, `io.spef.capacitors`, `io.spef.r_kohm_per_um.horizontal|vertical` and `io.spef.c_ff_per_um.horizontal|vertical`.\n\n\
            The design must have constraints (the clock network, whose nets have no wires, comes from them) and be placed; a pin without a location is `TIM0401`. The command changes nothing in the design and provides the fact `parasitics`; any later move invalidates it.",
        )
        .with_examples(const { &[
            Example::script(
                "Write the wires of a placed design",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_sdc -files crates/sc-app/help/data/flat.sdc -label constraints
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
place.global -init center -label global
place.legalize -scope all -label legalize
io.write_spef -path out/help/flat.spef -label spef
",
            ),
        ]})
        .with_see_also(&["timing.report", "place.legalize"])
        .with_diagnostics(&["TIM0401", "TIM0403", "TIM0408", "TIM0805", "SPF0001", "SPF0002", "SPF0003", "SPF0004", "SPF0005", "SPF0006", "APP1437", "IO0002"])
        .with_outputs(&["path"])
        .with_summary(&["io.spef.nets", "io.spef.capacitors"])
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

    #[allow(
        clippy::too_many_lines,
        reason = "build the timer, make both kinds of net, count, write: one sequence"
    )]
    fn run(&self, ctx: &mut Ctx, p: WriteSpefParams) -> Result<SpefWritten, Diagnostic> {
        ctx.env.backend("sta", &[Backend::Cpu])?;
        let given = TimingKnobs::from_values(&ctx.env.knobs)?;
        let knobs = TimingKnobs {
            wire: sc_timing::knobs::wired(&given.wire).to_owned(),
            ..given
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
        let at = sc_db::DesignPlacement::new(&snap);
        let routed = t.route_networks(&at)?;
        let rec = records(&t, &at, &routed)?;
        let mut ports: BTreeMap<String, SpefDir> = BTreeMap::new();
        let mut nets: Vec<(NetId, SpefNet)> = Vec::with_capacity(rec.estimated.len());
        let (mut resistors, mut capacitors) = (0_u64, 0_u64);
        let estimated = (rec.estimated.len() + routed.len()) as u64;
        for e in rec.estimated {
            ports.extend(e.ports);
            resistors += e.net.res.len() as u64;
            capacitors += e.net.caps.len() as u64;
            nets.push((e.key, e.net));
        }
        // The stored networks the timer uses (and those it does not time), and the networks of the
        // global route.
        let mut used: Vec<(NetId, &sc_db::RcNet)> = stored
            .into_iter()
            .flat_map(|s| s.iter().map(|(n, rc)| (n, &**rc)))
            .collect();
        let stored_nets = used.len() as u64;
        used.extend(routed.iter().map(|(n, rc)| (key_of(t.graph(), *n), &**rc)));
        used.sort_by_key(|(n, _)| *n);
        let mut ports_without_node = 0_u64;
        if !used.is_empty() {
            // Ports and pins of each net from the design, one task per net.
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
            let made = try_map_costed(
                &used,
                |(_, rc)| (rc.nodes.len() + rc.res.len()) as u64,
                |_, &(net, rc)| {
                    let on_net = port_nets.get(&net.raw()).map_or(&[][..], Vec::as_slice);
                    Ok(crate::spef_net(d, net, rc, on_net, pins.row(net.index())))
                },
            )?;
            for (&(net, _), w) in used.iter().zip(made) {
                ports.extend(w.ports);
                ports_without_node += w.ports_without_node;
                resistors += w.net.res.len() as u64;
                capacitors += w.net.caps.len() as u64;
                nets.push((net, w.net));
            }
            nets.sort_by_key(|(n, _)| *n);
        }
        let unusable = rec.unusable.len() as u64;
        if unusable > 0 {
            ctx.env.emit(Diagnostic::new(
                SPEF_WRITE_UNUSABLE,
                format!(
                    "{unusable} nets have a stored network that the timer cannot use (TIM0423); \
                     the file has their stored network and the timer times them with the estimate"
                ),
            ));
        }
        let mut out = SpefWritten {
            path: String::new(),
            nets: nets.len() as u64,
            stored: stored_nets,
            estimated,
            routed: routed.len() as u64,
            unusable,
            ports_without_node,
            resistors,
            capacitors,
            horizontal: rec.unit.0,
            vertical: rec.unit.1,
        };
        let nets: Vec<SpefNet> = nets.into_iter().map(|(_, n)| n).collect();
        let text = write_spef_string(
            &SpefHeader {
                design,
                name_map: false,
                ports: ports.into_iter().collect(),
            },
            &nets,
        )?;
        std::fs::write(&p.path, text).map_err(|e| {
            Diagnostic::new(sc_format::IO0002, format!("cannot write {}: {e}", p.path))
        })?;
        #[allow(clippy::cast_precision_loss, reason = "a count for reporting")]
        for (name, v) in [
            ("io.spef.nets", out.nets as f64),
            ("io.spef.stored", out.stored as f64),
            ("io.spef.estimated", out.estimated as f64),
            ("io.spef.routed", out.routed as f64),
            ("io.spef.resistors", out.resistors as f64),
            ("io.spef.capacitors", out.capacitors as f64),
            (
                "io.spef.r_kohm_per_um.horizontal",
                out.horizontal.r_kohm_per_um,
            ),
            ("io.spef.c_ff_per_um.horizontal", out.horizontal.c_ff_per_um),
            ("io.spef.r_kohm_per_um.vertical", out.vertical.r_kohm_per_um),
            ("io.spef.c_ff_per_um.vertical", out.vertical.c_ff_per_um),
        ] {
            ctx.env.events.metric(None, name, v);
        }
        out.path = p.path;
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::{INVARIANT, split_pin};

    #[test]
    fn split_pin_handles_flat_generate_path_and_rejects_malformed() {
        let (inst, pin) = split_pin("g[0].u/x/A").unwrap();
        assert_eq!(inst.as_flat(), "g[0].u/x");
        assert_eq!(pin, "A");

        for bad in ["A", "/A", "a/", "a//A"] {
            let err = split_pin(bad).unwrap_err();
            assert_eq!(err.code(), INVARIANT, "{bad}: {err:?}");
        }
    }
}
