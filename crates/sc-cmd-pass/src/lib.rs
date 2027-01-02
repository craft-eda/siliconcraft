//! The generic pass command, `pass.run`.
//!
//! It reads an IR text (the header line says Word, Bit or netlist), runs a pipeline written as in the `pipeline` key of a flow step through
//! `sc_synth::host` and prints the canonical text. The pass tests of `sc-synth` and `craft-logic`
//! run the same host code directly and do not go through these commands.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::{Code, CodeInfo, Diagnostic, Severity};
use craft_kernel::Ctx;
use craft_pass::Pipeline as PipelineText;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `pass.run` cannot read its input file.
pub const PASS_READ: Code = Code::error("PCM0001");
/// `pass.run` cannot write its output file.
pub const PASS_WRITE: Code = Code::error("PCM0002");
/// The IR text failed to read without a diagnostic.
pub const PASS_SILENT: Code = Code::error("PCM0003");
/// The first line of the text names no IR.
pub const PASS_HEADER: Code = Code::error("PCM0004");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: PASS_READ,
        summary: "a pass command cannot read its input file",
        explanation: "`pass.run` read the IR text from the file of `path`. The file does not exist, is not readable or is not UTF-8 text. The message names the file and the cause. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: PASS_WRITE,
        summary: "a pass command cannot write its output file",
        explanation: "`pass.run` ran the pipeline, but the file of `out` cannot be written. The message names the file and the cause. The result is lost. Severity: error.",
    },
    CodeInfo {
        code: PASS_HEADER,
        summary: "the header of an IR text names no IR",
        explanation: "`pass.run` takes the IR from the first line of the text: `sc.word` for the Word IR, `sc.bit` for the Bit IR, `sc.netlist` for a netlist. The first line is none of them, so the command cannot tell which passes may run. The message names the file. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: PASS_SILENT,
        summary: "an IR text failed to read without a diagnostic",
        explanation: "The reader of the IR text of `pass.run` failed and returned no diagnostic. This is an internal error: a reader must explain every failure. Report it with the input. Severity: error.",
    },
];

/// Adds the generic pass command, `pass.run`. It reads an IR text, runs the pipeline of its
/// `pipeline` param through `sc_synth::host` and prints the canonical text.
pub fn add_pass_commands(reg: &mut dyn craft_api::command::Registry<Ctx>) {
    reg.add(Box::new(PassCmd));
}

/// The parameters of `pass.run`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PassParams {
    /// The file with the IR text.
    pub path: String,
    /// The pipeline, written as in the `pipeline` key of a flow step, such as `word(width_reduce)`.
    pub pipeline: String,
    /// Where to write the canonical text of the result. Without it the text is in the output.
    pub out: Option<String>,
}

/// The output of `pass.run`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PassRan {
    /// The pipeline as it ran, in its canonical form.
    pub pipeline: String,
    /// The canonical text of the result; empty when `out` is given.
    pub text: String,
}

fn read_input(path: &str) -> Result<String, Diagnostic> {
    std::fs::read_to_string(path)
        .map_err(|e| Diagnostic::new(PASS_READ, format!("cannot read the IR text `{path}`: {e}")))
}

fn finish(p: &PassParams, text: String) -> Result<PassRan, Diagnostic> {
    let pipeline =
        PipelineText::parse(&p.pipeline).map_or_else(|_| p.pipeline.clone(), |t| t.canonical());
    if let Some(out) = &p.out {
        std::fs::write(out, &text).map_err(|e| {
            Diagnostic::new(
                PASS_WRITE,
                format!("cannot write the result to `{out}`: {e}"),
            )
        })?;
        return Ok(PassRan {
            pipeline,
            text: String::new(),
        });
    }
    Ok(PassRan { pipeline, text })
}

/// The first error of a failed read. A read that fails returns its notes and warnings too, in
/// order, and a note is no reason to stop, so the first diagnostic is not the cause.
fn first_of(ds: Vec<Diagnostic>) -> Diagnostic {
    let at = ds
        .iter()
        .position(|d| d.severity() == Severity::Error)
        .unwrap_or(0);
    ds.into_iter().nth(at).unwrap_or_else(|| {
        Diagnostic::new(
            PASS_SILENT,
            "the IR text failed to read without a diagnostic".to_owned(),
        )
    })
}

/// The IR of a text, by its header line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ir {
    Word,
    Bit,
    Netlist,
}

/// The IR named by the first line of `text` (`sc.word`, `sc.bit` or `sc.netlist`), or none.
fn header_ir(text: &str) -> Option<Ir> {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    match first.split_whitespace().next()? {
        "sc.word" => Some(Ir::Word),
        "sc.bit" => Some(Ir::Bit),
        "sc.netlist" => Some(Ir::Netlist),
        _ => None,
    }
}

