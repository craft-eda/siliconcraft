//! `route.extract`: the RC networks of the routed nets, stored for an RC corner.
//!
//! The command reads an `OpenRCX` rules file, extracts the networks of the routed nets with
//! `sc-extract` and stores them in the database (`Txn::set_parasitics`), where the timer reads
//! them before its estimate. The work is `sc_extract::extract`, parallel per net; this command
//! only reads the file, maps the layers and stores the result.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::id::LayerId;
use sc_db::library::model::LayerKind;
use sc_format::IO0002;
use sc_kernel::Ctx;
use sc_rcx_rules::Rules;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(ExtractCmd));
}

/// The parameters of `route.extract`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExtractParams {
    /// The `OpenRCX` rules file (`rcx_patterns.rules`).
    pub rules: String,
    /// The RC corner to store the networks for. Default: the RC corner of the first corner of
    /// the design.
    pub rc_corner: Option<String>,
    /// A file to write the capacitance of each extracted net by term to, as tab-separated
    /// text: the net name, then fringe and coupling in fF for the groups `over0`, `overn`,
    /// `under`, `ou` (the table groups `OVER 0`, `OVER n`, `UNDER n`, `OVER n UNDER m`), the
    /// fringe of `diag` (`DIAGUNDER`). For the comparison with the reference
    /// extraction. Default: not written.
    pub terms: Option<String>,
}

/// The output of `route.extract`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Extracted {
    /// The RC corner the networks are stored for.
    pub rc_corner: String,
    /// The number of networks stored.
    pub nets: u64,
    /// The number of nodes of all networks.
    pub nodes: u64,
    /// The number of resistors of all networks.
    pub resistors: u64,
    /// The sum of the capacitances to ground of all networks in fF.
    pub ground_ff: f64,
}

/// The metal number of each library layer: the routing layers numbered from the bottom, so
/// that the lowest routing layer is metal 1 and the top one the top metal of the rules.
///
/// # Errors
/// `APP1434` when the library has not as many routing layers as the rules have metals
/// (`LayerCount`): numbering either from the bottom or from the top would give a wire the
/// tables of another metal.
fn metals_of(libs: &sc_db::LibSet, rules: &Rules) -> Result<Vec<Option<u8>>, Diagnostic> {
    let layers = libs.layers();
    let kinds: Vec<bool> = layers
        .iter()
        .map(|l| l.kind == LayerKind::Routing)
        .collect();
    number_layers(&kinds, rules).map_err(|(n, names)| {
        Diagnostic::new(
            crate::codes::EXTRACT_LAYER_COUNT,
            format!(
                "the library has {n} routing layers ({}) and the rules have {} metals",
                names(layers),
                rules.layer_count
            ),
        )
    })
}

/// The routing layer names of `layers`, for a message.
type Names = fn(&[sc_db::library::model::Layer]) -> String;

