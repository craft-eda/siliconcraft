//! `lib.build`: builds the `.sclib` of a library from Liberty and LEF files.

use std::path::{Path, PathBuf};

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_db::checkpoint::hash::blake3_text;
use craft_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, build_files_multi};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<Ctx>, tool_version: &str) {
    reg.add(Box::new(LibBuildCmd {
        tool_version: tool_version.to_owned(),
    }));
}

/// The parameters of `lib.build`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LibBuildParams {
    /// The Liberty file. Without one the library is built from the LEF files alone (note
    /// `LB0173`): it has the layers, vias, sites and the geometry of the cells, and no delay,
    /// power or function.
    #[serde(default)]
    pub liberty: Option<String>,
    /// Further Liberty files of the same corner, built into the same library after `liberty`
    /// (a kit that ships its cells in several files). They must have the units and thresholds
    /// of `liberty`.
    #[serde(default)]
    pub extra_liberty: Vec<String>,
    /// The Vt class of each Liberty file, a label such as `R`, `L` or `SL`: none, or one for each
    /// file in the order `liberty`, then `extra_liberty` (`LB0158` otherwise). The cells of a
    /// file are stored with its label (`Master::vt_class`). For a kit whose cell LEF files have
    /// no implant layers; where they have them the labels must agree with them (`LB0159`). The
    /// label is a name: the order of the classes is read from the cell data, never from it.
    #[serde(default)]
    pub vt_classes: Vec<String>,
    /// The technology LEF file.
    pub tech_lef: String,
    /// The cell LEF files.
    pub cell_lefs: Vec<String>,
    /// Wire resistance and capacitance of routing layers, for a technology LEF that has none
    /// (the ASAP7 LEF). A layer that has values in the LEF too takes these (note `LB0076`);
    /// a layer the LEF lacks is `LB0075`. They are stored in the library and covered by its
    /// input hash, so one library (one corner) has one set.
    #[serde(default)]
    pub layer_rc: Vec<LayerRcParam>,
    /// Via resistance of cut layers.
    #[serde(default)]
    pub via_rc: Vec<ViaRcParam>,
    /// The extraction pattern tables of the technology (an `OpenRCX` rules file,
    /// `rcx_patterns.rules`): the RC technology data of the kit. They are stored in the library
    /// and covered by its input hash, and `route.extract` and the steps after it read them from
    /// the library. The routing layers of the technology LEF must be as many as the metals of the
    /// file (`LB0175`). Default: none; the library then has no tables.
    #[serde(default)]
    pub rcx_rules: Option<String>,
    /// The model of the wires and vias of the kit, the one source of their resistance and
    /// capacitance. The library stores it, and the extraction, the wire estimate of the timer, the
    /// clock tree and the global router read it from there. It takes the place of the values of
    /// the technology LEF (`LB0182`) and excludes `layer_rc`, `via_rc` and `rcx_rules`
    /// (`LB0178`). Default: none.
    #[serde(default)]
    pub rc_model: Option<RcModelParam>,
    /// Where to write the `.sclib` file.
    pub out: String,
}

/// The model of the wires and vias of a library (`lib.build` `rc_model`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RcModelParam {
    /// The interconnect model file.
    pub file: String,
    /// The corner of the file that the library is for (`RCM0301` lists those it has).
    pub corner: String,
    /// The temperature of the resistance in degrees Celsius.
    pub temp_c: f64,
    /// The share of the tracks that is taken as occupied where no placement or route says more,
    /// above 0 and at most 1. An assumption of the estimate before placement, not technology data.
    pub track_fill: f64,
    /// The routing layers whose name in the file is another one, each as `layer=name`; `layer=`
    /// leaves the layer out. Default: every routing layer has its own name in the file.
    #[serde(default)]
    pub layer_map: Vec<String>,
    /// The wire layers and vias of the file, by their names there, whose resistance is taken at the
    /// nominal temperature of the file although the library is for another one, because the file has
    /// no temperature coefficients for them. The value is not a published one, and the build and every
    /// extraction say so (`RCM0303`). Default: none, and such a layer is an error (`LB0181`).
    #[serde(default)]
    pub nominal_resistance: Vec<String>,
}

/// The wire RC of one routing layer (`lib.build` `layer_rc`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LayerRcParam {
    /// The layer name in the technology LEF.
    pub layer: String,
    /// Resistance in kOhm per micron.
    pub resistance_kohm_per_um: f64,
    /// Capacitance in fF per micron.
    pub capacitance_ff_per_um: f64,
}

/// The resistance of the vias of one cut layer (`lib.build` `via_rc`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ViaRcParam {
    /// The cut layer name in the technology LEF.
    pub layer: String,
    /// Resistance of one via in kOhm.
    pub resistance_kohm: f64,
}

/// The output of `lib.build`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct LibBuilt {
    /// The identity of the library, `blake3:<hex>`.
    pub digest: String,
    /// The input hash of the build, `blake3:<hex>`. It includes the tool version.
    pub input_hash: String,
    /// The `.sclib` file that was written.
    pub out: String,
}

/// `lib.build` lives here and not in `sc-libbuild`, which cannot depend on the kernel context.
struct LibBuildCmd {
    /// The tool version, the text of the build id, of the library.
    tool_version: String,
}

