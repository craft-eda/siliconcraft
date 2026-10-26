//! `synth.elaborate`: the slang worker, the exchange check and the lowering to the Word IR.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::knob::Knobs;
use sc_frontend::codes::{NO_RTL, NO_TOP, PARAM_OVERRIDE};
use sc_frontend::lower::{LowerOptions, lower};
use sc_frontend::rtl::{RTL, Rtl};
use sc_frontend::slang;
use sc_kernel::Ctx;
use sc_word::{VerifyOptions, WordKnobs, verify};
use sc_worker::WorkerEnv;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(ElaborateCmd));
}

/// The parameters of `synth.elaborate`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ElaborateParams {
    /// The top modules. At least one.
    pub top: Vec<String>,
    /// Parameter overrides of the top modules, each `NAME=VALUE`.
    #[serde(default)]
    pub parameters: Vec<String>,
}

/// The output of `synth.elaborate`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Elaborated {
    /// The number of Word modules made, library modules included.
    pub modules: u32,
    /// The number of ops in all Word modules.
    pub ops: u32,
    /// The names of the Word modules of the top modules.
    pub tops: Vec<String>,
}

struct ElaborateCmd;

impl Command<Ctx> for ElaborateCmd {
    type Params = ElaborateParams;
    type Output = Elaborated;

    fn meta(&self) -> CommandMeta {
        const DOC: &str = "Elaborates the RTL of the design with the slang worker, checks the exchange and lowers it to the Word IR (modules with their drivers, registers, latches and instances; unpacked arrays become registers and muxes). Instances of modules that the RTL does not define call library cells of the loaded library set. Any error fails the command and leaves the design as it was; warnings and notes are reported.";
        CommandMeta::new(
            "synth.elaborate",
            DOC,
            CommandKind::Mutation,
            Stability::Experimental,
            &["frontend", "worker", "word"],
            &[],
        )
        .with_undoable(true)
        .with_cancellable(true)
        .with_facts(
            contract("synth.elaborate").requires,
            contract("synth.elaborate").provides,
            contract("synth.elaborate").invalidates,
        )
        .with_plain_strings(&["top", "parameters"])
    }

    fn run(&self, ctx: &mut Ctx, p: ElaborateParams) -> Result<Elaborated, Diagnostic> {
        if p.top.is_empty() || p.top.iter().any(String::is_empty) {
            return Err(Diagnostic::error(
                NO_TOP,
                if p.top.is_empty() {
                    "no top module is given: name at least one in `top`"
                } else {
                    "a top module name is empty"
                },
            ));
        }
        let mut params = Vec::new();
        for o in &p.parameters {
            match o.split_once('=') {
                Some((n, v)) if is_identifier(n) => params.push((n.to_owned(), v.to_owned())),
                _ => {
                    return Err(Diagnostic::error(
                        PARAM_OVERRIDE,
                        format!(
                            "parameter override `{o}` is not `NAME=VALUE` with an identifier as NAME"
                        ),
                    ));
                }
            }
        }
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(rtl) = design.ext::<Rtl>(&RTL) else {
            return Err(Diagnostic::error(
                NO_RTL,
                "the design holds no RTL sources: run `rtl.read` first",
            ));
        };
        let wenv = WorkerEnv::of(&ctx.env)?;
        let opts = LowerOptions::from_knobs(&ctx.env.knobs)?;
        let word = WordKnobs::from_values(&ctx.env.knobs)?;
        let onehot = u64::try_from(word.onehot_conflicts).unwrap_or(0);
        let done = slang::elaborate(&wenv, rtl, &p.top, &params);
        let mut diags = Vec::new();
        let done = match done {
            Ok(d) => d,
            Err(d) => return Err(fail(ctx, d, "elaborating")),
        };
        diags.extend(done.diags);
        let lowered = match lower(&done.exchange, &opts, design.libs.as_deref()) {
            Ok(l) => l,
            Err(mut d) => {
                diags.append(&mut d);
                return Err(fail(ctx, diags, "elaborating"));
            }
        };
        diags.extend(lowered.diags);
        let report = verify(
            &lowered.ir,
            &design.dp_regions,
            &VerifyOptions::structural(onehot),
        );
        diags.extend(report.diags);
        if diags.iter().any(|d| d.severity == Severity::Error) {
            return Err(fail(ctx, diags, "elaborating"));
        }
        let ir = lowered.ir;
        let modules = ir.modules();
        let op_total: usize = modules.iter().map(|m| ir.ops_of(*m).len()).sum();
        let tops = lowered
            .tops
            .iter()
            .map(|m| ir.module_name(*m).to_owned())
            .collect();
        let out = Elaborated {
            modules: u32::try_from(modules.len()).unwrap_or(u32::MAX),
            ops: u32::try_from(op_total).unwrap_or(u32::MAX),
            tops,
        };
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(Arc::new(ir)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.elaborate");
        for d in diags {
            ctx.env.emit(d);
        }
        Ok(out)
    }
}

/// Whether `name` is an identifier: `[A-Za-z_][A-Za-z0-9_$]*`.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}
