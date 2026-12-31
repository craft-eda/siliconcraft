//! `lib.build`: builds the `.sclib` of a library from Liberty and LEF files.

use std::path::{Path, PathBuf};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_db::checkpoint::hash::blake3_text;
use sc_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, build_files_multi};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<Ctx>, tool_version: &str) {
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
    /// Where to write the `.sclib` file.
    pub out: String,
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
            &["liberty", "extra_liberty", "tech_lef", "cell_lefs", "rcx_rules"],
        )
        .with_description(
            "Builds a compiled library (a `.sclib` file) from a Liberty file (or several of one corner, with `extra_liberty`), a technology LEF file and the cell LEF files. A cell LEF file may define the sites its macros use. A cell whose Liberty pin names and LEF pin names differ is left out of the library, with its macro, and the build gives one warning for it. A technology LEF without layer resistance and capacitance gets them from `layer_rc` and `via_rc`; the LEF file is not changed. The extraction tables of the technology (`rcx_rules`) are stored in the library; the routing layers of the LEF must be as many as their metals (`LB0175`). Without a Liberty file the library is built from the LEF files alone (`LB0173`): it has the geometry that `io.read_def` and the views need, and no timing. The compiled library holds the cells, pins, timing tables, delay fits and geometry that the other commands use.\n\n\
            Run it once per library and corner, then load the result with `lib.load`. A Liberty or LEF file that is gzip-compressed (found by its first bytes, not its name) is read as the text it holds, and the library and the input hash are those of the plain file (`LB0165` for a damaged stream). The output file is deterministic: the same inputs and the same tool version give the same bytes. The result reports the digest of the library, which is its identity.\n\n\
            It writes a file and changes no design state. Notes about Liberty and LEF settings that the reader ignores go to standard error.",
        )
        .with_examples(const { &[
            Example::command("Build the sky130 high-density library", "lib build --liberty $HD/sky130_fd_sc_hd__tt_025C_1v80.lib --tech-lef $HD/sky130_fd_sc_hd__nom.tlef --cell-lefs $HD/cells/*.lef --out out/help/example.sclib 2>out/help/lib-build.log"),
        ]})
        .with_see_also(&["lib.load"])
        .with_diagnostics(&["LIB0001", "LEF0001", "LB0003", "LB0174", "LB0006", "LB0013", "LB0012", "LB0073", "LB0156", "LB0157", "LB0075", "LB0076", "LB0077", "LB0078", "LB0079", "LB0080", "LB0158", "LB0159", "LB0165", "LB0173", "LB0175", "LB0176", "LB0177"])
        .with_outputs(&["out"])
        .with_plain_strings(&["layer_rc[].layer", "via_rc[].layer", "vt_classes"])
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
        let rcx = match &p.rcx_rules {
            Some(path) => {
                let bytes = std::fs::read(path).map_err(|e| {
                    Diagnostic::new(sc_format::IO0002, format!("cannot read {path}: {e}"))
                })?;
                Some(sc_libbuild::RcxInput {
                    name: path.clone(),
                    bytes,
                })
            }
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
            Err(diags) => Err(sc_kernel::fail(
                ctx,
                diags,
                &format!("building `{}`", p.out),
            )),
        }
    }
}
