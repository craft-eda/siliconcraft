//! `io.write_word` and `io.write_lean`: the frozen Word IR as text, and as Lean 4 for proofs.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_format::IO0002;
use sc_kernel::Ctx;
use sc_word::{WORD_GOLDEN, WordIr};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes::WORD_NO_GOLDEN;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(WriteWordCmd));
    reg.add(Box::new(WriteLeanCmd));
}

/// The parameters of `io.write_word`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteWordParams {
    /// The file to write, in the text form of the Word IR (`.sw`).
    pub out: String,
}

/// The output of `io.write_word`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct WordWritten {
    /// The file written.
    pub out: String,
    /// The size of the text in bytes.
    pub bytes: u64,
}

struct WriteWordCmd;

impl Command<Ctx> for WriteWordCmd {
    type Params = WriteWordParams;
    type Output = WordWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_word",
            "Write the frozen Word IR as text",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Writes the frozen copy of the Word IR that `elaborate` made, in the canonical text form of the format reference (`.sw`). The text is what the equivalence tools and `io.write_lean` read. It changes no design state.",
        )
        .with_examples(const { &[
            Example::script(
                "Write the Word IR of a design",
                r"read -sources crates/sc-app/help/data/unread_reg.sv -compilation_unit single -label rtl
elaborate -top unread_reg -label elaborate
io.write_word -out out/help/unread_reg.sw -label word
",
            ).with_worker(),
        ]})
        .with_see_also(&["elaborate", "io.write_lean", "pass.run"])
        .with_diagnostics(&["APP1469", "IO0002"])
        .with_outputs(&["out"])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteWordParams) -> Result<WordWritten, Diagnostic> {
        let snap = ctx.db.snapshot();
        let Some(golden) = snap.design.ext::<WordIr>(&WORD_GOLDEN) else {
            return Err(Diagnostic::new(
                WORD_NO_GOLDEN,
                "the design holds no frozen Word IR: run `elaborate` first",
            ));
        };
        let text = sc_word::text::print(golden, &snap.design);
        std::fs::write(&p.out, &text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.out)))?;
        Ok(WordWritten {
            out: p.out,
            bytes: text.len() as u64,
        })
    }
}

/// The parameters of `io.write_lean`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteLeanParams {
    /// The top module.
    pub top: String,
    /// The Lean file to write.
    pub out: String,
    /// A Word IR text file (`.sw`) to export instead of the frozen Word IR of the design.
    pub word: Option<String>,
}

/// The output of `io.write_lean`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct LeanWritten {
    /// The file written.
    pub out: String,
    /// The size of the Lean text in bytes.
    pub bytes: u64,
}

struct WriteLeanCmd;

impl Command<Ctx> for WriteLeanCmd {
    type Params = WriteLeanParams;
    type Output = LeanWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_lean",
            "Write the Word IR as Lean 4 for proofs",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["word"],
        )
        .with_description(
            "Exports the top module and the modules it instantiates as one Lean 4 file. Each module is a namespace with the structures `Inputs`, `State`, `Free` and `Outputs` and a function `step` of one clock period that calls one function of the Lean library `ScWord` (`crates/sc-word-lean/lean`) for each op. Every free value of the format reference (an `undef`, an index past the end, a division by zero, a `onehot_mux` that is not one-hot, a `tristate` that is off) is a field of `Free`, so a proof holds for all of them; the initial state is the argument of `step`.\n\n\
            Without `word` the command exports the frozen Word IR that `elaborate` made; with `word` it reads that Word IR text file instead (no design needed). A `clock_gate`, an `inout` port and an instance of a library cell are refused (`WLN0002`, `WLN0004`, `WLN0005`), and so is a design with more than one clock (`WLN0006`). It changes no design state.",
        )
        .with_examples(const { &[
            Example::script(
                "Export a design to Lean",
                r"read -sources crates/sc-app/help/data/unread_reg.sv -compilation_unit single -label rtl
elaborate -top unread_reg -label elaborate
io.write_lean -top unread_reg -out out/help/unread_reg.lean -label lean
",
            ).with_worker(),
        ]})
        .with_see_also(&["io.write_word", "elaborate"])
        .with_diagnostics(&[
            "APP1469", "IO0002", "WLN0001", "WLN0002", "WLN0003", "WLN0004", "WLN0005", "WLN0006",
        ])
        .with_plain_strings(&["top"])
        .with_outputs(&["out"])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteLeanParams) -> Result<LeanWritten, Diagnostic> {
        let exported = if let Some(path) = &p.word {
            let text = std::fs::read_to_string(path)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {path}: {e}")))?;
            sc_word_lean::export_text(&text, path, &p.top)
        } else {
            let snap = ctx.db.snapshot();
            let Some(golden) = snap.design.ext::<WordIr>(&WORD_GOLDEN) else {
                return Err(Diagnostic::new(
                    WORD_NO_GOLDEN,
                    "the design holds no frozen Word IR: run `elaborate` first, or give `word`",
                ));
            };
            sc_word_lean::export(golden, &p.top)
        };
        let text = exported.map_err(|mut ds| {
            let first = ds.remove(0);
            first.with_related(&ds)
        })?;
        std::fs::write(&p.out, &text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.out)))?;
        Ok(LeanWritten {
            out: p.out,
            bytes: text.len() as u64,
        })
    }
}
