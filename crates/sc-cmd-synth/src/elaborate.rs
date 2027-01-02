//! `elaborate`: the slang worker, the exchange check and the lowering to the Word IR, or
//! `sc-astli` in place of the three (`astli.rs`).

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::fact::{Fact, FrameFacts};
use sc_api::knob::Knobs;
use sc_frontend::SvReader;
use sc_frontend::cells::parameter_twice;
use sc_frontend::codes::{BLACK_BOX_ENTRY, NO_RTL, NO_TOP, PARAM_OVERRIDE};
use sc_frontend::elab_bundle::ElabBundle;
use sc_frontend::lower::{BlackBox, LowerOptions, Lowered, lower_black_boxes};
use sc_frontend::rtl::{RTL, Rtl};
use sc_frontend::slang;
use sc_frontend::vhdl::VhdlOptions;
use sc_kernel::Ctx;
use sc_pass::{run_pass, run_pass_at};
use sc_synth::{
    Canonicalize, FfExtract, Gvn, MarkArrayReads, ResourceShare, WidthReduce, WordPassKnobs,
    WordRefinement, WordSubject,
};
use sc_word::{VerifyOptions, WordKnobs, verify};
use sc_worker::WorkerEnv;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(ElaborateCmd));
}

/// The parameters of `elaborate`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ElaborateParams {
    /// The top modules. At least one; synthesis (the stage `lower`) needs exactly one.
    pub top: Vec<String>,
    /// Parameter overrides of the top modules, each `NAME=VALUE`.
    #[serde(default)]
    pub parameters: Vec<String>,
    /// Module definitions of the RTL that stand for library cells. A module that an entry
    /// matches is not lowered, and each of its instances is an instance of the cell.
    #[serde(default)]
    pub black_boxes: Vec<BlackBoxParam>,
}

impl ElaborateParams {
    /// The overrides and the black boxes, when the request is well formed. `names` are
    /// those of modules that the reader takes in an entry.
    ///
    /// # Errors
    /// `RTL0008`, `RTL0009`, `RTL0011` or `RTL0012`.
    pub(super) fn checked(&self, names: ModuleNames) -> Result<Checked, Diagnostic> {
        if self.top.is_empty() || self.top.iter().any(String::is_empty) {
            return Err(Diagnostic::new(
                NO_TOP,
                if self.top.is_empty() {
                    "no top module is given: name at least one in `top`"
                } else {
                    "a top module name is empty"
                },
            ));
        }
        let overrides = name_values(&self.parameters, "parameter override", PARAM_OVERRIDE)?;
        Ok((overrides, entries(&self.black_boxes, names)?))
    }
}

/// The names of modules that an entry of the black boxes can have.
#[derive(Clone, Copy)]
pub(super) struct ModuleNames {
    pub(super) is_one: fn(&str) -> bool,
    /// What they are, for the error.
    pub(super) what: &'static str,
}

/// An identifier.
const MODULE: ModuleNames = ModuleNames {
    is_one: is_identifier,
    what: "an identifier",
};

/// The overrides of the tops as `(name, value)`, and the black boxes.
type Checked = (Vec<(String, String)>, Vec<BlackBox>);

/// The RTL sources of `design`.
///
/// # Errors
/// `RTL0010` when it has none.
pub(super) fn sources(design: &sc_db::Design) -> Result<&Rtl, Diagnostic> {
    design.ext::<Rtl>(&RTL).ok_or_else(|| {
        let message = "the design holds no RTL sources: run `read` first";
        Diagnostic::new(NO_RTL, message)
    })
}

/// One entry of `black_boxes` of `elaborate`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(Clone))]
pub struct BlackBoxParam {
    /// The name of the module definition, in a design of VHDL alone `entity` or `library.entity`.
    pub module: String,
    /// The parameter values that a module must have to match, each `NAME=VALUE` with the
    /// value as slang prints it (`256`, `"none"`), and for a generic of VHDL as a literal.
    /// Every parameter of the module that is not in `ignore` must be listed.
    #[serde(default)]
    pub parameters: Vec<String>,
    /// The parameters that do not change what the cell is (simulation settings), which a
    /// module may have with any value.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// The library cell of the instances.
    pub cell: String,
}

/// The output of `elaborate`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Elaborated {
    /// The number of Word modules made, library modules included.
    pub modules: u32,
    /// The number of ops in all Word modules.
    pub ops: u32,
    /// The number of module instances in all Word modules.
    pub instances: u32,
    /// The names of the Word modules of the top modules.
    pub tops: Vec<String>,
}

struct ElaborateCmd;

