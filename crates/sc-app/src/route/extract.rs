//! `route.extract`: the RC networks of the routed nets, stored for an RC corner.
//!
//! The command reads an `OpenRCX` rules file or an interconnect model file, extracts the networks of the routed nets with
//! `sc-extract` and stores them in the database (`Txn::set_parasitics`), where the timer reads
//! them before its estimate. The work is `sc_extract::extract`, parallel per net; this command
//! only reads the file, maps the layers and stores the result.

use std::collections::BTreeMap;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_core::id::LayerId;
use craft_db::library::RcModel;
use craft_db::library::model::LayerKind;
use craft_format::IO0002;
use craft_kernel::Ctx;
use sc_rcx_rules::Rules;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use craft_kernel::fail;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(ExtractCmd));
}

/// The parameters of `route.extract`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExtractParams {
    /// An `OpenRCX` rules file (`rcx_patterns.rules`) that is used instead of the tables of the
    /// library. Default: the tables of the loaded library (`rcx_rules` of `lib.build`);
    /// without them the call is `APP1481`.
    pub rules: Option<String>,
    /// The RC corner to store the networks for. Default: the RC corner of the first corner of
    /// the design.
    pub rc_corner: Option<String>,
    /// A file to write the capacitance of each extracted net by term to, as tab-separated
    /// text: the net name, then fringe and coupling in fF for the groups `over0`, `overn`,
    /// `under`, `ou` (the table groups `OVER 0`, `OVER n`, `UNDER n`, `OVER n UNDER m`), the
    /// fringe of `diag` (`DIAGUNDER`). For the comparison with the reference
    /// extraction. Only with the tables. Default: not written.
    pub terms: Option<String>,
    /// A interconnect model file to take the resistance and capacitance from in
    /// place of the tables. Needs `model_corner` and `temp_c`. Default: the tables.
    pub model: Option<String>,
    /// The corner of `model`, by its name in the file. Always needed with `model`.
    pub model_corner: Option<String>,
    /// The temperature of the resistance in degrees Celsius. Only with `model`.
    pub temp_c: Option<f64>,
    /// The routing layers whose name in the model file is another one, each as `layer=name`;
    /// `layer=` with no name leaves the layer out, so its wires have no capacitance and count as
    /// not covered. Only with `model`. Default: every routing layer has its own name in the file.
    pub layer_map: Option<Vec<String>>,
    /// A file to write one line per extracted net to, as tab-separated text: the net, its
    /// capacitance to ground, its coupling to other nets and the sum of both in fF, and the sum
    /// of its resistors in kOhm. Only with `model`. Default: not written.
    pub nets: Option<String>,
    /// A file to write the coupling of each pair of nets to, as tab-separated text: the two nets
    /// and the capacitance in fF. Only with `model`. Default: not written.
    pub coupling: Option<String>,
    /// A SPEF file to write the networks to with their coupling capacitors, which the database
    /// does not store. Coupling to supply nets is capacitance to ground in it. Only with
    /// `model`. Default: not written.
    pub spef: Option<String>,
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
    /// The sum of the capacitances to ground of all networks in fF, coupling added to ground.
    pub ground_ff: f64,
    /// What only an interconnect model gives; absent with the tables.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSums>,
}

