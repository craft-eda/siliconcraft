//! `synth.lower`: the Word IR lowered to the Bit IR.
//!
//! The command reads the Word IR and the library set on the snapshot, lowers, verifies the
//! result and checks it against the reference evaluator, and only then opens its transaction,
//! so a failure of any step leaves the design as it was.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::{Code, Diagnostic, Severity};
use sc_api::knob::Knobs;
use sc_bit::{BitIr, NodeKind};
use sc_check::CheckKnobs;
use sc_kernel::{Ctx, TaskKey};
use sc_synth::codes::{SYN0001, SYN0005, SYN0006, SYN0109, SYN0110};
use sc_synth::lower::check::self_check;
use sc_synth::{
    DatapathKnobs, DontUse, LowerOpts, MatchLib, SynthKnobs, carriers, lower, take_controls,
};
use sc_word::{VerifyOptions, WORD, WordIr, verify};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(LowerCmd));
}

/// The parameters of `synth.lower`: none. The knobs `synth`, `datapath` and `check` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LowerParams {}

/// The output of `synth.lower`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Lowering {
    /// The number of Bit IR modules, one for each module that is not a library module.
    pub modules: u32,
    /// The number of AND nodes.
    pub and_nodes: u32,
    /// The number of XOR nodes.
    pub xor_nodes: u32,
    /// The number of flops.
    pub flops: u32,
    /// The number of latches.
    pub latches: u32,
    /// The number of clock gates.
    pub clock_gates: u32,
    /// The number of library cells that the RTL instantiates.
    pub cells: u32,
    /// The number of instances of modules.
    pub instances: u32,
    /// The number of tri-state port bits.
    pub tri_ports: u32,
}

struct LowerCmd;

/// The counts of a Bit IR.
fn counts(bit: &BitIr) -> Lowering {
    let mut out = Lowering {
        modules: 0,
        and_nodes: 0,
        xor_nodes: 0,
        flops: 0,
        latches: 0,
        clock_gates: 0,
        cells: 0,
        instances: 0,
        tri_ports: 0,
    };
    let n = |x: usize| u32::try_from(x).unwrap_or(u32::MAX);
    for m in bit.modules() {
        out.modules += 1;
        for node in bit.nodes_of(m) {
            let slot = match bit.node_kind(node) {
                NodeKind::And => &mut out.and_nodes,
                NodeKind::Xor => &mut out.xor_nodes,
                NodeKind::Dff => &mut out.flops,
                NodeKind::Latch => &mut out.latches,
                NodeKind::ClockGate => &mut out.clock_gates,
                _ => continue,
            };
            *slot += 1;
        }
        out.cells += n(bit.cells_of(m).len());
        out.instances += n(bit.insts_of(m).len());
        out.tri_ports += n(bit.tris_of(m).len());
    }
    out
}

/// Emits the errors of a verifier report and gives the error `code` that summarises them.
/// Warnings and notes of the report are not an error.
fn refuse(ctx: &mut Ctx, diags: Vec<Diagnostic>, code: Code, side: &str) -> Result<(), Diagnostic> {
    let bad: Vec<Diagnostic> = diags
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    if bad.is_empty() {
        return Ok(());
    }
    let n = bad.len();
    for d in bad {
        ctx.env.emit(d);
    }
    Err(Diagnostic::new(
        code,
        format!("the {side} of pass synth.lower fails the verifier with {n} errors"),
    ))
}

/// Records the counts as metrics.
fn record(ctx: &mut Ctx, out: &Lowering) {
    for (name, v) in [
        ("modules", out.modules),
        ("and_nodes", out.and_nodes),
        ("xor_nodes", out.xor_nodes),
        ("flops", out.flops),
        ("latches", out.latches),
        ("clock_gates", out.clock_gates),
        ("cells", out.cells),
        ("instances", out.instances),
        ("tri_ports", out.tri_ports),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.lower.{name}"), f64::from(v));
    }
}