impl Command<Ctx> for ElaborateCmd {
    type Params = ElaborateParams;
    type Output = Elaborated;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "elaborate",
            "Elaborate the RTL and lower it to the Word IR",
            CommandKind::Mutation,
            Stability::Experimental,
            &["frontend", "worker", "word", "synth", "run.self_check", "sat"],
            &[],
        )
        .with_description(
            "Elaborates the RTL of the design and lowers it to the Word IR. SystemVerilog and Verilog are read by the slang worker, whose exchange is checked. A design of VHDL alone is read by the library `downto`, linked in-process, which needs no worker. For a design of both languages the slang worker and the GHDL worker run, and their exchanges are joined. The Word IR has modules with their drivers, registers, latches and instances. Unpacked arrays become registers and multiplexers.\n\n\
            Name at least one top module. `parameters` overrides parameters (or VHDL top-level generics) of the top modules, each as `NAME=VALUE`. Instances of modules that the RTL does not define call library cells of the loaded library set.\n\n\
            `black_boxes` makes modules that the RTL defines stand for library cells, such as the empty module of a memory macro. An entry names a module definition, the parameter values a module must have (`NAME=VALUE`, the value as slang prints it), the parameters that do not change the cell (`ignore`, such as simulation settings) and the cell; every other parameter of the module must be listed, and the entry may list no parameter the module lacks. A module that an entry matches is not lowered and each of its instances is an instance of the cell: a port `p` of one bit is the pin `p` (or `p[0]` when the cell has no pin `p`), and a port of `w` bits is the pins `p[0]` to `p[w-1]`, bit `k` on `p[k]` (`RTL0267` when a port does not fit, `RTL0271` when its type does not bind bit by bit). A module of a named definition that no entry matches is `RTL0266`, with all its parameter values in the message; an entry that matches nothing is the warning `RTL0268`; a black box that is a top is `RTL0269`; a module that entries of two cells match is `RTL0270`; a malformed entry is `RTL0011` and an entry that names a parameter twice `RTL0012`.\n\n\
            The knob `frontend.sv_reader` says what reads SystemVerilog and Verilog. With `slang` (the default) it is the slang worker. With `astli` it is the library `astli`, linked in-process: it needs no worker, gives the Word IR without an exchange, and reports what it finds as `RTL0438` (error), `RTL0439` (warning) and `RTL0440` (a part that has no effect); an input port left open that reads the default value of its type is `RTL0284`, as with `slang`. It does not read every construct: each use of one that it has no form for is `RTL0441`, a top or a parameter that is not there is `RTL0442`, and a design with VHDL sources beside the SystemVerilog ones is `RTL0443`. `frontend.compat` and `frontend.allow_use_before_declare` have no effect on it, with a note when one is set (`RTL0446`). `black_boxes` works as with slang, and an `extern module` is the library cell of its name without an entry (`RTL0444` when there is no such cell, `RTL0445` when an instance gives it parameters). `frontend.translate_off` and `frontend.synthesis_define` work as with slang; `frontend.unroll_limit` and `frontend.array_warn_bits` are not read. Everything after the reading is the same for both.\n\n\
            Four knobs give slang the options that synthesis flows rely on. Two are off by default: `frontend.compat` (`vcs` is the compatibility mode of slang, `RTL0411`) and `frontend.allow_use_before_declare` (`RTL0412`). Two are on by default, as in a synthesis read: `frontend.translate_off` skips the text between `translate_off` and `translate_on` comments (`RTL0414` counts the regions) and `frontend.synthesis_define` defines the macro `SYNTHESIS` (`RTL0415` lists the defines). Each one that is on is reported in a note, because it changes what is read. The loop limit of a procedure is `frontend.unroll_limit`. There is no knob for time: slang always gets a default time scale for the design elements that have none, which IEEE 1800-2023 asks for once one element has one, and time has no meaning for synthesis (a `$time` or a time literal is an unsupported construct).\n\n\
            A design of VHDL alone has one top, as `entity` or `library.entity`, which may also be a configuration; `parameters` gives values to its generics, a string or a vector of bits without quotes, and `black_boxes[].module` names an entity in the same way, with the values of its generics as literals (`8`, `true`, `\"0101\"`). Without a library the name has to be in one library only, and an entry that names several entities is `RTL0465`. The errors of the sources are `RTL0448` and the warnings `RTL0449`, each with its place and the code of `downto`. Each use of a construct that has no form in the Word IR is `RTL0451`, so nothing is left out in silence. A top or a generic that does not fit is `RTL0452`, a setting that `downto` does not take `RTL0453`. Notes name what the logic does not show: undriven bits (`RTL0455`), merged drivers (`RTL0456`), metavalues (`RTL0457`), a division by 0 (`RTL0458`), and an architecture that nothing names (`RTL0466`). `frontend.translate_off` skips regions as in SystemVerilog (`RTL0459` counts them). `frontend.vhdl_std` is the edition of IEEE 1076: `vhdl-2008`, the default, is the only one for a design of VHDL alone, and a mixed design also takes `vhdl-1993` and `vhdl-2019`. `frontend.vhdl_relaxed` is on by default: forms are accepted that the standard does not allow and that other tools read, the doubtful ones with a warning. With it off the strict rules of IEEE 1076-2008 hold, which refuse common code such as `others` in an element of another aggregate.\n\n\
            After the lowering, the hold multiplexers of each register (`mux(s, x, q)` with `q` the register itself) become its enable and a branch to a constant its synchronous reset, in the priority the multiplexers give (`rst sync` when the reset wins, `rst sync_en` when the enable wins), and the multiplexers that nothing reads any more are removed. This step runs through the pass runner: with `run.self_check` on (it is off by default, and tests, CI and the benchmarks turn it on), every register is compared by its next state, and every output and instance pin, with the Word IR before the step on random patterns (`SYN0002` for a difference). Whatever that knob says, every register the step changes is also checked exactly over every value of its one-bit selects: by trying each value for at most 8 selects, by a SAT proof for more (`SYN0114` for a difference, `SYN0116` for a model of the proof that is not one). Before that, the entry of a `onehot_mux` that is the register itself is split off the data (`mux(bit, q, rest)`) when its select is exclusive and, for the last two entries, total under the enable and the multiplexers above it, and the split is checked on patterns, with every open value completed the same way, for outputs, sink operands and next states (`SYN0137` for a difference). The check of one register reads at most 10000 multiplexers and control ops and the proof uses at most 10000 conflicts; a register whose check does not finish within that keeps its multiplexers as data (note `SYN0115`). Before that, a hold arm that is the register through `extract` and `concat` (a memory row that holds through the `concat` of all rows) becomes the register itself, so that each row hold is an enable. Then a hold that the data of a register already makes is removed: a hold multiplexer on top of the data, or the enable, when the data is the register itself on every bit wherever the hold does not load, as a memory written by rows under the same condition as its load enable is. That is proved per register over the atoms of the selects, run by run of bits, with the same bounds, and the register is checked again after the change (`SYN0117` for a difference, `SYN0119` for a model of the proof that is not one); a register whose proof does not finish keeps the hold (note `SYN0118`). The metrics `elaborate.controls.*` count what it did.\n\n\
            On success the design holds the Word IR (`word`), a frozen copy of it (`word.golden`) and the request that was sent to the worker (`slang.bundle`; with the reader `astli` the request that slang would get, and for a design of VHDL alone all that `downto` reads), all set in one step. `equiv.frontend` checks the frozen copy against the SystemVerilog RTL by running the worker on that recorded request, whichever reader made it. Only this command writes the copy. Running the command again replaces both.\n\n\
            Any error fails the command and leaves the design as it was. Warnings and notes are reported. The command needs the pinned slang worker (`SC_WORKERS`), and for a mixed design the GHDL worker too. A design of VHDL alone needs none, and one of SystemVerilog alone needs none with the reader `astli`.",
        )
        .with_examples(const { &[
            Example::script(
                "Elaborate a small multiply-accumulate design",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
read -sources bench/reference/smoke/mac4.sv -compilation_unit single -label rtl
elaborate -top mac4 -label elaborate
",
            ).with_worker(),
        ]})
        .with_see_also(&["read", "lib.load"])
        .with_diagnostics(&["RTL0008", "RTL0009", "RTL0010", "RTL0110", "RTL0136", "RTL0266", "RTL0267", "RTL0268", "RTL0269", "RTL0270", "RTL0271", "RTL0272", "RTL0273", "RTL0274", "RTL0279", "RTL0280", "RTL0281", "RTL0282", "RTL0283", "RTL0011", "RTL0012", "RTL0401", "RTL0302", "RTL0411", "RTL0412", "RTL0414", "RTL0415", "RTL0416", "RTL0417", "RTL0418", "RTL0419", "RTL0420", "RTL0421", "RTL0422", "RTL0423", "RTL0424", "RTL0425", "RTL0426", "RTL0427", "RTL0428", "RTL0429", "RTL0430", "RTL0431", "RTL0432", "RTL0433", "RTL0434", "RTL0435", "RTL0436", "RTL0437", "RTL0438", "RTL0439", "RTL0440", "RTL0441", "RTL0442", "RTL0443", "RTL0444", "RTL0445", "RTL0446", "RTL0447", "RTL0448", "RTL0449", "RTL0451", "RTL0452", "RTL0453", "RTL0454", "RTL0455", "RTL0456", "RTL0457", "RTL0458", "RTL0459", "RTL0465", "RTL0466", "RTL0467", "RTL0301", "WRK0101", "SYN0001", "SYN0002", "SYN0003", "SYN0004", "SYN0005", "SYN0006", "SYN0114", "SYN0115", "SYN0116", "SYN0117", "SYN0118", "SYN0119", "SYN0137", "SYN1728"])
        .with_undoable(true)
        .with_cancellable(true)
        .with_frame(
            FrameFacts::new(&[Fact::Rtl], &[Fact::Word], &[]),
            FrameFacts::NONE,
        )
        .with_facts(
            contract("elaborate").requires,
            contract("elaborate").provides,
            contract("elaborate").invalidates,
        )
        .with_plain_strings(&[
            "top",
            "parameters",
            "black_boxes[].module",
            "black_boxes[].parameters",
            "black_boxes[].ignore",
            "black_boxes[].cell",
        ])
    }

    fn run(&self, ctx: &mut Ctx, p: ElaborateParams) -> Result<Elaborated, Diagnostic> {
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        if sources(design).is_ok_and(Rtl::is_vhdl) {
            return super::downto::elaborate(ctx, &p);
        }
        let (params, black_boxes) = p.checked(MODULE)?;
        let rtl = sources(design)?;
        let job = ctx.env.job.clone();
        if rtl.has_sv() && SvReader::from_knobs(&ctx.env.knobs)? == SvReader::Astli {
            let options = sc_frontend::exchange::bundle::SlangOptions::from_knobs(&ctx.env.knobs)?;
            // The request that the slang worker would get: `equiv.frontend` reads the RTL from it.
            let bundle = slang::request(rtl, &p.top, &params, &options);
            job.check()?;
            let library = sc_astli::Library {
                libs: design.libs.as_deref(),
                black_boxes: &black_boxes,
            };
            let read = super::astli::read(rtl, &p.top, &params, &options, library);
            return super::reader::finish(ctx, read, &bundle, &job);
        }
        let wenv = WorkerEnv::of(&ctx.env)?;
        let (bundle, done) = if rtl.is_mixed() {
            let slang_opts =
                sc_frontend::exchange::bundle::SlangOptions::from_knobs(&ctx.env.knobs)?;
            let vhdl_opts = VhdlOptions::from_knobs(&ctx.env.knobs)?;
            match sc_frontend::mixed::elaborate(
                &wenv,
                rtl,
                &p.top,
                &params,
                &slang_opts,
                &vhdl_opts,
            ) {
                Ok((b, d)) => (b, Ok(d)),
                Err(d) => (Vec::new(), Err(d)),
            }
        } else {
            let options = sc_frontend::exchange::bundle::SlangOptions::from_knobs(&ctx.env.knobs)?;
            let bundle = slang::request(rtl, &p.top, &params, &options);
            let done = slang::elaborate_bundle(&wenv, bundle.clone());
            (bundle, done)
        };
        let done = match done {
            Ok(d) => d,
            Err(d) => return Err(fail(ctx, d, "elaborating")),
        };
        finish(ctx, done, &bundle, &black_boxes, &|| job.check())
    }
}