/// The sums over the extracted nets that an interconnect model gives.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ModelSums {
    /// The part of `ground_ff` that is coupling to other nets, as each net sees it, in fF.
    pub coupling_ff: f64,
    /// The length of the wires in um.
    pub length_um: f64,
    /// The length without a capacitance in um.
    pub no_cap_um: f64,
    /// The length whose resistance is that of the library in um.
    pub no_res_um: f64,
    /// The number of nets whose total capacitance is too small, because a piece of wire, an end or a cut of them has no
    /// value in the model and counts as 0. Do not use their totals.
    pub too_small_nets: u64,
    /// The number of ends of wires that add no capacitance.
    pub no_cap_ends: u64,
    /// The number of ends of wires that are taken as if nothing were ahead of them.
    pub no_ahead_ends: u64,
    /// The number of ends of neighbours that act only as far as they are drawn.
    pub no_past_ends: u64,
    /// The number of ends of metal that are taken as drawn, because the model has no number for how much longer they are. The
    /// rest of their capacitance is there.
    pub no_length_ends: u64,
    /// The number of vias whose cuts add no capacitance.
    pub no_cap_cuts: u64,
    /// The number of vias whose cuts have the capacitance for a pin of another length.
    pub other_pin_cuts: u64,
    /// The layers with wires whose next layer has metal of a size that the model does not have, so that the nearest one
    /// counts.
    pub nearest_size: Vec<NearestSize>,
}

/// The length of the wires of a layer with metal of a size on the next layer that the model does not have.
#[derive(Debug, Serialize, JsonSchema)]
pub struct NearestSize {
    /// The layer of the wires.
    pub layer: String,
    /// The length with such metal below in um.
    pub below_um: f64,
    /// The length with such metal above in um.
    pub above_um: f64,
}

/// The networks to store, the diagnostics and the sums of a model.
type Made = (
    Vec<(craft_core::id::NetId, craft_db::RcNet)>,
    Vec<Diagnostic>,
    Option<ModelSums>,
);

fn write_file(path: &str, text: &str) -> Result<(), Diagnostic> {
    std::fs::write(path, text)
        .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))
}

/// The model of the wires for an RC corner: that of the library of the corners that read its
/// parasitics, or of the library of the design when no corner names it.
///
/// # Errors
/// `APP1494` when the libraries of these corners have not the same one.
pub(super) fn library_model<'a>(
    design: &'a craft_db::Design,
    rc_corner: &str,
) -> Result<Option<&'a RcModel>, Diagnostic> {
    let of: Vec<_> = design
        .corners
        .iter()
        .filter(|c| c.rc == rc_corner)
        .collect();
    let Some(first) = of.first() else {
        return Ok(design.libs.as_deref().and_then(craft_db::LibSet::rc_model));
    };
    let model = first.libs.rc_model();
    if let Some(other) = of.iter().find(|c| c.libs.rc_model() != model) {
        return Err(Diagnostic::new(
            crate::codes::EXTRACT_TWO_MODELS,
            format!(
                "the corners `{}` and `{}` read the parasitics of the RC corner `{rc_corner}`, and the models of the wires in their libraries differ",
                first.name, other.name
            ),
        ));
    }
    Ok(model)
}

/// The library set of the corners that read the parasitics of an RC corner, or of the design when no corner names
/// it.
fn library_of<'a>(design: &'a craft_db::Design, rc_corner: &str) -> Option<&'a craft_db::LibSet> {
    let of = design.corners.iter().find(|c| c.rc == rc_corner);
    of.map(|c| &*c.libs).or(design.libs.as_deref())
}

/// Checks that no parameter of `given` is set beside the model of the library.
///
/// # Errors
/// `APP1493` with the names of the parameters.
pub(super) fn only_the_library(given: &[(&str, bool)]) -> Result<(), Diagnostic> {
    let given: Vec<&str> = given.iter().filter(|g| g.1).map(|g| g.0).collect();
    if given.is_empty() {
        return Ok(());
    }
    Err(Diagnostic::new(
        crate::codes::EXTRACT_MODEL_IN_LIBRARY,
        format!(
            "the library has a model of its wires, the one source of their resistance and capacitance, so these parameters are refused: {}",
            given.join(", ")
        ),
    ))
}