impl Command<Ctx> for LowerCmd {
    type Params = LowerParams;
    type Output = Lowering;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.lower",
            "Lower the Word IR to the Bit IR",
            CommandKind::Mutation,
            Stability::Experimental,
            &["synth", "datapath", "check"],
            &[],
        )
        .with_description(
            "Lowers the Word IR of the design to the Bit IR: one module for each module that is not a library module, with the same name and one port per bit. A module is lowered after the modules it instantiates.\n\n\
            The rules: constants and `slice`, `concat`, `replicate`, `zext` and `sext` make no node. `and`, `or` and `xor` of any number of operands, and the reductions, are balanced trees. `mux` is `(s & t) | (!s & f)` per bit. `onehot_mux` is the OR of the data ANDed with their select bits. `dontcare` takes 0 (`SYN0102`, one note per module). A register is one named flop per bit, a latch one named latch per bit and a clock gate one named element. Before the rules, a copy of the Word IR takes the hold multiplexers of each register (`mux(s, x, q)` with `q` the register itself) as its enable and a branch to a constant as its synchronous reset, in the priority the multiplexers give, where a usable flop of the library can carry the control, so the flop carries them and `synth.map` chooses how to build them; a control that no flop can carry stays in the data for the logic optimisation; the counts are the metrics `synth.lower.reg_controls.*`. The name is the declared name of the bit, such as `q[5]`. An instance of a library cell is a fixed cell whose pins are named by their index in the master. A `tristate` that drives an output port is a tri-state port node on the smallest usable cell with a three-state output (`SYN0103` when there is none). Any other `tristate` is `SYN0105`. `add` of two operands, `sub` and `neg` are one Brent-Kung adder (`a - b` is `a + !b + 1`). `icmp` is an XOR and a balanced OR for equality and the carry of `a - b` for the orderings, with the overflow correction for the signed ones. `shl`, `shru` and `shrs` are a logarithmic barrel shifter, and an amount at or above the width gives 0, or the sign fill for `shrs`. `add` of more than two operands and `mul` are a Dadda counter tree of full and half adders followed by the Brent-Kung adder; a product of two sign extensions is a Baugh-Wooley array and a constant factor is a sum of shifts by canonical signed digits. `divu`, `divs`, `modu` and `mods` are a slice or a shift for a power of two and a restoring array otherwise; a divisor that is the constant 0 gives 0 (`SYN0113`). An op without a rule is `SYN0101`. Every node carries the datapath region tag of its op.\n\n\
            With `synth.self_check` on, which is the default, the result is compared with the Word IR of the design (before the controls were taken) by the reference evaluator on `check.sim_words` words of 64 random patterns for each module, on the care bits of the evaluator. A difference is `CHK0001`. This is a check of our own work; sign-off is the external checker. The command fails on any error and leaves the design as it was.",
        )
        .with_examples(const { &[
            Example::flow(
                "Lower a register behind a select",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "rtl.read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "synth.elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synth.lower"
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["synth.elaborate", "lib.load"])
        .with_diagnostics(&[
            "SYN0001", "SYN0005", "SYN0006", "SYN0101", "SYN0102", "SYN0103", "SYN0105",
            "SYN0106", "SYN0107", "SYN0108", "SYN0109", "SYN0110", "SYN0111", "SYN0112", "SYN0113",
            "SYN0303", "SYN0304",
            "CHK0001",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_summary(&["synth.lower.flops", "synth.lower.and_nodes"])
        .with_facts(
            contract("synth.lower").requires,
            contract("synth.lower").provides,
            contract("synth.lower").invalidates,
        )
    }

    fn run(&self, ctx: &mut Ctx, _: LowerParams) -> Result<Lowering, Diagnostic> {
        let synth = SynthKnobs::from_values(&ctx.env.knobs)?;
        let datapath = DatapathKnobs::from_values(&ctx.env.knobs)?;
        let check = CheckKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(word) = design.ext::<WordIr>(&WORD) else {
            return Err(Diagnostic::new(
                SYN0109,
                "the design holds no Word IR: run `synth.elaborate` first",
            ));
        };
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                SYN0110,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let report = verify(word, &design.dp_regions, &VerifyOptions::structural(0));
        refuse(ctx, report.diags, SYN0006, "input")?;
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
        };
        // The hold multiplexers and synchronous resets become register controls on a copy;
        // the self-check below compares the Bit IR with the Word IR before that step.
        let (controlled, controls) = take_controls(word, &carriers(&lib))?;
        let lowered = match lower(&controlled, libs, &lib, &LowerOpts { datapath }) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "lowering")),
        };
        ctx.env.job.check()?;
        let report = sc_bit::verify(&lowered.bit, &design.dp_regions);
        refuse(ctx, report.diags, SYN0001, "result")?;
        let out = counts(&lowered.bit);
        let ops: u64 = word
            .modules()
            .into_iter()
            .filter(|m| !word.is_library(*m))
            .map(|m| word.ops_of(m).len() as u64)
            .sum();
        ctx.env.job.charge(ops.max(1))?;
        if synth.self_check {
            let words = u32::try_from(check.sim_words).unwrap_or(u32::MAX);
            ctx.env
                .job
                .charge(ops.max(1).saturating_mul(u64::from(words) * 64))?;
            let seed = ctx.env.rng(TaskKey(0)).next_u64();
            let found = self_check(word, &lowered, words, seed)?;
            if !found.is_empty() {
                return Err(fail(ctx, found, "checking the lowering"));
            }
        } else {
            ctx.env.emit(Diagnostic::new(
                SYN0005,
                "pass synth.lower was not compared with its input",
            ));
        }
        record(ctx, &out);
        for (name, v) in [
            ("reg_controls.registers", u64::from(controls.registers)),
            ("reg_controls.holds", u64::from(controls.holds)),
            ("reg_controls.resets", u64::from(controls.resets)),
            (
                "reg_controls.resets_under_enable",
                u64::from(controls.resets_under_enable),
            ),
            ("reg_controls.bits", controls.bits),
        ] {
            #[allow(clippy::cast_precision_loss, reason = "a count, far below 2^52")]
            ctx.env
                .events
                .metric(None, &format!("synth.lower.{name}"), v as f64);
        }
        for d in lowered.diags {
            ctx.env.emit(d);
        }
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(Arc::new(lowered.bit)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.lower");
        Ok(out)
    }
}
