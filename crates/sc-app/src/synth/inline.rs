//! `synth.inline`: with `hier.mode = flat`, every instance copied into the top, so that the
//! later steps see one body.
//!
//! The command builds the copy on the snapshot and opens its transaction only at the end, so a
//! refusal leaves the design as it was. Under `hier.mode = keep` it copies nothing.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::knob::Knobs as _;
use sc_bit::{BIT, BitIr};
use sc_kernel::Ctx;
use sc_synth::codes::{SYN0001, SYN1001, SYN1010};
use sc_synth::inline::{inline_flat, single_top};
use sc_synth::{HierKnobs, LogicOptKnobs, TOPS, Tops, applied_in, tops_in};
use sc_word::{WORD, WordIr};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(InlineCmd));
}

/// The parameters of `synth.inline`: none. The knobs `hier` and `logic_opt` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InlineParams {}

/// The output of `synth.inline`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Inlining {
    /// Whether the Bit IR was replaced by its flat copy (`hier.mode = flat`).
    pub inlined: bool,
    /// The occurrences of modules copied, the top included; 0 when nothing was copied.
    pub occurrences: u64,
    /// The modules of the Bit IR before.
    pub modules_before: u32,
    /// The modules of the Bit IR after.
    pub modules_after: u32,
    /// The nodes of the Bit IR before.
    pub nodes_before: u32,
    /// The nodes of the Bit IR after.
    pub nodes_after: u32,
}

struct InlineCmd;

fn n32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Command<Ctx> for InlineCmd {
    type Params = InlineParams;
    type Output = Inlining;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.inline",
            "Copy every instance into the top (hier.mode = flat)",
            CommandKind::Mutation,
            Stability::Experimental,
            &["hier", "logic_opt"],
            &[],
        )
        .with_description(
            "With `hier.mode = flat`, replaces the Bit IR by one module: the top with every instance copied into it, to any depth. The steps after it (`synth.logic_opt`, `synth.map`) see one body, so the window planner of the logic optimisation cuts across the former module boundaries. The name of a register or fixed cell is the instance path, a `/` and its name in its module; the ports of the top stay. Origins and datapath region tags are not carried: the copy is in scope 0 and has no region, so `logic_opt.region_cuts` has nothing to cut by. Under `hier.mode = keep`, the default, the command copies nothing and reports `inlined = false`.\n\n\
            The command refuses, each case with its own code, what the copy cannot do correctly: no single top (`SYN1002`), a keep boundary below the top (`SYN1003`), a tri-state port in a module of the tree (`SYN1004`), pin counts that do not match (`SYN1005`), an input that no port binds or a node with no copy (`SYN1006`), two elements with one flat name, for example a `/` in an escaped name that equals a path (`SYN1007`), a cell without outputs (`SYN1008`) and a loop through logic (`SYN1009`). Nothing is bound to the constant 0 silently. `hier.mode = flat` with `logic_opt.windows` off is `SYN1010`: the job of the logic optimisation would be the size of the design. The copy goes through the verifier (`SYN0001`). The design is as it was after any error.\n\n\
            The copy is serial and holds the flat design, one string per register and fixed cell (the name check) and a map per occurrence; it grows with the flat design. `synth.check` compares the netlist with the frozen design inlined by the same function.",
        )
        .with_examples(const { &[
            Example::flow(
                "Inline a design of one module (nothing to copy)",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "rtl.read"
params = { sources = ["crates/sc-app/help/data/unread_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "synth.elaborate"
params = { top = ["unread_reg"] }

[[step]]
path = "lower"
command = "synth.lower"

[[step]]
path = "inline"
command = "synth.inline"
"#,
            ),
        ]})
        .with_see_also(&["synth.remove_unread", "synth.logic_opt", "synth.check"])
        .with_diagnostics(&[
            "SYN0001", "SYN1001", "SYN1002", "SYN1003", "SYN1004", "SYN1005", "SYN1006",
            "SYN1007", "SYN1008", "SYN1009", "SYN1010",
        ])
        .with_undoable(true)
        .with_summary(&["synth.inline.occurrences", "synth.inline.nodes_after"])
        .with_facts(
            contract("synth.inline").requires,
            contract("synth.inline").provides,
            contract("synth.inline").invalidates,
        )
    }

    fn run(&self, ctx: &mut Ctx, _: InlineParams) -> Result<Inlining, Diagnostic> {
        let hier = HierKnobs::from_values(&ctx.env.knobs)?;
        let windows = LogicOptKnobs::from_values(&ctx.env.knobs)?.windows;
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(bit) = design.ext::<BitIr>(&BIT) else {
            return Err(Diagnostic::new(
                SYN1001,
                "the design holds no Bit IR: run `synth.lower` first",
            ));
        };
        let before = (n32(bit.modules().len()), bit.node_count());
        if hier.mode != "flat" {
            return Ok(Inlining {
                inlined: false,
                occurrences: 0,
                modules_before: before.0,
                modules_after: before.0,
                nodes_before: before.1,
                nodes_after: before.1,
            });
        }
        if !windows {
            return Err(Diagnostic::new(
                SYN1010,
                "`hier.mode = flat` needs `logic_opt.windows`: without it the logic optimisation would send the whole design as one job",
            ));
        }
        let word = design.ext::<WordIr>(&WORD);
        let tops = design.ext::<Tops>(&TOPS);
        let top_ids = word.map(|w| tops_in(bit, w, tops)).unwrap_or_default();
        let top = single_top(&top_ids)?;
        let kept = word.map(|w| applied_in(bit, w, tops)).unwrap_or_default();
        let (flat, stats) = inline_flat(bit, top, &kept)?;
        let verified = sc_bit::verify_with(&flat, &design.dp_regions, design.libs.as_deref());
        let bad: Vec<Diagnostic> = verified
            .diags
            .into_iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        if !bad.is_empty() {
            let n = bad.len();
            for d in bad {
                ctx.env.emit(d);
            }
            return Err(Diagnostic::new(
                SYN0001,
                format!("the result of pass synth.inline fails the verifier with {n} errors"),
            ));
        }
        let out = Inlining {
            inlined: true,
            occurrences: stats.occurrences,
            modules_before: before.0,
            modules_after: n32(flat.modules().len()),
            nodes_before: before.1,
            nodes_after: flat.node_count(),
        };
        #[allow(clippy::cast_precision_loss, reason = "the counts stay far below 2^52")]
        for (name, v) in [
            ("occurrences", out.occurrences as f64),
            ("nodes_before", f64::from(out.nodes_before)),
            ("nodes_after", f64::from(out.nodes_after)),
        ] {
            ctx.env
                .events
                .metric(None, &format!("synth.inline.{name}"), v);
        }
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(Arc::new(flat)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.inline");
        Ok(out)
    }
}