/// Checks that the parameters fit the source: the model of the library when it has one, the tables
/// or a model file.
///
/// # Errors
/// `APP1493` for a source beside the model of the library, `APP1489` for a parameter of the other
/// source, `APP1490` for a model file without a temperature, `APP1492` for one without a corner.
fn check_source(p: &ExtractParams, in_library: bool) -> Result<(), Diagnostic> {
    if in_library {
        return only_the_library(&[
            ("rules", p.rules.is_some()),
            ("terms", p.terms.is_some()),
            ("model", p.model.is_some()),
            ("model_corner", p.model_corner.is_some()),
            ("temp_c", p.temp_c.is_some()),
            ("layer_map", p.layer_map.is_some()),
        ]);
    }
    let of_tables = [("rules", p.rules.is_some()), ("terms", p.terms.is_some())];
    let of_model = [
        ("model_corner", p.model_corner.is_some()),
        ("temp_c", p.temp_c.is_some()),
        ("layer_map", p.layer_map.is_some()),
        ("nets", p.nets.is_some()),
        ("coupling", p.coupling.is_some()),
        ("spef", p.spef.is_some()),
    ];
    let (other, what) = if p.model.is_some() {
        (&of_tables[..], "`model` takes the place of the tables")
    } else {
        (&of_model[..], "there is no `model`")
    };
    let wrong: Vec<&str> = other.iter().filter(|o| o.1).map(|o| o.0).collect();
    if !wrong.is_empty() {
        return Err(Diagnostic::new(
            crate::codes::EXTRACT_OTHER_SOURCE,
            format!(
                "{what}, so these parameters have no meaning: {}",
                wrong.join(", ")
            ),
        ));
    }
    if p.model.is_some() && p.model_corner.is_none() {
        return Err(Diagnostic::new(
            crate::codes::EXTRACT_NO_CORNER,
            "a model file has the corners of a technology by name: give `model_corner`",
        ));
    }
    if p.model.is_some() && !p.temp_c.is_some_and(f64::is_finite) {
        return Err(Diagnostic::new(
            crate::codes::EXTRACT_NO_TEMPERATURE,
            "a model file gives the resistance at a temperature: give `temp_c`",
        ));
    }
    Ok(())
}

/// The metal number of each library layer and the names of the metals in the model file, from metal
/// 1. A layer that `map` leaves out has no number.
///
/// # Errors
/// `APP1491` for an entry that is not `layer=name`, names no routing layer or names one twice.
fn model_layers(
    layers: &[(&str, bool)],
    map: &[String],
) -> Result<(Vec<Option<u8>>, Vec<String>), Diagnostic> {
    let bad = |entry: &str, why: &str| {
        Err(Diagnostic::new(
            crate::codes::EXTRACT_LAYER_MAP,
            format!("the entry `{entry}` of `layer_map` {why}"),
        ))
    };
    let mut names: BTreeMap<&str, &str> = BTreeMap::new();
    for entry in map {
        let Some((layer, name)) = entry.split_once('=') else {
            return bad(entry, "is not `layer=name`");
        };
        if !layers.iter().any(|l| l.1 && l.0 == layer) {
            return bad(entry, "names no routing layer of the library");
        }
        if names.insert(layer, name).is_some() {
            return bad(entry, "names a layer that another entry has");
        }
    }
    let mut metals = Vec::new();
    let numbers = layers
        .iter()
        .map(|&(layer, routing)| {
            let name = names.get(layer).copied().unwrap_or(layer);
            if !routing || name.is_empty() {
                return None;
            }
            metals.push(name.to_owned());
            u8::try_from(metals.len()).ok()
        })
        .collect();
    Ok((numbers, metals))
}

/// A model, the name in it of each metal from metal 1, the metal of each library layer and the
/// temperature.
struct ModelSource {
    corner: std::sync::Arc<sc_rckit::Corner>,
    names: Vec<String>,
    numbers: Vec<Option<u8>>,
    temp_c: f64,
    /// What messages call the file.
    file: String,
}