struct PassCmd;

impl Command<Ctx> for PassCmd {
    type Params = PassParams;
    type Output = PassRan;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "pass.run",
            "Run a pipeline of passes on an IR text and print the result",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["path"],
        )
        .with_description(
            "Reads the text of a Word IR (`formats/word-text`, header `sc.word 1`), of a Bit IR (`design/frontend-and-synthesis/bit-ir`, header `sc.bit 1`) or of a netlist (header `sc.netlist 1`, then the library lines `liberty`, `tech_lef` and `cell_lef` with paths relative to the text, then structural Verilog), runs the passes of `pipeline` on it one after the other and prints the canonical text of the result. The IR is the one that the header names. Each pass runs as in a flow: its input and result are verified and its self-check runs. The notes of reading a netlist and its library are emitted.\n\n\
            The pipeline is written as in the `pipeline` key of a flow step: `word(canonicalize, width_reduce)`, `bit(dce)` or `netlist(insert_ties)`. Its first anchor must name the IR of the text; another anchor is refused. The Word passes are `canonicalize`, `width_reduce` and `gvn`; `canonicalize` takes a boolean option for each compare rule (`arms`, `decoders`, `min_max`, `sub_compare`, `add_eq`, `add_eq_shared`, `add_ult`) and `width_reduce` takes `facts`. The Bit passes are `dce` (no option), `legalize_dff` (the options `flops`, a list of the usable flops each written as its controls joined by `+` from `plain`, `enable`, `sync_reset`, `sync_set`, `clear` and `preset`, else the flops of the library set of the session, `gating`, a boolean that keeps every enable on its flop, and `holds`, an integer of at least 1 that takes the holds in the data of a flop whose enable the clock gate carries into its enable for groups of at least that many flops), `clock_gating` (the options `min_width`, `implication`, `implication_conflicts` and `max_candidates`, the knobs `synth.clock_gating.*`) and `logic_opt` (the knobs `logic_opt.*` as options, and `dont_use`); `clock_gating` and `logic_opt` read the library set of the session (`lib.load`), and without one they fail with `SYN1214` and `SYN0207`. The netlist pass is `insert_ties`; it takes the options `max_fanout` (an integer, `tie.max_fanout`) and `dont_use` (a list of name patterns, `synth.dont_use`), and reads `tie.cell` at its default. The netlist pass `repair_design` (`sc-opt`) repairs the slew, capacitance, fanout and length violations of a placed netlist with constraints (`sdc`, `wire_rc`, `die`, `row`, `pin` and `place` lines in the text); it takes the options `legalize` (a boolean), `max_wire_length_um`, `max_fanout`, `slew_margin` and `cap_margin`, the knobs `opt.repair_design.max_wire_length_um`, `opt.max_fanout` and `opt.buffer.*` at their defaults otherwise, and its commits are labelled `repair_design`. The netlist pass `repair_setup` (`sc-opt`) is the setup search on a placed netlist with constraints; it takes the options `legalize`, `setup_margin` (`opt.repair_timing.setup_margin`, in ps), `max_fanout`, `slew_margin` and `cap_margin`. The netlist pass `restructure_timing` (`sc-opt`) covers the logic within a band of the worst setup slack of a placed netlist with constraints again for delay, under the times and loads of the placed timer, places the new cells at the centroid of their pins and keeps a round only when the placed timer is better; it takes the options `rounds`, `band_pct` and `region_cost` (`opt.restructure.*`), `halo` (`map.scope_halo`), `multi_output` (`map.multi_output`), `wns_band_pct`, `wire` and `delay_calc`. The netlist pass `repair_hold` (`sc-opt`) repairs the hold slack of a placed netlist with constraints by delay buffers on the sink pins of the violating endpoints, register sizing and the removal of surplus buffers; it takes the options `legalize`, `max_rounds` (0 is `OPT0067`), `ripple_ps` (`opt.repair_timing.ripple_ps`), `wire`, `delay_calc` and `limit_share`. The netlist pass `remap_timing` (`sc-opt`) remaps the critical region of a mapped netlist with constraints under the gain model; it takes no option, and its knobs `opt.remap_timing.*` and `map.*` stay at their defaults. The netlist pass `logical_trees` (`sc-opt`) builds the buffer trees of the nets that `select` chooses (`\"stage\"`, the default, or `\"threshold\"`) before any placement, every sink taken at its driver; it takes the options `select`, `threshold` and `max_fanout`, needs no place, and marks its buffers as inserted by a design-rule step, so `remove_buffers` takes them out again. The netlist pass `buffer_trial` (`sc-opt`) builds the trees of the nets at `timing.hfn.threshold` terminals on a trial placement of its own, repairs the design rules there and commits the netlist only; it takes the options `threshold`, `max_fanout`, `mode` (`\"threshold\"`, `\"full\"` or `\"drc\"`), `topology` (`\"placed\"` or `\"logical\"`), `timing_trees`, `gain_trees`, `gain_fanout`, `rounds` and, for the die of the trial placement, `site`, `io_layers_horizontal` and `io_layers_vertical` (lists of names, `synth.wire.*`, no default), and writes no file. The netlist pass `buffer_trees` (`sc-opt`) builds the buffer trees of the nets that `select` chooses on a placed netlist with constraints and nothing else; it takes the options `select` (`\"threshold\"`, the nets at `timing.hfn.threshold` load terminals, or `\"stage\"`, the nets one stage of the largest allowed buffer cannot carry), `threshold` (`timing.hfn.threshold`), `max_fanout`, `mode` (`opt.buffer.mode`, `\"threshold\"` by default; `\"drc\"` builds no tree and is `OPT0072`), `timing_trees` (`opt.buffer.timing_trees`), `gain_trees` (`opt.buffer.gain_trees`) and `gain_fanout` (`opt.buffer.gain_fanout`), and every cell and every connected port needs a place. The netlist pass `remove_buffers` (`sc-opt`) takes out the buffers a design-rule step inserted (`scope` `\"marked\"`, the default) or every plain buffer the keep set leaves to the removal (`scope` `\"all\"`) and checks its own edit in every run. The netlist pass `rebuffer` (`sc-opt`) takes out the buffers of every net on a placed netlist with constraints and rebuilds timing-driven trees, level by level; it takes the options `isolate` (`opt.rebuffer.isolate`), `dp_sinks` (`opt.buffer.dp_sinks`), `wire` and `delay_calc`. A netlist pipeline runs either the passes of `sc-synth` or the passes of `sc-opt` (`repair_design`, `repair_setup`, `restructure_timing`, `repair_hold`, `remap_timing`, `logical_trees`, `buffer_trial`, `buffer_trees`, `remove_buffers`, `rebuffer`). A nest is refused. A pipeline may change the IR: a pass that hands another IR over ends its segment and the next segment is anchored on that IR, as in `word(width_reduce,lower),bit(dce)`. The pass that does it here is `lower` (Word to Bit); it reads the library set of the session (`lib.load`), and the result is printed as the text of the IR the pipeline ends on. `techmap` makes a netlist from a Bit IR and a library set, which has no text form here, so it runs in `synthesize` only.\n\n\
            It does not use the design of the session. The pass tests do not use it: they run the same code from the crate of the pass; see the contributing page \"Writing pass tests\".",
        )
        .with_examples(const { &[
            Example::command(
                "Narrow the sum of a Word IR text",
                "pass run --path crates/sc-app/help/data/width_reduce.sw --pipeline 'word(width_reduce)'",
            ),
            Example::command(
                "Remove the register that nothing reads from a Bit IR text",
                "pass run --path crates/sc-app/help/data/dce.sb --pipeline 'bit(dce)'",
            ),
            Example::command(
                "Put a tie cell on the constant input of a netlist text",
                "pass run --path crates/sc-app/help/data/ties.sn --pipeline 'netlist(insert_ties)'",
            ),
        ] })
        .with_diagnostics(&[
            "PCM0001", "PCM0002", "PCM0003", "PCM0004", "SYN1501", "SYN1502", "SYN1503",
            "SYN1504", "SYN1505", "SYN1507", "SYN1508", "SYN1510", "SYN0207", "SYN1214", "SYN0001", "SYN0002", "SYN0005", "SYN0006", "SYN0101", "SYN0103", "SYN0105", "SYN0110", "SYN0130", "SYN0139", "SYN0145", "CHK0001", "WRD0201", "BIT0601", "LB0148", "LB0149", "LB0150", "SYN1601", "SYN1602", "SYN1603", "SYN1604", "SYN1606", "SYN1607", "APP0901", "APP0902", "APP0903", "APP0905", "APP0906", "SYN0303",
            "OPT0004", "OPT0025", "OPT0026", "OPT0027", "OPT0117", "OPT0119", "OPT0128", "OPT0129", "OPT0130", "OPT0135",
        ])
        .with_outputs(&["out"])
        .with_plain_strings(&["pipeline"])
    }

    fn run(&self, ctx: &mut Ctx, p: PassParams) -> Result<PassRan, Diagnostic> {
        let text = read_input(&p.path)?;
        match header_ir(&text) {
            Some(Ir::Word) => {
                let word = sc_synth::host::WordText::read(&text, &p.path).map_err(first_of)?;
                let libs = ctx.db.snapshot().design.libs.clone();
                let done = sc_synth::host::run_text(
                    sc_synth::host::IrText::Word(word),
                    &p.pipeline,
                    None,
                    libs.as_ref(),
                )?;
                finish(&p, done.print())
            }
            Some(Ir::Bit) => {
                let bit = sc_synth::host::BitText::read(&text, &p.path).map_err(first_of)?;
                let libs = ctx.db.snapshot().design.libs.clone();
                let done = sc_synth::host::run_text(
                    sc_synth::host::IrText::Bit(bit),
                    &p.pipeline,
                    None,
                    libs.as_ref(),
                )?;
                finish(&p, done.print())
            }
            Some(Ir::Netlist) => {
                let base = std::path::Path::new(&p.path).parent().map_or_else(
                    || std::path::PathBuf::from("."),
                    std::path::Path::to_path_buf,
                );
                let mut net = sc_libbuild::netlist_text::NetlistText::read(&text, &p.path, &base)
                    .map_err(first_of)?;
                for n in net.notes() {
                    ctx.env.emit(n.clone());
                }
                if names_a_pass_of_opt(&p.pipeline) {
                    let rc = net.wire_rc();
                    let notes = sc_opt::host::run_netlist(net.db_mut(), &p.pipeline, rc)?;
                    for d in notes {
                        ctx.env.emit(d);
                    }
                } else {
                    sc_synth::host::run_netlist(net.db_mut(), &p.pipeline, None)?;
                }
                finish(&p, net.print()?)
            }
            None => Err(Diagnostic::new(
                PASS_HEADER,
                format!(
                    "`{}` starts with none of `sc.word`, `sc.bit` and `sc.netlist`, so its IR is unknown",
                    p.path
                ),
            )),
        }
    }
}

