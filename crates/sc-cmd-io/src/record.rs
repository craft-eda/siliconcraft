//! `io.write_equiv_record`: the register facts that synthesis applied, as the file
//! `equiv-record` for sign-off (`equiv.netlist` with `record`).

use std::collections::HashSet;
use std::fmt::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_format::IO0002;
use sc_kernel::Ctx;
use sc_synth::{EQUIV_RECORD, EquivRecord, RecordKind, RecordRow};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(WriteRecordCmd));
}

/// The parameters of `io.write_equiv_record`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteRecordParams {
    /// The record file to write.
    pub out: String,
}

/// The output of `io.write_equiv_record`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct RecordWritten {
    /// The file written.
    pub out: String,
    /// The entries written, without repeats.
    pub entries: u64,
    /// The entries left out because a name cannot be written (empty, or with a space or a
    /// control character).
    pub unnamed: u64,
}

/// The text of the record and the counts: the header, then one line for each entry that can be
/// named, in the order of the record, without repeats. A register is named by its flat name on
/// the golden side. `O(entries)`.
#[must_use]
pub(crate) fn render(rows: &[RecordRow]) -> (String, u64, u64) {
    let nameable =
        |s: &str| !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || c.is_control());
    let mut text = String::from("equiv-record 1\n");
    let mut seen: HashSet<(u8, String, String)> = HashSet::new();
    let (mut entries, mut unnamed) = (0u64, 0u64);
    for r in rows {
        let (a, b) = (r.a.as_str(), r.b.as_str());
        let rel = matches!(r.kind, RecordKind::Same | RecordKind::Inverted);
        if !nameable(a) || (rel && !nameable(b)) {
            unnamed += 1;
            continue;
        }
        let tag = match r.kind {
            RecordKind::Zero => 0u8,
            RecordKind::One => 1,
            RecordKind::Same => 2,
            RecordKind::Inverted => 3,
        };
        if !seen.insert((tag, a.to_owned(), b.to_owned())) {
            continue;
        }
        entries += 1;
        let _ = match r.kind {
            RecordKind::Zero => writeln!(text, "const {a} 0"),
            RecordKind::One => writeln!(text, "const {a} 1"),
            RecordKind::Same => writeln!(text, "merge {a} {b} same"),
            RecordKind::Inverted => writeln!(text, "merge {a} {b} inverted"),
        };
    }
    (text, entries, unnamed)
}

struct WriteRecordCmd;

impl Command<Ctx> for WriteRecordCmd {
    type Params = WriteRecordParams;
    type Output = RecordWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_equiv_record",
            "Write the register facts of synthesis for sign-off",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Writes the register facts that `synth.remove_unread` applied (a register that holds a constant, a register equal to another or to its complement) as the file `equiv-record` (see the format reference), for the `record` parameter of `equiv.netlist`. Each register is named by its flat name on the golden side (`/` between instances). A register in a module that is instantiated several times is written once for each occurrence. The file is untrusted input of the sign-off: its entries only propose lemmas, and each is proved like any other.\n\n\
            It changes no design state. A design with no record gives a file with the header only: `synth.remove_unread` records facts only with `synth.scorr` on (under `hier.mode = flat` or `shared`), and says so in a note (`SYN0608`) when it has facts it cannot name. `unnamed` counts the entries left out because a name cannot be written on one line.",
        )
        .with_examples(const { &[
            Example::flow(
                "Remove the registers that nothing reads and write the record",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "read"
params = { sources = ["crates/sc-app/help/data/unread_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "elaborate"
params = { top = ["unread_reg"] }

[[step]]
path = "lower"
command = "synthesize"
params = { from = "lower", to = "lower" }

[[step]]
path = "sweep"
command = "synthesize"
params = { from = "dce", to = "dce" }

[[step]]
path = "record"
command = "io.write_equiv_record"
params = { out = "out/help/equiv-record" }
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["synthesize", "equiv.netlist", "io.write_verilog"])
        .with_diagnostics(&["IO0002"])
        .with_outputs(&["out"])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteRecordParams) -> Result<RecordWritten, Diagnostic> {
        let snap = ctx.db.snapshot();
        let rows = snap
            .design
            .ext::<EquivRecord>(&EQUIV_RECORD)
            .map(EquivRecord::rows)
            .unwrap_or_default();
        let (text, entries, unnamed) = render(&rows);
        std::fs::write(&p.out, &text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.out)))?;
        Ok(RecordWritten {
            out: p.out,
            entries,
            unnamed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: RecordKind, a: &str, b: &str) -> RecordRow {
        RecordRow {
            kind,
            a: a.into(),
            b: b.into(),
        }
    }

    #[test]
    fn registers_are_written_by_their_golden_names_without_repeats() {
        let (t, n, u) = render(&[
            row(RecordKind::One, "u/q[3]", ""),
            row(RecordKind::One, "u/q[3]", ""),
            row(RecordKind::Inverted, "a", "b[0]"),
            row(RecordKind::Zero, "bad name", ""),
            row(RecordKind::Same, "a", ""),
        ]);
        assert_eq!(t, "equiv-record 1\nconst u/q[3] 1\nmerge a b[0] inverted\n");
        assert_eq!((n, u), (2, 2));
    }
}