impl ModelSource {
    /// The model file `path` with the parameters of the call.
    fn of_file(libs: &craft_db::LibSet, path: &str, p: &ExtractParams) -> Result<Self, Diagnostic> {
        let bytes = std::fs::read(path)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {path}: {e}")))?;
        let corner = p.model_corner.as_deref().unwrap_or_default();
        let corner = sc_rckit::Corner::read(path, &bytes, corner, &[])?;
        drop(bytes);
        let layers: Vec<(&str, bool)> = libs
            .layers()
            .iter()
            .map(|l| (l.name.as_str(), l.kind == LayerKind::Routing))
            .collect();
        let (numbers, names) = model_layers(&layers, p.layer_map.as_deref().unwrap_or_default())?;
        Ok(Self {
            corner: corner.into(),
            names,
            numbers,
            temp_c: p.temp_c.unwrap_or(f64::NAN),
            file: path.to_owned(),
        })
    }

    /// The model of the library with the choices of its build.
    fn of_library(libs: &craft_db::LibSet, rc: &RcModel) -> Self {
        let choices = rc.choices();
        let mut in_file = choices.layers.iter();
        let mut names = Vec::new();
        let numbers = libs
            .layers()
            .iter()
            .map(|l| {
                let routing = l.kind == LayerKind::Routing;
                let name = routing.then(|| in_file.next()).flatten()?.as_ref()?;
                names.push(name.clone());
                u8::try_from(names.len()).ok()
            })
            .collect();
        Self {
            corner: std::sync::Arc::clone(rc.corner()),
            names,
            numbers,
            temp_c: choices.temp_c,
            file: "the model of the library".to_owned(),
        }
    }
}

/// The networks from a model, with the files that only a model has written.
fn from_model(
    ctx: &Ctx,
    snap: &craft_db::Snapshot,
    (source, libs): (ModelSource, Option<&craft_db::LibSet>),
    p: &ExtractParams,
) -> Result<Made, Diagnostic> {
    let names: Vec<&str> = source.names.iter().map(String::as_str).collect();
    // A file with a fault is used, and what the fault takes from it is told at each use.
    let mut diags = source.corner.notes(&source.file);
    let (model, more) = sc_extract::FileModel::new(source.corner, &names)?;
    diags.extend(more);
    let metal_of = |l: LayerId| source.numbers.get(l.index()).copied().flatten();
    // Only a SPEF file has the node of each coupling.
    let keep = if p.spef.is_some() {
        sc_extract::Keep::Nodes
    } else {
        sc_extract::Keep::Nets
    };
    let job = &ctx.env.job;
    let d = &snap.design;
    let supplies = sc_floorplan::pdn::supply::supply_pins(d)?;
    let supply = |pin: &str| {
        let of = supplies.iter().find(|s| s.pins.iter().any(|p| p == pin));
        of.map(|s| s.net)
    };
    let of = sc_extract::ModelOf {
        model: &model,
        temp_c: source.temp_c,
        libs,
    };
    let made = sc_extract::extract_model(snap, &of, &metal_of, &supply, keep, job)?;
    if let Some(path) = &p.nets {
        write_file(path, &nets_text(d, &made))?;
    }
    if let Some(path) = &p.coupling {
        write_file(path, &made.pairs_text(d)?)?;
    }
    if let Some(path) = &p.spef {
        write_spef(ctx, d, &made, path)?;
    }
    let sum = |f: fn(&sc_extract::Coverage) -> f64| made.coverage.iter().map(f).sum::<f64>();
    let sums = ModelSums {
        coupling_ff: made
            .nets
            .iter()
            .flat_map(|n| n.couplings.by_net())
            .map(|c| c.1)
            .sum(),
        length_um: sum(|c| c.length_um),
        no_cap_um: sum(|c| c.no_cap_um),
        no_res_um: sum(|c| c.no_res_um),
        too_small_nets: made.too_small,
        no_cap_ends: made.lacks.ends,
        no_ahead_ends: made.lacks.ahead,
        no_past_ends: made.lacks.neighbours,
        no_length_ends: made.lacks.lengths,
        no_cap_cuts: made.lacks.cuts,
        other_pin_cuts: made.lacks.other_pins,
        nearest_size: nearest_sizes(d, &made.coverage),
    };
    diags.extend(made.diags.iter().cloned());
    diags.extend(model.plates_note());
    Ok((made.folded(), diags, Some(sums)))
}

