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
use sc_io::IO0002;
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

/// The metal number of each library layer: the routing layers numbered from the top down to
/// the number of metals of the rules, so that the top routing layer is the top metal. A
/// routing layer below the lowest metal of the rules has no number (`EXT0101` when a wire is
/// on it).
fn metals_of(libs: &sc_db::LibSet, rules: &Rules) -> Vec<Option<u8>> {
    let layers = libs.layers();
    let routing: Vec<usize> = layers
        .iter()
        .enumerate()
        .filter(|(_, l)| l.kind == LayerKind::Routing)
        .map(|(i, _)| i)
        .collect();
    let top = rules
        .tables
        .iter()
        .map(|t| usize::from(t.metal))
        .max()
        .unwrap_or(0);
    let excess = routing.len().saturating_sub(top);
    let mut out = vec![None; layers.len()];
    for (k, &i) in routing.iter().enumerate().skip(excess) {
        out[i] = u8::try_from(k - excess + 1).ok();
    }
    out
}

struct ExtractCmd;

impl Command<Ctx> for ExtractCmd {
    type Params = ExtractParams;
    type Output = Extracted;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.extract",
            "Extract the RC networks of the routed nets",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["rules"],
        )
        .with_description(
            "Extracts an RC network for every routed net from the route segments, the vias and the pins, and stores the networks in the database for an RC corner. The timer reads a stored network before its estimate, whatever `timing.wire` says, and `timing.write_spef` writes it.\n\n\
            The resistance of a wire piece comes from the library (`r_kohm_per_um` of the layer, scaled by the default width over the width of the wire) and of a via from its library resistance. The capacitance of a wire piece comes from the pattern tables of the rules file for its metal, width, spacing and the metals around it. Coupling capacitance is added to the capacitance to ground, so a network has no coupling capacitors. The routing layers are numbered from the top: the top routing layer is the top metal of the rules, and a routing layer below the lowest metal of the rules has no tables (`EXT0101`).\n\n\
            Power and ground nets are not extracted (`EXT0112`). A pin that touches no wire of its net (`EXT0109`) or a net whose shapes are in more than one piece (`EXT0110`) is reported. The networks are in net order and the same at any thread count. A later move of a pin of a net, or a change of its wires, drops its network.\n\n\
            `rc_corner` defaults to the RC corner of the first corner of the design.",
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
        .with_see_also(&["route.detailed", "io.read_spef", "timing.write_spef"])
        .with_diagnostics(&[
            "EXT0001", "EXT0002", "EXT0101", "EXT0102", "EXT0103", "EXT0104", "EXT0105",
            "EXT0106", "EXT0107", "EXT0108", "EXT0109", "EXT0110", "EXT0111", "EXT0112",
            "EXT0113", "DB0221", "DB0222", "IO0002",
        ])
        .with_plain_strings(&["rc_corner"])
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
        let metals = metals_of(libs, &rules);
        let metal_of = |l: LayerId| metals.get(l.index()).copied().flatten();
        let (nets, diags) = sc_extract::extract(&snap, &rules, &metal_of, &ctx.env.job)?;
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
