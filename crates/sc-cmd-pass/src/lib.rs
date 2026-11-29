//! The generic pass commands, `pass.word` and `pass.bit`.
//!
//! Each reads an IR text, runs a pipeline written as in the `pipeline` key of a flow step through
//! `sc_synth::host` and prints the canonical text. The pass tests of `sc-synth` and `sc-logic`
//! run the same host code directly and do not go through these commands.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::{Code, CodeInfo, Diagnostic};
use sc_kernel::Ctx;
use sc_pass::Pipeline as PipelineText;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `pass.word` or `pass.bit` cannot read its input file.
pub const PASS_READ: Code = Code::error("PCM0001");
/// `pass.word` or `pass.bit` cannot write its output file.
pub const PASS_WRITE: Code = Code::error("PCM0002");
/// The IR text failed to read without a diagnostic.
pub const PASS_SILENT: Code = Code::error("PCM0003");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: PASS_READ,
        summary: "a pass command cannot read its input file",
        explanation: "`pass.word` and `pass.bit` read the IR text from the file of `path`. The file does not exist, is not readable or is not UTF-8 text. The message names the file and the cause. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: PASS_WRITE,
        summary: "a pass command cannot write its output file",
        explanation: "`pass.word` and `pass.bit` ran the pipeline, but the file of `out` cannot be written. The message names the file and the cause. The result is lost. Severity: error.",
    },
    CodeInfo {
        code: PASS_SILENT,
        summary: "an IR text failed to read without a diagnostic",
        explanation: "The reader of the IR text of `pass.word` or `pass.bit` failed and returned no diagnostic. This is an internal error: a reader must explain every failure. Report it with the input. Severity: error.",
    },
];

/// Adds the generic pass commands, `pass.word` and `pass.bit`. Each reads an IR text, runs the
/// pipeline of its `pipeline` param through `sc_synth::host` and prints the canonical text.
pub fn add_pass_commands(reg: &mut dyn sc_api::command::Registry<Ctx>) {
    reg.add(Box::new(PassWordCmd));
    reg.add(Box::new(PassBitCmd));
}

/// The parameters of `pass.word` and `pass.bit`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PassParams {
    /// The file with the IR text.
    pub path: String,
    /// The pipeline, written as in the `pipeline` key of a flow step, such as `word(narrow)`.
    pub pipeline: String,
    /// Where to write the canonical text of the result. Without it the text is in the output.
    pub out: Option<String>,
}

/// The output of `pass.word` and `pass.bit`.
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

/// The first diagnostic of a failed read.
fn first_of(ds: Vec<Diagnostic>) -> Diagnostic {
    ds.into_iter().next().unwrap_or_else(|| {
        Diagnostic::new(
            PASS_SILENT,
            "the IR text failed to read without a diagnostic".to_owned(),
        )
    })
}

struct PassWordCmd;

impl Command<Ctx> for PassWordCmd {
    type Params = PassParams;
    type Output = PassRan;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "pass.word",
            "Run a pipeline of Word IR passes on a text and print the result",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["path"],
        )
        .with_description(
            "Reads the canonical text of a Word IR (`formats/word-text`), runs the passes of `pipeline` on it one after the other and prints the canonical text of the result. Each pass runs as in a flow: its input and result are verified and its self-check runs.\n\n\
            The pipeline is written as in the `pipeline` key of a flow step: `word(canonicalise, narrow)`. The passes are `canonicalise`, `narrow` and `value_numbering`. `canonicalise` takes a boolean option for each compare rule (`arms`, `decoders`, `min_max`, `sub_compare`, `add_eq`, `add_eq_shared`, `add_ult`), `narrow` takes `facts`. A nest is refused.\n\n\
            It does not use the design of the session. The pass tests use it on the files under `tests/passes/`; see the contributing page \"Writing pass tests\".",
        )
        .with_examples(const { &[Example::command(
            "Narrow the sum of a text",
            "pass word --path crates/sc-app/help/data/narrow.sw --pipeline 'word(narrow)'",
        )] })
        .with_see_also(&["pass.bit"])
        .with_diagnostics(&[
            "PCM0001", "PCM0002", "SYN1501", "SYN1502", "SYN1503", "SYN1504", "SYN1505",
            "SYN0001", "SYN0002", "SYN0006", "WRD0201", "PCM0003",
        ])
        .with_outputs(&["out"])
        .with_plain_strings(&["pipeline"])
    }

    fn run(&self, _: &mut Ctx, p: PassParams) -> Result<PassRan, Diagnostic> {
        let text = read_input(&p.path)?;
        let mut word = sc_synth::host::WordText::read(&text, &p.path).map_err(first_of)?;
        sc_synth::host::run_word(&mut word, &p.pipeline, None)?;
        finish(&p, word.print())
    }
}

struct PassBitCmd;

impl Command<Ctx> for PassBitCmd {
    type Params = PassParams;
    type Output = PassRan;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "pass.bit",
            "Run a pipeline of Bit IR passes on a text and print the result",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["path"],
        )
        .with_description(
            "Reads the text of a Bit IR (`design/frontend-and-synthesis/bit-ir`), runs the passes of `pipeline` on it and prints the canonical text of the result. Each pass runs as in a flow, with its self-check.\n\n\
            The pipeline is written as in the `pipeline` key of a flow step: `bit(remove_unread)`. The pass is `remove_unread`; it takes no option. The tops are the modules that nothing instantiates, and no module is kept. A nest is refused.\n\n\
            It does not use the design of the session. The pass tests use it on the files under `tests/passes/`; see the contributing page \"Writing pass tests\".",
        )
        .with_examples(const { &[Example::command(
            "Remove the register that nothing reads",
            "pass bit --path crates/sc-app/help/data/unread.sb --pipeline 'bit(remove_unread)'",
        )] })
        .with_see_also(&["pass.word"])
        .with_diagnostics(&[
            "PCM0001", "PCM0002", "SYN1501", "SYN1502", "SYN1503", "SYN1504", "SYN1505",
            "SYN0001", "SYN0006", "BIT0601", "PCM0003",
        ])
        .with_outputs(&["out"])
        .with_plain_strings(&["pipeline"])
    }

    fn run(&self, _: &mut Ctx, p: PassParams) -> Result<PassRan, Diagnostic> {
        let text = read_input(&p.path)?;
        let mut bit = sc_synth::host::BitText::read(&text, &p.path).map_err(first_of)?;
        sc_synth::host::run_bit(&mut bit, &p.pipeline, None)?;
        finish(&p, bit.print())
    }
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
        let mut ctx = Ctx::new(sc_db::Db::new());
        let err = PassWordCmd
            .run(&mut ctx, params("/nonexistent/x.sw", "word(narrow)"))
            .expect_err("no such file");
        assert_eq!(err.code().as_str(), "PCM0001");
        assert!(err.message.contains("/nonexistent/x.sw"), "{}", err.message);
    }
}