/// The layers with metal of a size that the model does not have.
fn nearest_sizes(d: &craft_db::Design, coverage: &[sc_extract::Coverage]) -> Vec<NearestSize> {
    let layers = d.libs.as_deref().map_or(&[][..], craft_db::LibSet::layers);
    let name = |id: craft_core::id::LayerId| layers.get(id.index()).map_or("", |l| l.name.as_str());
    let some = coverage
        .iter()
        .filter(|c| c.nearest_um.iter().any(|um| *um > 0.0));
    some.map(|c| NearestSize {
        layer: name(c.layer).to_owned(),
        below_um: c.nearest_um[0],
        above_um: c.nearest_um[1],
    })
    .collect()
}

/// One line per net: ground, coupling, both and resistance.
fn nets_text(d: &craft_db::Design, made: &sc_extract::Extraction) -> String {
    use std::fmt::Write as _;
    let mut text = String::from("net\tground_ff\tcoupling_ff\ttotal_ff\tres_kohm\n");
    for n in &made.nets {
        let ground: f64 = n.rc.gnd.iter().sum();
        let coupling: f64 = n.couplings.by_net().iter().map(|c| c.1).sum();
        let res: f64 = n.rc.res.iter().map(|r| r.2).sum();
        let _ = writeln!(
            text,
            "{}\t{ground}\t{coupling}\t{}\t{res}",
            sc_extract::net_label(d, n.net),
            ground + coupling
        );
    }
    text
}

/// Writes the networks with their coupling capacitors as SPEF, net by net: each network with its capacitors is made when it is
/// written, so the memory does not go with the size of the file.
fn write_spef(
    ctx: &Ctx,
    d: &craft_db::Design,
    made: &sc_extract::Extraction,
    path: &str,
) -> Result<(), Diagnostic> {
    let coupled = made.coupled_nets()?;
    let nodes: Vec<_> = made
        .nets
        .iter()
        .map(|n| (n.net, n.rc.nodes.as_slice()))
        .collect();
    let names = sc_cmd_io::SpefNets::new(d, &nodes)?;
    let design = d.top.map_or_else(String::new, |m| {
        ctx.db.name(*d.modules.name.get(m.raw())).to_owned()
    });
    sc_cmd_io::write_spef_nets(
        path,
        &design,
        &names,
        |i| coupled.cost(i),
        |i| coupled.net(i),
        &ctx.env.job,
    )
}

/// The networks from the pattern tables, with the terms written when `p` asks for them.
fn from_tables(
    ctx: &mut Ctx,
    snap: &craft_db::Snapshot,
    libs: &craft_db::LibSet,
    p: &ExtractParams,
) -> Result<Made, Diagnostic> {
    let mut from_file = None;
    let rules = rules_of(ctx, p.rules.as_deref(), Some(libs), &mut from_file)?;
    let metals = metals_of(libs, rules)?;
    let metal_of = |l: LayerId| metals.get(l.index()).copied().flatten();
    let ((nets, diags), terms) = sc_extract::extract_terms(snap, rules, &metal_of, &ctx.env.job)?;
    if let Some(path) = &p.terms {
        write_file(path, &terms_text(&snap.design, &terms))?;
    }
    Ok((nets, diags, None))
}

