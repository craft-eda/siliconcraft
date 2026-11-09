//! `synth.keep_boundary`: marks a module as a boundary that synthesis does not cross.
//!
//! The marker is the one of `design.keep` (a block). With `db = false` the module is marked for
//! synthesis only (`sc_synth::Tops::with_kept`) and the database marker is not touched.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_db::Keep;
use sc_kernel::Ctx;
use sc_synth::codes::{SYN0801, SYN0802};
use sc_synth::{TOPS, Tops};
use sc_word::{WORD, WordIr};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(KeepBoundaryCmd));
}

fn yes() -> bool {
    true
}

/// The parameters of `synth.keep_boundary`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeepBoundaryParams {
    /// The module to keep. A copy made by `design.uniquify` marks the definition it was made
    /// from.
    pub module: String,
    /// Set the marker of `design.keep` (a block) in the database too. With `false` the module
    /// is marked for synthesis only and the database marker is not changed.
    #[serde(default = "yes")]
    pub db: bool,
}

/// The output of `synth.keep_boundary`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct KeptBoundary {
    /// The module that is marked.
    pub module: String,
    /// Whether the marker of the database was set.
    pub db: bool,
}

struct KeepBoundaryCmd;

impl Command<Ctx> for KeepBoundaryCmd {
    type Params = KeepBoundaryParams;
    type Output = KeptBoundary;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.keep_boundary",
            "Mark a module as a boundary that synthesis does not cross",
            CommandKind::Mutation,
            Stability::Experimental,
            &["synth"],
            &[],
        )
        .with_description(
            "Marks the module as a keep boundary, the same marker as `design.keep` with the kind `block`. Synthesis does not cross a kept module: no constant, equality or unread fact passes its ports in either direction (`synth.lower` and `synth.remove_unread`, and `synth.check`, which reads the same rule), and the logic optimisation works inside it as in any module. Its ports and their names stay. Nothing is kept unless this command or `design.keep` asks for it.\n\n\
            With `db = false` the module is marked for synthesis only: the database marker is left as it was. The command names the module in the Word IR, so it runs after `synth.elaborate` and before `synth.lower`; a Bit IR made before it is not changed, and the command invalidates it. A later `synth.elaborate` clears the synthesis-only marks. `synth.lower` applies the marks that exist when it runs, and the later passes and `synth.check` use that set, so a mark made after `synth.lower` needs a new `synth.lower`.",
        )
        .with_examples(const { &[
            Example::flow(
                "Keep a module out of the constant propagation",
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
path = "keep"
command = "synth.keep_boundary"
params = { module = "unread_reg", db = false }
"#,
            ),
        ]})
        .with_see_also(&["design.keep", "synth.lower", "synth.remove_unread"])
        .with_diagnostics(&["SYN0801", "SYN0802", "DB0027"])
        .with_plain_strings(&["module"])
        .with_undoable(true)
        .with_facts(
            contract("synth.keep_boundary").requires,
            contract("synth.keep_boundary").provides,
            contract("synth.keep_boundary").invalidates,
        )
    }

    fn run(&self, ctx: &mut Ctx, p: KeepBoundaryParams) -> Result<KeptBoundary, Diagnostic> {
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(word) = design.ext::<WordIr>(&WORD) else {
            return Err(Diagnostic::new(
                SYN0801,
                "the design holds no Word IR: run `synth.elaborate` first",
            ));
        };
        let Some(id) = word
            .modules()
            .into_iter()
            .find(|&m| word.module_name(m) == p.module)
        else {
            return Err(Diagnostic::new(
                SYN0802,
                format!("the Word IR has no module {}", p.module),
            ));
        };
        let has_module = design
            .ext::<sc_db::HierRecord>(&sc_db::HIER)
            .is_none_or(|h| h.keep_of(&p.module).is_none())
            && (0..design.modules.len()).any(|m| {
                *design.modules.alive.get(m) && ctx.db.name(*design.modules.name.get(m)) == p.module
            });
        let mut t = ctx.db.begin();
        // The synthesis mark is always set: in the RTL flow the database has no module yet.
        let old = design.ext::<Tops>(&TOPS).cloned().unwrap_or_default();
        let mut kept = old.kept();
        kept.push(id.raw());
        t.set_extension(Arc::new(old.with_kept(&kept)))
            .map_err(Diagnostic::from)?;
        if p.db {
            // The database marker is set where the database has the module, and an existing
            // marker (a `mib` guards its copies) is never replaced.
            if has_module {
                sc_db::set_keep(&mut t, &p.module, Some(Keep::Block)).map_err(Diagnostic::from)?;
            }
        }
        let _ = t.commit("synth.keep_boundary");
        Ok(KeptBoundary {
            module: p.module,
            db: p.db,
        })
    }
}