/// Whether the pipeline names a netlist pass of `sc-opt` (`repair_design`, `repair_setup`, `restructure_timing`, `repair_hold`, `remap_timing`, `buffer_trees`, `remove_buffers`), which `sc_opt::host`
/// runs; any other netlist pipeline is run by `sc_synth::host`, which gives the errors of a
/// pipeline that does not parse.
fn names_a_pass_of_opt(pipeline: &str) -> bool {
    PipelineText::parse(pipeline).is_ok_and(|p| {
        p.items.iter().any(|i| {
            matches!(i, craft_pass::Item::Pass(s)
                if sc_opt::host::NETLIST_PASSES.iter().any(|m| m.name == s.name))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(path: &str, pipeline: &str) -> PassParams {
        PassParams {
            path: path.to_owned(),
            pipeline: pipeline.to_owned(),
            out: None,
        }
    }

    #[test]
    fn missing_file_is_pcm0001() {
        let mut ctx = Ctx::new(craft_db::Db::new());
        let err = PassCmd
            .run(&mut ctx, params("/nonexistent/x.sw", "word(width_reduce)"))
            .expect_err("no such file");
        assert_eq!(err.code().as_str(), "PCM0001");
        assert!(err.message.contains("/nonexistent/x.sw"), "{}", err.message);
    }

    /// `repair_design` runs from `pass.run` on a netlist text: the case of the pass in `sc-opt`,
    /// with its library path made absolute.
    #[test]
    fn repair_design_runs_on_a_netlist_text() {
        let case = std::fs::read_to_string(
            "../sc-opt/tests/passes/repair_design/a_pipeline_runs_the_pass_as_pass_run_does.sn",
        )
        .expect("case");
        let libs = std::fs::canonicalize("../sc-opt/tests/libs").expect("libs");
        let text: String = case
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.replace("../../libs", libs.to_str().expect("utf8")))
            .collect::<Vec<_>>()
            .join("\n");
        let dir = std::env::temp_dir().join(format!("sc-cmd-pass-rd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("a.sn");
        std::fs::write(&path, &text).expect("write");
        let mut ctx = Ctx::new(craft_db::Db::new());
        let p = params(path.to_str().expect("utf8"), "netlist(repair_design)");
        let out = PassCmd.run(&mut ctx, p).expect("runs");
        let notes: Vec<String> = ctx
            .env
            .events
            .take_sorted()
            .0
            .into_iter()
            .map(|(_, _, d)| d.code().as_str().to_owned())
            .collect();
        assert!(notes.contains(&"OPT0130".to_owned()), "{notes:?}");
        assert!(out.text.contains("module"), "{}", out.text);
        // An empty pipeline is refused and the pass is the only one of its pipeline.
        let e = PassCmd
            .run(&mut ctx, params(path.to_str().expect("utf8"), "netlist()"))
            .expect_err("empty");
        assert_eq!(e.code().as_str(), "SYN1501");
        let e = PassCmd
            .run(
                &mut ctx,
                params(
                    path.to_str().expect("utf8"),
                    "netlist(repair_design, insert_ties)",
                ),
            )
            .expect_err("mixed");
        assert_eq!(e.code().as_str(), "SYN1503");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn header_picks_the_ir() {
        assert_eq!(header_ir("sc.word 1\nmodule"), Some(Ir::Word));
        assert_eq!(header_ir("\n sc.bit 1\n"), Some(Ir::Bit));
        assert_eq!(header_ir("module"), None);
        assert_eq!(header_ir(""), None);
    }

    #[test]
    fn unknown_header_is_pcm0004_and_wrong_anchor_is_syn1502() {
        let dir = std::env::temp_dir().join(format!("sc-cmd-pass-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let bad = dir.join("a.txt");
        std::fs::write(&bad, "hello\n").expect("write");
        let mut ctx = Ctx::new(craft_db::Db::new());
        let err = PassCmd
            .run(
                &mut ctx,
                params(bad.to_str().expect("utf8"), "word(width_reduce)"),
            )
            .expect_err("no header");
        assert_eq!(err.code().as_str(), "PCM0004");
        let word = dir.join("a.sw");
        std::fs::write(
            &word,
            std::fs::read_to_string("../sc-app/help/data/width_reduce.sw").expect("read"),
        )
        .expect("write");
        let err = PassCmd
            .run(&mut ctx, params(word.to_str().expect("utf8"), "bit(dce)"))
            .expect_err("wrong anchor");
        assert_eq!(err.code().as_str(), "SYN1502");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_bit_pass_that_needs_the_library_set_gets_the_one_of_the_session() {
        let mut ctx = Ctx::new(craft_db::Db::new());
        let err = PassCmd
            .run(
                &mut ctx,
                params("../sc-app/help/data/dce.sb", "bit(clock_gating)"),
            )
            .expect_err("the session holds no library set");
        assert_eq!(err.code().as_str(), "SYN1214", "{}", err.message);
    }

    #[test]
    fn netlist_example_runs() {
        let mut ctx = Ctx::new(craft_db::Db::new());
        let ran = PassCmd
            .run(
                &mut ctx,
                params("../sc-app/help/data/ties.sn", "netlist(insert_ties)"),
            )
            .expect("the example runs");
        assert!(ran.text.contains("conb"), "{}", ran.text);
    }

    #[test]
    fn failed_read_reports_its_error_not_the_first_note() {
        let note = Diagnostic::new(Code::note("TST0001"), "a note".to_owned());
        let err = Diagnostic::new(PASS_HEADER, "the cause".to_owned());
        let got = first_of(vec![note, err]);
        assert_eq!(got.severity(), Severity::Error);
        assert_eq!(got.message, "the cause");
    }

    #[test]
    fn netlist_with_a_cell_without_lef_is_lb0003_error() {
        let manifest =
            std::env::var("CARGO_MANIFEST_DIR").expect("run the tests with cargo test or nextest");
        let libs = format!("{manifest}/../sc-synth/tests/libs");
        let dir = std::env::temp_dir().join(format!("sc-cmd-pass-lef-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("t.sn");
        std::fs::write(
            &file,
            format!(
                "sc.netlist 1\nliberty {libs}/ties.lib\ntech_lef {libs}/ties.tlef\ncell_lef {libs}/buf_1.lef\ncell_lef {libs}/conb_1.lef\nmodule top (y);\n  output y;\n  sky130_fd_sc_hd__buf_1 g0 (.A(1'b1), .X(y));\nendmodule\n"
            ),
        )
        .expect("write");
        let mut ctx = Ctx::new(craft_db::Db::new());
        let err = PassCmd
            .run(
                &mut ctx,
                params(file.to_str().expect("utf8"), "netlist(insert_ties)"),
            )
            .expect_err("inv_1 has no LEF macro");
        assert_eq!(err.code().as_str(), "LB0003");
        assert_eq!(err.severity(), Severity::Error);
        assert!(err.message.contains("inv_1"), "{}", err.message);
        std::fs::remove_dir_all(&dir).ok();
    }
}