/// The metal number of each library layer: the routing layers numbered from the bottom, so
/// that the lowest routing layer is metal 1 and the top one the top metal of the rules.
///
/// # Errors
/// `APP1434` when the library has not as many routing layers as the rules have metals
/// (`LayerCount`): numbering either from the bottom or from the top would give a wire the
/// tables of another metal.
fn metals_of(libs: &craft_db::LibSet, rules: &Rules) -> Result<Vec<Option<u8>>, Diagnostic> {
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

/// The extraction tables of a call: the file `file` when given (read into `slot`), else those of
/// the library.
///
/// # Errors
/// `IO0002` for a file that cannot be read, the reader's error for one it refuses, `APP1481`
/// with neither a file nor tables in the library.
pub(super) fn rules_of<'a>(
    ctx: &mut Ctx,
    file: Option<&str>,
    libs: Option<&'a craft_db::LibSet>,
    slot: &'a mut Option<Rules>,
) -> Result<&'a Rules, Diagnostic> {
    if let Some(path) = file {
        let bytes = std::fs::read(path)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {path}: {e}")))?;
        let (rules, notes) = match sc_rcx_rules::read(&bytes, path) {
            Ok(r) => r,
            Err(d) => return Err(fail(ctx, d, "reading the OpenRCX rules")),
        };
        for n in notes {
            ctx.env.emit(n);
        }
        return Ok(&*slot.insert(rules));
    }
    libs.and_then(craft_db::LibSet::rcx_rules).ok_or_else(|| {
        Diagnostic::new(
            crate::codes::EXTRACT_NO_RULES,
            "no extraction rules: the call gives no `rules` file and the loaded library has no \
             tables (build it with the `rcx_rules` or the `rc_model` parameter of `lib.build`)",
        )
    })
}