/// The number of module instances in `modules`.
/// The output of `elaborate` holds no op that a later pass makes: `Stage::Elaborate` (`macc`).
fn check_elaborated(ir: &sc_word::WordIr) -> Result<(), Diagnostic> {
    match sc_word::check_stage(ir, sc_word::Stage::Elaborate)
        .into_iter()
        .next()
    {
        Some(d) => Err(d),
        None => Ok(()),
    }
}

fn instance_ops(ir: &sc_word::WordIr, modules: &[sc_word::WModuleId]) -> usize {
    modules
        .iter()
        .map(|m| {
            ir.ops_of(*m)
                .into_iter()
                .filter(|o| ir.op_kind(*o) == sc_word::OpKind::Inst)
                .count()
        })
        .sum()
}

/// Lowers the exchange of `done` and finishes with [`finish_word`]. `check` is the cancellation
/// of the job: it runs before the lowering and before each module too.
fn finish(
    ctx: &mut Ctx,
    done: slang::Elaborated,
    bundle: &[u8],
    black_boxes: &[BlackBox],
    check: &dyn Fn() -> Result<(), Diagnostic>,
) -> Result<Elaborated, Diagnostic> {
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    let opts = LowerOptions::from_knobs(&ctx.env.knobs)?;
    let mut diags = done.diags;
    let mut lowered = match lower_black_boxes(
        &done.exchange,
        &opts,
        design.libs.as_deref(),
        black_boxes,
        check,
    ) {
        Ok(l) => l,
        Err(mut d) => {
            // A cancel is the only diagnostic of the lowering, and the worker's are no error.
            diags.append(&mut d);
            return Err(fail(ctx, diags, "elaborating"));
        }
    };
    diags.append(&mut lowered.diags);
    lowered.diags = diags;
    finish_word(ctx, lowered, bundle, check)
}