impl Command<Ctx> for LibBuildCmd {
    type Params = LibBuildParams;
    type Output = LibBuilt;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "lib.build",
            "Build a compiled library from Liberty and LEF files",
            CommandKind::Query,
            Stability::Experimental,
            &["lib.fit"],
            &["liberty", "extra_liberty", "tech_lef", "cell_lefs", "rcx_rules", "rc_model.file"],
        )
        .with_description(
            "Builds a compiled library (a `.sclib` file) from a Liberty file (or several of one corner, with `extra_liberty`), a technology LEF file and the cell LEF files. A cell LEF file may define the sites its macros use. A cell whose Liberty pin names and LEF pin names differ is left out of the library, with its macro, and the build gives one warning for it. A technology LEF without layer resistance and capacitance gets them from `layer_rc` and `via_rc`; the LEF file is not changed. The extraction tables of the technology (`rcx_rules`) are stored in the library; the routing layers of the LEF must be as many as their metals (`LB0175`). With `rc_model` all wire data comes from one interconnect model file instead: the library stores it, and the layers and vias take its values for their default wires and cuts. Without a Liberty file the library is built from the LEF files alone (`LB0173`): it has the geometry that `io.read_def` and the views need, and no timing. The compiled library holds the cells, pins, timing tables, delay fits and geometry that the other commands use.\n\n\
            Run it once per library and corner, then load the result with `lib.load`. A Liberty or LEF file that is gzip-compressed (found by its first bytes, not its name) is read as the text it holds, and the library and the input hash are those of the plain file (`LB0165` for a damaged stream). The output file is deterministic: the same inputs and the same tool version give the same bytes. The result reports the digest of the library, which is its identity.\n\n\
            It writes a file and changes no design state. Notes about Liberty and LEF settings that the reader ignores go to standard error.",
        )
        .with_examples(const { &[
            Example::command("Build the sky130 high-density library", "lib build --liberty $HD/sky130_fd_sc_hd__tt_025C_1v80.lib --tech-lef $HD/sky130_fd_sc_hd__nom.tlef --cell-lefs $HD/cells/*.lef --out out/help/example.sclib 2>out/help/lib-build.log"),
        ]})
        .with_see_also(&["lib.load"])
        .with_diagnostics(&["LIB0001", "LEF0001", "LB0003", "LB0174", "LB0006", "LB0013", "LB0012", "LB0073", "LB0156", "LB0157", "LB0075", "LB0076", "LB0077", "LB0078", "LB0079", "LB0080", "LB0158", "LB0159", "LB0165", "LB0173", "LB0175", "LB0176", "LB0177", "LB0178", "LB0179", "LB0180", "LB0181", "LB0182", "LB0183", "LB0184", "LB0185", "RCM0101", "RCM0102", "RCM0103", "RCM0104", "RCM0105", "RCM0106", "RCM0107", "RCM0108", "RCM0109", "RCM0201", "RCM0202", "RCM0203", "RCM0301", "RCM0302", "RCM0303", "RCM0304", "RCM0305"])
        .with_outputs(&["out"])
        .with_plain_strings(&["layer_rc[].layer", "via_rc[].layer", "vt_classes", "rc_model.corner", "rc_model.layer_map", "rc_model.nominal_resistance"])
    }

    fn run(&self, ctx: &mut Ctx, p: LibBuildParams) -> Result<LibBuilt, Diagnostic> {
        let knobs = LibFitKnobs::from_values(&ctx.env.knobs)?.fit_knobs();
        let cells: Vec<PathBuf> = p.cell_lefs.iter().map(PathBuf::from).collect();
        let liberty: Vec<PathBuf> = p
            .liberty
            .iter()
            .chain(&p.extra_liberty)
            .map(PathBuf::from)
            .collect();
        let read = |path: &String| {
            std::fs::read(path).map_err(|e| {
                Diagnostic::new(craft_format::IO0002, format!("cannot read {path}: {e}"))
            })
        };
        let rcx = match &p.rcx_rules {
            Some(path) => Some(sc_libbuild::RcxInput {
                name: path.clone(),
                bytes: read(path)?,
            }),
            None => None,
        };
        let model = match &p.rc_model {
            Some(m) => Some(sc_libbuild::RcModelInput {
                name: m.file.clone(),
                bytes: read(&m.file)?,
                corner: m.corner.clone(),
                temp_c: m.temp_c,
                track_fill: m.track_fill,
                layer_map: m.layer_map.clone(),
                nominal_resistance: m.nominal_resistance.clone(),
            }),
            None => None,
        };
        let built = build_files_multi(
            &liberty,
            Path::new(&p.tech_lef),
            &cells,
            Path::new(&p.out),
            &knobs,
            &sc_libbuild::TechRc {
                layers: p
                    .layer_rc
                    .iter()
                    .map(|l| sc_libbuild::LayerRc {
                        layer: l.layer.clone(),
                        resistance_kohm_per_um: l.resistance_kohm_per_um,
                        capacitance_ff_per_um: l.capacitance_ff_per_um,
                    })
                    .collect(),
                vias: p
                    .via_rc
                    .iter()
                    .map(|v| sc_libbuild::ViaRc {
                        layer: v.layer.clone(),
                        resistance_kohm: v.resistance_kohm,
                    })
                    .collect(),
                rcx,
                model,
            },
            &p.vt_classes,
            &self.tool_version,
        );
        match built {
            Ok(b) => {
                for d in b.diags {
                    ctx.env.emit(d);
                }
                Ok(LibBuilt {
                    digest: blake3_text(b.digest),
                    input_hash: blake3_text(b.input_hash),
                    out: p.out,
                })
            }
            Err(diags) => Err(craft_kernel::fail(
                ctx,
                diags,
                &format!("building `{}`", p.out),
            )),
        }
    }
}