/// The routing layer names of `layers`, for a message.
type Names = fn(&[craft_db::library::model::Layer]) -> String;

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
fn terms_text(
    design: &craft_db::Design,
    terms: &[(craft_core::id::NetId, sc_extract::Terms)],
) -> String {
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
        // With the bit of a bus, as the SPEF names it: the bits of a bus share the name, and a
        // comparison by name would keep one of them.
        let _ = write!(text, "{}", sc_extract::net_label(design, *net));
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

pub(super) struct ExtractCmd;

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
            &["rules", "model"],
        )
        .with_keeps_power_intent()
        .with_description(
            "Extracts an RC network for every routed net from the route segments, the vias and the pins, and stores the networks in the database for an RC corner. The timer reads a stored network before its estimate, whatever `timing.wire` says, and `io.write_spef` writes it.\n\n\
            The extraction tables are those of the loaded library (`rcx_rules` of `lib.build`), or the file `rules` when it is given; with neither the call is `APP1481`.\n\n\
            The resistance of a wire piece comes from the table `RESOVER 0` of the tables for its metal, per um, times the length of the wire including its extensions, and for a wire wider than the default width of its layer it is scaled by the default width over the width; a via has its library resistance. The capacitance of a wire piece comes from the pattern tables for its metal, width, spacing and the metals around it, and from the diagonal tables; a via adds none, as in OpenRCX. Coupling capacitance is added to the capacitance to ground, so a network has no coupling capacitors. The routing layers are numbered from the bottom, and the library must have as many routing layers as the rules have metals (`APP1434`).\n\n\
            Power and ground nets are not extracted (`EXT0112`). A pin that touches no wire of its net (`EXT0109`) or a net whose shapes are in more than one piece (`EXT0110`) is reported. The networks are in net order and the same at any thread count. A later move of a pin of a net, or a change of its wires, drops its network.\n\n\
            The command replaces the network of each net it extracts and leaves the other nets of the RC corner as they are, so a net that is not routed keeps the network of an earlier `route.extract` or `io.read_spef`, and the timer uses it.\n\n\
            `rc_corner` defaults to the RC corner of the first corner of the design. With `terms` the command also writes the capacitance of each net by table group (see the parameter), in net order, for the comparison with the reference extraction.\n\n\
            A library built with `rc_model` has a model of its wires, which is then the one source: the parameters that choose another one are refused (`APP1493`), and `nets`, `coupling` and `spef` are allowed. It is the model in the library of the corner that reads the RC corner.\n\n\
            With `model` the resistance and capacitance come from an interconnect model file instead, from its corner `model_corner` (`RCM0301` lists the corners when it has none of this name) at the temperature `temp_c`. A layer whose source gives no temperature coefficients has a resistance at its nominal temperature only. Such a model is asked for each piece of wire with both neighbours and the wires that cross below and above, and gives the coupling to each net. The database stores no coupling capacitors, so the stored networks have the coupling of each net added to its ground; `nets` writes ground and coupling per net, `coupling` the coupling per pair of nets, and `spef` the networks with their coupling capacitors. The routing layers are matched to the layers of the file by name (`layer_map`, `EXT0004`). A piece without an answer has no capacitance (`EXT0118`) or takes the resistance of the library (`EXT0119`, `EXT0120`), and `EXT0121` and the output give the length that is not covered.",
        )
        .with_examples(const { &[
            Example::script(
                "Extract the networks of a routed design",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def crates/sc-io/testdata/def/sky130_flat.def -label place
route.global -tile_um 6.9 -min_layer met1 -max_layer met5 -label global
route.detailed -label detailed
route.extract -rules crates/sc-rcx-rules/data/sky130hd-rcx_patterns.rules -label extract
",
            ),
        ]})
        .with_see_also(&["route.detailed", "io.read_spef", "io.write_spef"])
        .with_diagnostics(&[
            "EXT0001", "EXT0002", "EXT0101", "EXT0102", "EXT0103", "EXT0104", "EXT0105",
            "EXT0106", "EXT0107", "EXT0108", "EXT0109", "EXT0110", "EXT0111", "EXT0112",
            "EXT0113", "EXT0114", "EXT0115", "EXT0116", "EXT0117", "EXT0003", "EXT0004", "EXT0118", "EXT0119",
            "EXT0120", "EXT0121", "EXT0122", "EXT0123", "EXT0124", "EXT0125", "EXT0126", "EXT0127", "EXT0128", "EXT0129", "EXT0130", "EXT0131", "EXT0132", "EXT0133", "EXT0134", "EXT0135", "EXT0136", "EXT0137", "EXT0138", "APP1434", "APP1481", "APP1489", "APP1490",
            "APP1491", "APP1492", "APP1493", "APP1494", "RCM0101", "RCM0102", "RCM0103", "RCM0104", "RCM0105", "RCM0106", "RCM0107",
            "RCM0108", "RCM0109", "RCM0201", "RCM0202", "RCM0203", "RCM0301", "RCM0303", "RCM0304", "RCM0305", "DB0221", "DB0222", "IO0002",
        ])
        .with_plain_strings(&["rc_corner", "model_corner", "layer_map"])
        .with_outputs(&["terms", "nets", "coupling", "spef"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[Fact::Parasitics],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: ExtractParams) -> Result<Extracted, Diagnostic> {
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let rc_corner = match p.rc_corner.clone() {
            Some(c) => c,
            None => design
                .corners
                .first()
                .map(|c| c.rc.clone())
                .ok_or_else(|| {
                    Diagnostic::new(
                        craft_kernel::codes::NO_RC_CORNER,
                        "the design has no corner, so no RC corner to store the networks for",
                    )
                })?,
        };
        let libs = design.libs.as_deref().ok_or_else(|| {
            Diagnostic::new(sc_extract::codes::EXT0001, "no library set is loaded")
        })?;
        let of_library = library_model(design, &rc_corner)?;
        check_source(&p, of_library.is_some())?;
        let source = match (of_library, &p.model) {
            (Some(rc), _) => Some(ModelSource::of_library(libs, rc)),
            (None, Some(path)) => Some(ModelSource::of_file(libs, path, &p)?),
            (None, None) => None,
        };
        let (nets, diags, model) = match source {
            Some(source) => {
                let source = (source, library_of(design, &rc_corner));
                from_model(ctx, &snap, source, &p)?
            }
            None => from_tables(ctx, &snap, libs, &p)?,
        };
        for d in diags
            .into_iter()
            .chain(of_library.and_then(RcModel::nominal_note))
        {
            ctx.env.emit(d);
        }
        let out = Extracted {
            rc_corner: rc_corner.clone(),
            nets: nets.len() as u64,
            nodes: nets.iter().map(|(_, n)| n.nodes.len() as u64).sum(),
            resistors: nets.iter().map(|(_, n)| n.res.len() as u64).sum(),
            ground_ff: nets.iter().flat_map(|(_, n)| n.gnd.iter()).sum(),
            model,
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

    /// Breaks when the extraction gets a code that the reference of the command does not name.
    #[test]
    fn the_command_names_every_code_of_the_extraction() {
        let named = ExtractCmd.meta().diagnostics;
        let codes = sc_extract::CODES.iter().map(|c| c.code.as_str());
        let missing: Vec<&str> = codes.filter(|c| !named.contains(c)).collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn the_bits_of_a_bus_are_written_with_their_bit() {
        let mut db = craft_db::Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let a = t
            .add_net_bit(craft_db::ROOT_SCOPE, "addr", Some(3), top)
            .unwrap();
        let b = t
            .add_net_bit(craft_db::ROOT_SCOPE, "addr", Some(4), top)
            .unwrap();
        let c = t.add_net(craft_db::ROOT_SCOPE, "clk", top).unwrap();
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

    /// Breaks when a layer is matched by its place, a left out layer keeps a number, or a wrong
    /// entry is taken.
    #[test]
    fn model_layers_go_by_name() {
        let layers = [("m1", true), ("v1", false), ("m2", true), ("m3", true)];
        let map = |m: &[&str]| {
            let m: Vec<String> = m.iter().map(|&s| s.to_owned()).collect();
            model_layers(&layers, &m)
        };
        let (numbers, names) = map(&[]).unwrap();
        assert_eq!(numbers, [Some(1), None, Some(2), Some(3)]);
        assert_eq!(names, ["m1", "m2", "m3"]);
        let (numbers, names) = map(&["m3=top", "m1="]).unwrap();
        assert_eq!(numbers, [None, None, Some(1), Some(2)]);
        assert_eq!(names, ["m2", "top"]);
        for (entry, why) in [
            (&["m1"][..], "is not `layer=name`"),
            (&["v1=x"], "names no routing layer"),
            (&["m1=a", "m1=b"], "that another entry has"),
        ] {
            let e = map(entry).unwrap_err();
            assert_eq!(e.code().as_str(), "APP1491");
            assert!(e.message.contains(why), "{}", e.message);
        }
    }

    /// Breaks when a parameter without meaning is dropped without a word.
    #[test]
    fn parameters_fit_the_source() {
        let some = || Some("x".to_owned());
        let model = || ExtractParams {
            model: some(),
            model_corner: Some("tt".to_owned()),
            temp_c: Some(25.0),
            ..ExtractParams::default()
        };
        assert!(check_source(&model(), false).is_ok());
        assert!(check_source(&ExtractParams::default(), false).is_ok());
        let e = check_source(
            &ExtractParams {
                terms: some(),
                rules: some(),
                ..model()
            },
            false,
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "APP1489");
        assert!(e.message.ends_with("rules, terms"), "{}", e.message);
        let e = check_source(
            &ExtractParams {
                spef: some(),
                model_corner: Some("tt".to_owned()),
                temp_c: Some(25.0),
                ..ExtractParams::default()
            },
            false,
        )
        .unwrap_err();
        assert!(
            e.message.ends_with("model_corner, temp_c, spef"),
            "{}",
            e.message
        );
        let e = check_source(
            &ExtractParams {
                temp_c: None,
                ..model()
            },
            false,
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "APP1490");
        let no_corner = ExtractParams {
            model_corner: None,
            ..model()
        };
        let e = check_source(&no_corner, false).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1492");
    }
}