/// Verifies the Word IR of a frontend, runs the passes of the step and sets the `word`
/// extension. `check` is the cancellation of the job: it runs before the verifier, before the
/// passes and before the commit, and a failed check returns its diagnostic and commits nothing.
#[allow(clippy::too_many_lines, reason = "one command in phases")]
pub(super) fn finish_word(
    ctx: &mut Ctx,
    lowered: Lowered,
    bundle: &[u8],
    check: &dyn Fn() -> Result<(), Diagnostic>,
) -> Result<Elaborated, Diagnostic> {
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    let word = WordKnobs::from_values(&ctx.env.knobs)?;
    let onehot = u64::try_from(word.onehot_conflicts).unwrap_or(0);
    let mut diags = lowered.diags;
    check()?;
    // The verifier of the frontend result always runs: it checks the output of the frontend, and
    // it is the only place that reports a cycle through a cell or an instance (`WRD0104`).
    let report = verify(
        &lowered.ir,
        &design.dp_regions,
        &VerifyOptions::structural(onehot),
    );
    diags.extend(report.diags);
    if diags.iter().any(|d| d.severity() == Severity::Error) {
        return Err(fail(ctx, diags, "elaborating"));
    }
    check()?;
    // The hold multiplexers and constant reset branches become register controls, checked by
    // the runner against the Word IR of the frontend, before the copy is frozen.
    let mut word = lowered.ir;
    sc_frontend::lower::anchor_undefs(&mut word);
    let mut subject = WordSubject {
        ir: word,
        regions: design.dp_regions.clone(),
        onehot_conflicts: onehot,
    };
    // The passes run in the order of the step's pipeline, or of the default one.
    // A pass with a switch (`synth.word.*`) is in the default list only while its knob is on.
    let switches = WordPassKnobs::from_values(&ctx.env.knobs)?;
    let mut default = vec![
        MarkArrayReads::META.name,
        FfExtract::META.name,
        WidthReduce::META.name,
    ];
    if switches.gvn {
        default.push(Gvn::META.name);
    }
    if switches.canonicalize {
        default.push(Canonicalize::META.name);
    }
    if switches.resource_share {
        default.push(ResourceShare::META.name);
    }
    let plan = ctx.env.pipeline_plan(&default);
    for (at, named) in plan.passes.iter().enumerate() {
        match named.name.as_str() {
            n if n == MarkArrayReads::META.name => {
                // The read of an array is marked from its structure, before any pass changes the
                // ops that the rule reads.
                let mut mark = MarkArrayReads::new();
                let occurrence = plan.occurrence(at);
                if let Err(e) = run_pass_at(
                    &mut ctx.env,
                    occurrence,
                    &mut mark,
                    &mut subject,
                    &WordRefinement,
                ) {
                    diags.push(e);
                    return Err(fail(ctx, diags, "marking the array reads"));
                }
            }
            n if n == FfExtract::META.name => {
                let mut pass = FfExtract::default();
                let occurrence = plan.occurrence(at);
                if let Err(e) = run_pass_at(
                    &mut ctx.env,
                    occurrence,
                    &mut pass,
                    &mut subject,
                    &WordRefinement,
                ) {
                    diags.push(e);
                    return Err(fail(ctx, diags, "taking the register controls"));
                }
                for (name, v) in [
                    ("registers", pass.counts.registers),
                    ("holds", pass.counts.holds),
                    ("resets", pass.counts.resets),
                    ("resets_under_enable", pass.counts.resets_under_enable),
                    ("unproven", pass.counts.unproven),
                    ("folded", pass.counts.folded),
                    ("fold_unproven", pass.counts.fold_unproven),
                    ("hold_arms", pass.counts.hold_arms),
                    ("onehot_holds", pass.counts.onehot_holds),
                    ("nested_holds", pass.counts.nested_holds),
                ] {
                    ctx.env.events.metric(
                        None,
                        &format!("elaborate.controls.{name}"),
                        f64::from(v),
                    );
                }
                diags.append(&mut pass.notes);
            }
            n if n == WidthReduce::META.name => {
                // Ops narrow to the bits that their values and readers need, and a division whose result
                // only a guard lets through gets the dividend width the guard allows, checked by the
                // runner like the controls.
                let mut narrow = WidthReduce {
                    facts: switches.width_reduce,
                    ..WidthReduce::default()
                };
                if let Err(e) = run_pass(&mut ctx.env, &mut narrow, &mut subject, &WordRefinement) {
                    diags.push(e);
                    return Err(fail(ctx, diags, "narrowing the ops"));
                }
                let c = &narrow.counts;
                for (name, v) in [
                    ("divisions", f64::from(c.stats.divisions)),
                    (
                        "dividend_bits",
                        f64::from(u32::try_from(c.stats.dividend_bits).unwrap_or(u32::MAX)),
                    ),
                    (
                        "bits",
                        f64::from(u32::try_from(c.stats.bits).unwrap_or(u32::MAX)),
                    ),
                    ("visited", f64::from(c.visited)),
                    ("cyclic", f64::from(c.cyclic)),
                    ("added", f64::from(c.added)),
                    ("killed", f64::from(c.killed)),
                    ("arith_removed", f64::from(c.arith_removed())),
                ] {
                    ctx.env
                        .events
                        .metric(None, &format!("elaborate.width_reduce.{name}"), v);
                }
                for rule in sc_word::NarrowRule::ALL {
                    ctx.env.events.metric(
                        None,
                        &format!("elaborate.width_reduce.rule.{}", rule.name()),
                        f64::from(c.stats.count(*rule)),
                    );
                }
            }
            n if n == Gvn::META.name => {
                // Equal values of a module become one value, checked by the runner like the passes before.
                let mut numbering = Gvn::default();
                if let Err(e) =
                    run_pass(&mut ctx.env, &mut numbering, &mut subject, &WordRefinement)
                {
                    diags.push(e);
                    return Err(fail(ctx, diags, "numbering the values"));
                }
                for (name, v) in [
                    ("numbered", numbering.counts.numbered),
                    ("merged", numbering.counts.merged),
                    ("cyclic", numbering.counts.cyclic),
                    ("tree_cuts", numbering.counts.tree_cuts),
                ] {
                    ctx.env
                        .events
                        .metric(None, &format!("elaborate.gvn.{name}"), f64::from(v));
                }
            }
            n if n == Canonicalize::META.name => {
                // Constants fold and every op takes its canonical form, checked by the runner like the
                // passes before.
                let rules = switches.compare_rules;
                let mut canon = Canonicalize::with(
                    sc_word::FoldOpts::default()
                        .with(sc_word::FoldFlag::Arms, switches.arm_specialise)
                        .with(sc_word::FoldFlag::Decoders, rules)
                        .with(sc_word::FoldFlag::MinMax, rules)
                        .with(sc_word::FoldFlag::SubCompare, rules)
                        .with(sc_word::FoldFlag::AddEq, rules)
                        .with(sc_word::FoldFlag::AddEqShared, switches.add_eq_shared)
                        .with(sc_word::FoldFlag::AddUlt, rules)
                        .with(sc_word::FoldFlag::NoUndefArm, !switches.canonicalize_undef),
                );
                if let Err(e) = run_pass(&mut ctx.env, &mut canon, &mut subject, &WordRefinement) {
                    diags.push(e);
                    return Err(fail(ctx, diags, "canonicalizing the ops"));
                }
                let c = &canon.counts;
                for (name, v) in [
                    ("arm_over_budget", c.stats.arm_over_budget),
                    ("visited", c.stats.visited),
                    ("cyclic", c.stats.cyclic),
                    ("added", c.added),
                    ("killed", c.killed),
                    ("arith_removed", c.arith_removed()),
                    ("over_budget", u32::from(c.stats.over_budget)),
                ] {
                    ctx.env.events.metric(
                        None,
                        &format!("elaborate.canonicalize.{name}"),
                        f64::from(v),
                    );
                }
                for rule in sc_word::Rule::ALL {
                    ctx.env.events.metric(
                        None,
                        &format!("elaborate.canonicalize.rule.{}", rule.name()),
                        f64::from(c.stats.count(*rule)),
                    );
                }
            }
            n if n == ResourceShare::META.name => {
                // Operators that are never observed together become one, each exclusion proved
                // by SAT, checked by the runner like the passes before.
                let mut share = ResourceShare::default();
                if let Err(e) = run_pass(&mut ctx.env, &mut share, &mut subject, &WordRefinement) {
                    diags.push(e);
                    return Err(fail(ctx, diags, "sharing the exclusive operators"));
                }
                let c = &share.counts;
                for (name, v) in [
                    ("candidates", c.candidates),
                    ("shared", c.shared),
                    ("clusters", c.clusters),
                    ("muxes", c.muxes),
                    ("proofs", c.proofs),
                    ("overlapping", c.overlapping),
                    ("open", c.open),
                    ("loops", c.loops),
                    ("no_gain", c.no_gain),
                    ("signed", c.signed),
                    ("over_budget", c.over_budget),
                ] {
                    ctx.env.events.metric(
                        None,
                        &format!("elaborate.resource_share.{name}"),
                        f64::from(v),
                    );
                }
                ctx.env.events.metric(
                    None,
                    "elaborate.resource_share.saved",
                    f64::from(u32::try_from(c.saved.max(0)).unwrap_or(u32::MAX)),
                );
            }
            _ => {}
        }
    }
    let ir = subject.ir;
    check_elaborated(&ir)?;
    let modules = ir.modules();
    {
        // The decoders that the lowering builds through shared predecoders: groups of `eq` of
        // one value with two or more constants, where the gate count of a split wins.
        let (mut groups, mut shared) = (0u32, 0u32);
        for m in modules.iter().filter(|m| !ir.is_library(**m)) {
            for g in sc_word::decoder_groups(&ir, &ir.ops_of(*m)) {
                groups += 1;
                shared += u32::from(g.shared());
            }
        }
        for (name, v) in [("decoder_candidates", groups), ("decoder_groups", shared)] {
            ctx.env
                .events
                .metric(None, &format!("elaborate.gvn.{name}"), f64::from(v));
        }
    }
    let op_total: usize = modules.iter().map(|m| ir.ops_of(*m).len()).sum();
    let instance_total = instance_ops(&ir, &modules);
    let top_ids: Vec<u32> = lowered.tops.iter().map(|m| m.raw()).collect();
    let tops = lowered
        .tops
        .iter()
        .map(|m| ir.module_name(*m).to_owned())
        .collect();
    let out = Elaborated {
        modules: u32::try_from(modules.len()).unwrap_or(u32::MAX),
        ops: u32::try_from(op_total).unwrap_or(u32::MAX),
        instances: u32::try_from(instance_total).unwrap_or(u32::MAX),
        tops,
    };
    // The frozen copy shares the columns of the working value. This is the only place that
    // writes `word.golden`; the later sign-off checks a netlist against it.
    let golden = ir.golden();
    // The module made for a later parameter set of a definition is a module of that definition:
    // the parameter-set link says so, and no reader takes it from the name. The links of this
    // run replace those of an earlier one (they name the modules of the old Word IR).
    let old_record = design.ext::<sc_db::HierRecord>(&sc_db::HIER);
    let record = (old_record.is_some() || !lowered.parameter_sets.is_empty()).then(|| {
        old_record
            .cloned()
            .unwrap_or_default()
            .with_parameter_sets(&lowered.parameter_sets)
    });
    let mut t = ctx.db.begin();
    let set = t
        .set_extension(Arc::new(ir))
        .and_then(|()| t.set_extension(Arc::new(golden)))
        .and_then(|()| t.set_extension(Arc::new(sc_synth::Tops::new(&top_ids))))
        .and_then(|()| t.set_extension(Arc::new(ElabBundle::new(bundle))))
        .and_then(|()| record.map_or(Ok(()), |r| t.set_extension(Arc::new(r))));
    if let Err(e) = set {
        drop(t);
        return Err(Diagnostic::from(e));
    }
    // The relations of an earlier run name registers of the old design.
    t.remove_extension(&sc_synth::SEQ_RELATIONS);
    t.remove_extension(&sc_synth::EQUIV_RECORD);
    t.remove_extension(&sc_synth::CLOCK_GATING);
    t.remove_extension(&sc_synth::RELAX_AREA);
    t.remove_extension(&sc_synth::TREE_ARRIVAL);
    t.remove_extension(&sc_word::UNDEF_RECORDS);
    let _ = t.commit("elaborate");
    for d in diags {
        ctx.env.emit(d);
    }
    Ok(out)
}