/// [`metals_of`] on the flags "is a routing layer" of the layers in order; the error has the
/// number of routing layers and the function that names them.
fn number_layers(routing: &[bool], rules: &Rules) -> Result<Vec<Option<u8>>, (usize, Names)> {
    let n = routing.iter().filter(|&&r| r).count();
    if n != usize::from(rules.layer_count) {
        let names: Names = |layers| {
            layers
                .iter()
                .filter(|l| l.kind == LayerKind::Routing)
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        return Err((n, names));
    }
    let mut next = 0_u8;
    Ok(routing
        .iter()
        .map(|&r| {
            r.then(|| {
                next += 1;
                next
            })
        })
        .collect())
}

/// The terms of the nets as tab-separated text: a header, then one line per net.
fn terms_text(design: &sc_db::Design, terms: &[(sc_core::id::NetId, sc_extract::Terms)]) -> String {
    use std::fmt::Write as _;
    let mut text = String::from("net");
    for g in sc_extract::Group::ALL {
        let name = g.name();
        if g == sc_extract::Group::Diag {
            let _ = write!(text, "\t{name}_fr");
        } else {
            let _ = write!(text, "\t{name}_fr\t{name}_cc");
        }
    }
    text.push('\n');
    for (net, t) in terms {
        let name = design.names.get(design.nets.name.get(net.raw()).raw());
        // A bus bit is its bus name and its bit, as the SPEF names it: the bits of a bus share
        // the name, and a comparison by name would keep one of them.
        let _ = write!(text, "{name}");
        if let Some(bit) = design.nets.bit_of(*net) {
            let _ = write!(text, "[{bit}]");
        }
        for (i, g) in sc_extract::Group::ALL.iter().enumerate() {
            let _ = write!(text, "\t{}", t.fringe[i]);
            if *g != sc_extract::Group::Diag {
                let _ = write!(text, "\t{}", t.coupling[i]);
            }
        }
        text.push('\n');
    }
    text
}

struct ExtractCmd;

impl Command<Ctx> for ExtractCmd {
    type Params = ExtractParams;
    type Output = Extracted;

    /// Keeps the power intent: it stores RC networks on existing nets; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.extract",
            "Extract the RC networks of the routed nets",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["rules"],
        )
        .with_keeps_power_intent()
        .with_description(
            "Extracts an RC network for every routed net from the route segments, the vias and the pins, and stores the networks in the database for an RC corner. The timer reads a stored network before its estimate, whatever `timing.wire` says, and `io.write_spef` writes it.\n\n\
            The resistance of a wire piece comes from the table `RESOVER 0` of the rules file for its metal, per um, times the length of the wire including its extensions, and for a wire wider than the default width of its layer it is scaled by the default width over the width; a via has its library resistance. The capacitance of a wire piece comes from the pattern tables of the rules file for its metal, width, spacing and the metals around it, and from the diagonal tables; a via adds none, as in OpenRCX. Coupling capacitance is added to the capacitance to ground, so a network has no coupling capacitors. The routing layers are numbered from the bottom, and the library must have as many routing layers as the rules have metals (`APP1434`).\n\n\
            Power and ground nets are not extracted (`EXT0112`). A pin that touches no wire of its net (`EXT0109`) or a net whose shapes are in more than one piece (`EXT0110`) is reported. The networks are in net order and the same at any thread count. A later move of a pin of a net, or a change of its wires, drops its network.\n\n\
            The command replaces the network of each net it extracts and leaves the other nets of the RC corner as they are, so a net that is not routed keeps the network of an earlier `route.extract` or `io.read_spef`, and the timer uses it.\n\n\
            `rc_corner` defaults to the RC corner of the first corner of the design. With `terms` the command also writes the capacitance of each net by table group (see the parameter), in net order, for the comparison with the reference extraction.",
        )
        .with_examples(const { &[
            Example::flow(
                "Extract the networks of a routed design",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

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
"#,
            ),
        ]})
        .with_see_also(&["route.detailed", "io.read_spef", "io.write_spef"])
        .with_diagnostics(&[
            "EXT0001", "EXT0002", "EXT0101", "EXT0102", "EXT0103", "EXT0104", "EXT0105",
            "EXT0106", "EXT0107", "EXT0108", "EXT0109", "EXT0110", "EXT0111", "EXT0112",
            "EXT0113", "EXT0114", "EXT0115", "EXT0116", "APP1434", "DB0221", "DB0222", "IO0002",
        ])
        .with_plain_strings(&["rc_corner"])
        .with_outputs(&["terms"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[Fact::Parasitics],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: ExtractParams) -> Result<Extracted, Diagnostic> {
        let bytes = std::fs::read(&p.rules)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {}: {e}", p.rules)))?;
        let (rules, notes) = match sc_rcx_rules::read(&bytes, &p.rules) {
            Ok(r) => r,
            Err(d) => return Err(fail(ctx, d, "reading the OpenRCX rules")),
        };
        for n in notes {
            ctx.env.emit(n);
        }
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let rc_corner = match p.rc_corner {
            Some(c) => c,
            None => design
                .corners
                .first()
                .map(|c| c.rc.clone())
                .ok_or_else(|| {
                    Diagnostic::new(
                        crate::codes::NO_RC_CORNER,
                        "the design has no corner, so no RC corner to store the networks for",
                    )
                })?,
        };
        let libs = design.libs.as_ref().ok_or_else(|| {
            Diagnostic::new(sc_extract::codes::EXT0001, "no library set is loaded")
        })?;
        let metals = metals_of(libs, &rules)?;
        let metal_of = |l: LayerId| metals.get(l.index()).copied().flatten();
        let ((nets, diags), terms) =
            sc_extract::extract_terms(&snap, &rules, &metal_of, &ctx.env.job)?;
        if let Some(path) = &p.terms {
            let text = terms_text(design, &terms);
            std::fs::write(path, text)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
        }
        for d in diags {
            ctx.env.emit(d);
        }
        let out = Extracted {
            rc_corner: rc_corner.clone(),
            nets: nets.len() as u64,
            nodes: nets.iter().map(|(_, n)| n.nodes.len() as u64).sum(),
            resistors: nets.iter().map(|(_, n)| n.res.len() as u64).sum(),
            ground_ff: nets.iter().flat_map(|(_, n)| n.gnd.iter()).sum(),
        };
        let mut t = ctx.db.begin();
        match t.set_parasitics(&rc_corner, nets) {
            Ok(()) => {
                let _ = t.commit("route.extract");
                Ok(out)
            }
            Err(e) => {
                drop(t);
                Err(e.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(count: u8) -> Rules {
        Rules::from_tables(
            count,
            false,
            sc_rcx_rules::SectionCounts::default(),
            Vec::new(),
        )
    }

    #[test]
    fn the_bits_of_a_bus_are_written_with_their_bit() {
        let mut db = sc_db::Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let a = t.add_net_bit("addr", Some(3), top).unwrap();
        let b = t.add_net_bit("addr", Some(4), top).unwrap();
        let c = t.add_net("clk", top).unwrap();
        let _ = t.commit("nets");
        let snap = db.snapshot();
        let mut one = sc_extract::Terms::default();
        one.fringe[0] = 1.5;
        let text = terms_text(&snap.design, &[(a, one), (b, one), (c, one)]);
        let names: Vec<&str> = text
            .lines()
            .skip(1)
            .map(|l| l.split('\t').next().unwrap())
            .collect();
        assert_eq!(names, ["addr[3]", "addr[4]", "clk"], "{text}");
    }

    #[test]
    fn routing_layers_are_numbered_from_the_bottom_when_the_counts_agree() {
        // li1, mcon, met1, via, met2: cut layers get no number.
        let flags = [true, false, true, false, true];
        let m = number_layers(&flags, &rules(3)).unwrap();
        assert_eq!(m, [Some(1), None, Some(2), None, Some(3)]);
    }

    #[test]
    fn fewer_and_more_routing_layers_than_metals_are_refused_with_both_counts() {
        let flags = [true, false, true, false, true];
        for count in [4, 2] {
            let (n, _) = number_layers(&flags, &rules(count)).unwrap_err();
            assert_eq!(n, 3);
        }
    }
}