/// The black boxes of the param, checked (`RTL0011`, `RTL0012`).
///
/// # Errors
/// `RTL0011` or `RTL0012` for a black box the request cannot take.
pub fn black_boxes(list: &[BlackBoxParam]) -> Result<Vec<BlackBox>, Diagnostic> {
    entries(list, MODULE)
}

/// [`black_boxes`] with the names of modules in `names`.
fn entries(list: &[BlackBoxParam], names: ModuleNames) -> Result<Vec<BlackBox>, Diagnostic> {
    let mut out = Vec::with_capacity(list.len());
    for b in list {
        if !(names.is_one)(&b.module) || b.cell.is_empty() {
            return Err(Diagnostic::new(
                BLACK_BOX_ENTRY,
                format!(
                    "black-box entry `{}` for cell `{}` needs a module that is {} and a cell name",
                    b.module, b.cell, names.what
                ),
            ));
        }
        let parameters = name_values(&b.parameters, "black-box parameter", BLACK_BOX_ENTRY)?;
        let entry = |what: String| {
            Diagnostic::new(
                BLACK_BOX_ENTRY,
                format!(
                    "black-box entry `{}` for cell `{}` {what}",
                    b.module, b.cell
                ),
            )
        };
        if let Some(n) = b.ignore.iter().find(|n| !is_identifier(n)) {
            return Err(entry(format!("ignores `{n}`, which is not an identifier")));
        }
        let entry = BlackBox {
            module: b.module.clone(),
            parameters,
            ignore: b.ignore.clone(),
            cell: b.cell.clone(),
        };
        let names = entry.parameters.iter().map(|(n, _)| n);
        let mut names: Vec<&String> = names.chain(&entry.ignore).collect();
        names.sort_unstable();
        if let Some(n) = names.windows(2).find_map(|w| match w {
            [x, y] if x == y => Some(*x),
            _ => None,
        }) {
            return Err(parameter_twice(&entry, n, n));
        }
        out.push(entry);
    }
    Ok(out)
}

/// The pairs of `NAME=VALUE` texts; `what` names them in the error.
fn name_values(
    texts: &[String],
    what: &str,
    code: sc_api::diag::Code,
) -> Result<Vec<(String, String)>, Diagnostic> {
    let mut out = Vec::with_capacity(texts.len());
    for o in texts {
        match o.split_once('=') {
            Some((n, v)) if is_identifier(n) => out.push((n.to_owned(), v.to_owned())),
            _ => {
                return Err(Diagnostic::new(
                    code,
                    format!("{what} `{o}` is not `NAME=VALUE` with an identifier as NAME"),
                ));
            }
        }
    }
    Ok(out)
}

/// Whether `name` is an identifier: `[A-Za-z_][A-Za-z0-9_$]*`.
pub(super) fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use sc_db::Db;
    use sc_frontend::exchange::build::ExBuilder;
    use sc_frontend::{FrontendKnobs, SlangKnobs};
    use sc_kernel::{Ctx, Job};
    use sc_word::{Role, WORD, WORD_GOLDEN, WordIr, WordKnobs};

    use super::*;

    /// A context with the knobs of the frontend and the Word IR at their defaults.
    fn ctx() -> Ctx {
        let mut c = Ctx::new(Db::new());
        for d in FrontendKnobs::defs()
            .into_iter()
            .chain(SlangKnobs::defs())
            .chain(WordKnobs::defs())
            .chain(sc_synth::SynthKnobs::defs())
            .chain(sc_synth::RunSelfCheck::defs())
            .chain(sc_synth::WordPassKnobs::defs())
            .chain(sc_sat::SatKnobs::defs())
        {
            c.env.knobs.insert(d.name, d.default);
        }
        c
    }

    /// What the worker would answer: two modules, `a` and its caller `top`.
    fn done() -> slang::Elaborated {
        let mut ex = ExBuilder::new();
        let bit = ex.bits(1, false, false);
        let mut leaf = ex.module("a");
        let (inp, out) = (leaf.input("x", bit), leaf.output("y", bit));
        let (lhs, rhs) = (leaf.refv(out), leaf.refv(inp));
        leaf.assign(lhs, rhs);
        let callee = leaf.done();
        let mut top = ex.module("top");
        let (inp, out) = (top.input("x", bit), top.output("y", bit));
        let (rin, rout) = (top.refv(inp), top.refv(out));
        top.inst("u", callee, &[Some(rin), Some(rout)]);
        top.done();
        slang::Elaborated {
            exchange: ex.finish(&[1]),
            diags: Vec::new(),
        }
    }

    /// An exchange of `defs` (a module of one bit each, by definition name) and `top`, which
    /// instantiates each of them once.
    fn exchange_of(defs: &[&str]) -> slang::Elaborated {
        let mut ex = ExBuilder::new();
        let bit = ex.bits(1, false, false);
        let mut callees = Vec::new();
        for name in defs {
            let mut leaf = ex.module(name);
            let (inp, out) = (leaf.input("x", bit), leaf.output("y", bit));
            let (lhs, rhs) = (leaf.refv(out), leaf.refv(inp));
            leaf.assign(lhs, rhs);
            callees.push(leaf.done());
        }
        let mut top = ex.module("top");
        let inp = top.input("x", bit);
        for (k, callee) in callees.iter().enumerate() {
            let out = top.output(&format!("y{k}"), bit);
            let (rin, rout) = (top.refv(inp), top.refv(out));
            top.inst(&format!("u{k}"), *callee, &[Some(rin), Some(rout)]);
        }
        top.done();
        slang::Elaborated {
            exchange: ex.finish(&[u32::try_from(defs.len()).unwrap()]),
            diags: Vec::new(),
        }
    }

    /// The parameter-set links of a run belong to that run: a second `elaborate` with a user
    /// module `a_1` and no parameter sets replaces them, and `a_1` is no set of `a`.
    #[test]
    fn elaborate_replaces_the_parameter_set_links_of_an_earlier_run() {
        let mut c = ctx();
        finish(&mut c, exchange_of(&["a", "a"]), b"bundle", &[], &|| Ok(())).unwrap();
        let first = c.db.snapshot().design;
        let rec = first.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
        assert_eq!(rec.parameter_sets(), [("a_1", "a")]);
        assert_eq!(rec.definition("a_1"), "a");
        finish(&mut c, exchange_of(&["a", "a_1"]), b"bundle", &[], &|| {
            Ok(())
        })
        .unwrap();
        let second = c.db.snapshot().design;
        let rec = second.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
        assert!(
            rec.parameter_sets().is_empty(),
            "{:?}",
            rec.parameter_sets()
        );
        assert_eq!(rec.definition("a_1"), "a_1");
        assert!(!sc_synth::is_module_of(Some(rec), "a_1", "a"));
    }

    #[test]
    fn black_box_entries_are_checked_and_reach_the_lowering() {
        let entry_ignoring =
            |module: &str, parameters: &[&str], ignore: &[&str], cell: &str| BlackBoxParam {
                module: module.to_owned(),
                parameters: parameters.iter().map(|p| (*p).to_owned()).collect(),
                ignore: ignore.iter().map(|p| (*p).to_owned()).collect(),
                cell: cell.to_owned(),
            };
        let entry = |module: &str, parameters: &[&str], cell: &str| {
            entry_ignoring(module, parameters, &[], cell)
        };
        let ok = black_boxes(&[entry("a", &["N=4", "S=\"x=y\""], "MEM")]).unwrap();
        assert_eq!(
            ok,
            [BlackBox {
                module: "a".to_owned(),
                parameters: vec![
                    ("N".to_owned(), "4".to_owned()),
                    ("S".to_owned(), "\"x=y\"".to_owned())
                ],
                ignore: Vec::new(),
                cell: "MEM".to_owned(),
            }]
        );
        for (bad, code, msg) in [
            (
                entry("1a", &[], "MEM"),
                "RTL0011",
                "black-box entry `1a` for cell `MEM` needs a module that is an identifier and a cell name",
            ),
            (
                entry("a", &[], ""),
                "RTL0011",
                "black-box entry `a` for cell `` needs a module that is an identifier and a cell name",
            ),
            (
                entry("a", &["N"], "MEM"),
                "RTL0011",
                "black-box parameter `N` is not `NAME=VALUE` with an identifier as NAME",
            ),
            (
                entry("a", &["N=4", "N=8"], "MEM"),
                "RTL0012",
                "black-box entry `a` for cell `MEM` names the parameter `N` twice",
            ),
            (
                entry_ignoring("a", &["N=4"], &["N"], "MEM"),
                "RTL0012",
                "black-box entry `a` for cell `MEM` names the parameter `N` twice",
            ),
            (
                entry_ignoring("a", &[], &["S", "S"], "MEM"),
                "RTL0012",
                "black-box entry `a` for cell `MEM` names the parameter `S` twice",
            ),
            (
                entry_ignoring("a", &[], &["1S"], "MEM"),
                "RTL0011",
                "black-box entry `a` for cell `MEM` ignores `1S`, which is not an identifier",
            ),
        ] {
            let d = black_boxes(&[bad]).unwrap_err();
            assert_eq!((d.code().as_str(), d.message.as_str()), (code, msg));
        }
        // The entries reach the lowering: `a` is a black box whose module has no parameter
        // `N` (`RTL0266`); nothing is committed.
        let mut c = ctx();
        let d = finish(&mut c, done(), b"bundle", &ok, &|| Ok(())).unwrap_err();
        assert_eq!(
            (d.code().as_str(), d.message.as_str()),
            (
                "RTL0266",
                "module `a` is a black box, but no black-box entry matches its parameters: no parameters"
            )
        );
        assert!(c.db.snapshot().design.ext::<WordIr>(&WORD).is_none());
    }

    #[test]
    fn the_help_gives_the_bounds_of_the_controls_check() {
        let b = sc_synth::ProofBudget::DEFAULT;
        let text = ElaborateCmd.meta().description;
        for want in [
            format!("at most {} selects", b.enumerate),
            format!("at most {} multiplexers", b.ops),
            format!("at most {} conflicts", b.conflicts),
        ] {
            assert!(text.contains(&want), "{want}");
        }
    }

    #[test]
    fn cancel_during_lowering_gives_the_cancel_code_and_commits_nothing() {
        // The checks run before the lowering, before each module, assignment, procedure,
        // instance and resolve, after the modules, before the verifier and before the commit: a
        // cancel at any of them fails the command with `KRN0003`.
        let total = Cell::new(0u32);
        finish(&mut ctx(), done(), b"bundle", &[], &|| {
            total.set(total.get() + 1);
            Ok(())
        })
        .unwrap();
        // 1 + (module, assignment, resolve) + (module, instance, resolve) + 1 + 2.
        assert_eq!(total.get(), 10);
        for at in 1..=total.get() {
            let mut c = ctx();
            let job = Job::default();
            let calls = Cell::new(0u32);
            let check = || {
                calls.set(calls.get() + 1);
                if calls.get() == at {
                    job.cancel();
                }
                job.check()
            };
            let d = finish(&mut c, done(), b"bundle", &[], &check).unwrap_err();
            assert_eq!(d.code().as_str(), "KRN0003", "cancel at check {at}");
            assert_eq!(calls.get(), at, "the command went on after the cancel");
            assert!(c.db.snapshot().design.ext::<WordIr>(&WORD).is_none());
            assert!(c.db.undo().is_err(), "a cancelled elaboration committed");
        }
        // Without a cancel the same exchange commits the Word IR.
        let mut c = ctx();
        let out = finish(&mut c, done(), b"bundle", &[], &|| Ok(())).unwrap();
        assert_eq!(out.tops, ["top"]);
        assert!(c.db.snapshot().design.ext::<WordIr>(&WORD).is_some());
    }

    #[test]
    fn elaborate_refuses_an_op_that_a_later_pass_makes() {
        use sc_word::{Ext, MaccTerm, OpSpec};
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let mut input = |name| {
            let op = ir
                .add_op(m, OpSpec::Input { name, width: 4 }, None, None)
                .unwrap();
            sc_word::ValueId::new(ir.op_results(op).start)
        };
        let (a, b) = (input("a"), input("b"));
        assert!(check_elaborated(&ir).is_ok());
        let term = |v| MaccTerm {
            sub: false,
            a: v,
            b: None,
            ext: Ext::None,
            shift: 0,
        };
        ir.add_op(
            m,
            OpSpec::Macc {
                terms: &[term(a), term(b)],
                width: 4,
            },
            None,
            None,
        )
        .unwrap();
        let d = check_elaborated(&ir).unwrap_err();
        assert_eq!(*d.code(), sc_word::codes::WRD0140);
        assert!(d.message.contains("macc"), "{}", d.message);
    }

    #[test]
    fn elaborate_writes_word_golden() {
        let mut c = ctx();
        finish(&mut c, done(), b"bundle", &[], &|| Ok(())).unwrap();
        let d = c.db.snapshot().design;
        let work = d.ext::<WordIr>(&WORD).unwrap();
        let golden = d.ext::<WordIr>(&WORD_GOLDEN).unwrap();
        assert_eq!(work.role(), Role::Working);
        assert_eq!(golden.role(), Role::Golden);
        assert!(golden.content_eq(&work.golden()));
        assert_eq!(golden.modules().len(), 2);
        // One undo removes both.
        c.db.undo().unwrap();
        let d = c.db.snapshot().design;
        assert!(d.ext::<WordIr>(&WORD).is_none());
        assert!(d.ext::<WordIr>(&WORD_GOLDEN).is_none());
    }

    /// Two modules that each drive an output with an unknown value of a four-state type, so the
    /// lowering makes an `undef` op in each.
    fn with_undefs() -> slang::Elaborated {
        let mut ex = ExBuilder::new();
        let bit4 = ex.bits(1, false, true);
        let mut leaf = ex.module("a");
        let out = leaf.output("y", bit4);
        let (lhs, rhs) = (leaf.refv(out), leaf.xconst(bit4, "0", "1", "0"));
        leaf.assign(lhs, rhs);
        let callee = leaf.done();
        let mut top = ex.module("top");
        let (o1, o2) = (top.output("y", bit4), top.output("z", bit4));
        let (rin, rout) = (top.refv(o1), top.refv(o2));
        top.inst("u", callee, &[Some(rin)]);
        let x = top.xconst(bit4, "0", "1", "0");
        top.assign(rout, x);
        top.done();
        slang::Elaborated {
            exchange: ex.finish(&[1]),
            diags: Vec::new(),
        }
    }

    #[test]
    fn elaborate_anchors_every_undef_before_the_frozen_copy_and_drops_old_records() {
        let mut c = ctx();
        // The records of an earlier run name ops of the old design.
        let mut t = c.db.begin();
        t.set_extension(Arc::new(sc_word::UndefRecords::default()))
            .unwrap();
        let _ = t.commit("old records");
        finish(&mut c, with_undefs(), b"bundle", &[], &|| Ok(())).unwrap();
        let d = c.db.snapshot().design;
        assert!(
            d.ext::<sc_word::UndefRecords>(&sc_word::UNDEF_RECORDS)
                .is_none()
        );
        let work = d.ext::<WordIr>(&WORD).unwrap();
        let golden = d.ext::<WordIr>(&WORD_GOLDEN).unwrap();
        let mut undefs = 0;
        for m in work.modules() {
            let mut bases = Vec::new();
            for op in work.ops_of(m) {
                let anchor = work.op_anchor(op);
                if work.op_kind(op) == sc_word::OpKind::Undef {
                    undefs += 1;
                    bases.push(anchor.expect("a live undef has an anchor").base);
                } else {
                    assert_eq!(anchor, None, "{op}");
                }
                // The frozen copy holds the same anchor on the same op.
                assert_eq!(golden.op_anchor(op), anchor, "{op}");
            }
            let n = bases.len();
            bases.sort_unstable();
            bases.dedup();
            assert_eq!(bases.len(), n, "a base is used twice in a module");
        }
        assert!(undefs >= 2, "the exchange made {undefs} undef ops");
    }

    /// The code of a source text: comments and the contents of string and char literals become
    /// spaces, so prose and messages do not count. Newlines stay.
    fn code_of(src: &str) -> String {
        let c: Vec<char> = src.chars().collect();
        let mut out = String::with_capacity(src.len());
        let blank = |ch: char| if ch == '\n' { '\n' } else { ' ' };
        let mut i = 0;
        while i < c.len() {
            let next = c.get(i + 1).copied();
            if c[i] == '/' && next == Some('/') {
                while i < c.len() && c[i] != '\n' {
                    out.push(' ');
                    i += 1;
                }
            } else if c[i] == '/' && next == Some('*') {
                let mut depth = 0;
                while i < c.len() {
                    if c[i] == '/' && c.get(i + 1) == Some(&'*') {
                        depth += 1;
                        out.push_str("  ");
                        i += 2;
                    } else if c[i] == '*' && c.get(i + 1) == Some(&'/') {
                        depth -= 1;
                        out.push_str("  ");
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        out.push(blank(c[i]));
                        i += 1;
                    }
                }
            } else if c[i] == '"' || (c[i] == 'r' && matches!(next, Some('"' | '#'))) {
                // A string, possibly raw with `#` marks.
                let raw = c[i] == 'r';
                let mut j = i + usize::from(raw);
                let mut hashes = 0;
                while raw && c.get(j) == Some(&'#') {
                    hashes += 1;
                    j += 1;
                }
                if c.get(j) != Some(&'"') {
                    out.push(c[i]);
                    i += 1;
                    continue;
                }
                out.extend(std::iter::repeat_n(' ', j + 1 - i));
                j += 1;
                while j < c.len() {
                    let closes = c[j] == '"' && (0..hashes).all(|k| c.get(j + 1 + k) == Some(&'#'));
                    if closes {
                        out.extend(std::iter::repeat_n(' ', 1 + hashes));
                        j += 1 + hashes;
                        break;
                    }
                    if !raw && c[j] == '\\' && j + 1 < c.len() {
                        out.push(' ');
                        out.push(blank(c[j + 1]));
                        j += 2;
                    } else {
                        out.push(blank(c[j]));
                        j += 1;
                    }
                }
                i = j;
            } else if c[i] == '\'' {
                // A char literal (`'x'`, `'\n'`); a lifetime has no closing quote.
                let end = if next == Some('\\') {
                    (i + 3..(i + 12).min(c.len())).find(|&k| c[k] == '\'')
                } else {
                    Some(i + 2).filter(|&k| c.get(k) == Some(&'\''))
                };
                if let Some(e) = end {
                    out.extend(std::iter::repeat_n(' ', e + 1 - i));
                    i = e + 1;
                } else {
                    out.push('\'');
                    i += 1;
                }
            } else {
                out.push(c[i]);
                i += 1;
            }
        }
        out
    }

    /// `code` without the items marked `#[cfg(test)]`: from the attribute to the end of the
    /// brace-matched body, or to the `;` of an item without a body.
    fn without_test_items(code: &str) -> String {
        const ATTR: &str = "#[cfg(test)]";
        let mut out = String::new();
        let mut rest = code;
        while let Some(at) = rest.find(ATTR) {
            out.push_str(&rest[..at]);
            let after = &rest[at + ATTR.len()..];
            let Some(stop) = after.find(['{', ';']) else {
                return out;
            };
            let mut end = stop + 1;
            if after.as_bytes()[stop] == b'{' {
                let mut depth = 1;
                for (k, ch) in after[end..].char_indices() {
                    match ch {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        end += k + 1;
                        break;
                    }
                }
            }
            rest = &after[end.min(after.len())..];
        }
        out.push_str(rest);
        out
    }

    /// Whether `path` is a file of tests: under a `tests` directory, `tests.rs` or `*_tests.rs`.
    fn is_test_file(path: &std::path::Path) -> bool {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        name == "tests.rs"
            || name.ends_with("_tests.rs")
            || path.components().any(|c| c.as_os_str() == "tests")
    }

    /// The files under `crates/*/src` whose shipped code makes or names the frozen copy of the
    /// Word IR (`.golden()`, `Role::Golden` or `WORD_GOLDEN`), in sorted order. Such a use can
    /// be a write however it is split over lines or wrapped in a helper, so every use counts.
    /// The checkpoint loader of `sc-word` is outside it, and so is the entry that lists the
    /// definition in the section registry of `sc-app`.
    fn golden_users(root: &std::path::Path, tokens: &[&str]) -> Vec<String> {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            entries.sort();
            for p in entries {
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|e| e == "rs") && !is_test_file(&p) {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        let mut crates: Vec<_> = std::fs::read_dir(root.join("crates"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        crates.sort();
        for c in crates {
            if c.join("src").is_dir() {
                walk(&c.join("src"), &mut files);
            }
        }
        let mut hits = Vec::new();
        for f in files {
            let rel = f.strip_prefix(root).unwrap().display().to_string();
            if rel.starts_with("crates/sc-word/src/") {
                continue;
            }
            let text = std::fs::read_to_string(&f).unwrap();
            let code = without_test_items(&code_of(&text)).replace("&sc_word::WORD_GOLDEN,", "");
            if tokens.iter().any(|t| code.contains(t)) {
                hits.push(rel);
            }
        }
        hits
    }

    fn root() -> std::path::PathBuf {
        std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..")
    }

    /// Only `elaborate` makes the frozen copy.
    #[test]
    fn only_elaborate_writes_golden() {
        assert_eq!(
            golden_users(&root(), &[".golden()", "Role::Golden"]),
            ["crates/sc-cmd-synth/src/elaborate.rs"]
        );
    }

    /// Only `synth.check`, `equiv.frontend`, the writers `io.write_word` and `io.write_lean`, and the stage `uniquify` (which reads the module names, to
    /// give no copy a golden name) name the extension in shipped code
    /// (`elaborate` makes the golden value with `.golden()`), and they only read it: they
    /// never open a transaction, set an extension or make a golden value.
    #[test]
    fn only_check_reads_golden_and_never_writes_it() {
        assert_eq!(
            golden_users(&root(), &["WORD_GOLDEN"]),
            [
                "crates/sc-app/src/equiv/frontend.rs",
                "crates/sc-cmd-io/src/word.rs",
                "crates/sc-cmd-synth/src/check.rs",
                "crates/sc-cmd-synth/src/golden_side.rs",
                "crates/sc-synth/src/uniquify.rs"
            ]
        );
        for file in [
            "crates/sc-cmd-synth/src/check.rs",
            "crates/sc-cmd-synth/src/golden_side.rs",
            "crates/sc-app/src/equiv/frontend.rs",
            "crates/sc-cmd-io/src/word.rs",
        ] {
            let text = std::fs::read_to_string(root().join(file)).unwrap();
            let code = without_test_items(&code_of(&text));
            for banned in [
                "set_extension",
                ".begin()",
                "commit(",
                ".golden()",
                "Role::Golden",
                "Txn",
            ] {
                assert!(!code.contains(banned), "{file} uses {banned}");
            }
        }
    }

    /// The request that the worker got is kept next to the frozen Word IR, byte for byte.
    #[test]
    fn the_request_bundle_is_recorded_with_the_golden() {
        let mut c = ctx();
        let bundle = b"{ \"z\": 1,\n \"a\": [2] }\n";
        finish(&mut c, done(), bundle, &[], &|| Ok(())).unwrap();
        let snap = c.db.snapshot();
        let rec = snap
            .design
            .ext::<ElabBundle>(&sc_frontend::elab_bundle::ELAB_BUNDLE)
            .unwrap();
        assert_eq!(rec.bytes(), bundle);
    }

    #[test]
    fn the_golden_scan_reads_code_only() {
        let src = "// WORD_GOLDEN\nlet a = \".golden()\"; let b = '\"'; /* Role::Golden */\n\
                   #[cfg(test)]\nmod t { fn f() { x.golden(); } }\nfn g() { y.golden() }\n";
        let code = without_test_items(&code_of(src));
        assert_eq!(code.matches(".golden()").count(), 1, "{code}");
        assert!(!code.contains("WORD_GOLDEN") && !code.contains("Role::Golden"));
    }
}
