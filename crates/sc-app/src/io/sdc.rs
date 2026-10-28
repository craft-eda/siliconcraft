//! `io.read_sdc`: reads SDC files into the constraint model.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_io::sdc;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(ReadSdcCmd));
}

/// The parameters of `io.read_sdc`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadSdcParams {
    /// The SDC files, read in this order.
    pub files: Vec<String>,
}

/// The output of `io.read_sdc`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SdcRead {
    /// The number of constraint commands stored.
    pub commands: u32,
    /// The number of uses of constructs the reader ignores with a note.
    pub ignored: u32,
    /// The number of uses of commands the reader skips with a warning because skipping them
    /// can make timing optimistic.
    pub warned: u32,
}

struct ReadSdcCmd;

impl Command<Ctx> for ReadSdcCmd {
    type Params = ReadSdcParams;
    type Output = SdcRead;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_sdc",
            "Read SDC constraint files",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["files"],
        )
        .with_description(
            "Reads SDC files into the design as typed constraint commands, in the order given. Object queries such as `get_ports` stay unresolved here. The timing commands resolve them against the netlist later.\n\n\
            Constructs the reader ignores are notes. A command that the reader skips although that can make timing optimistic is a warning (`SDC0015`).\n\n\
            If any file fails, the design is unchanged. The notes and warnings of the files read before the failure are still reported.",
        )
        .with_examples(const { &[
            Example::flow(
                "Read the constraints of a small design",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }
"#,
            ),
        ]})
        .with_see_also(&["timing.report", "io.read_verilog"])
        .with_diagnostics(&["IO0002", "SDC0001", "SDC0002", "SDC0003", "SDC0004", "SDC0015"])
        .with_undoable(true)
        .with_facts(&[], &[Fact::Constraints], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: ReadSdcParams) -> Result<SdcRead, Diagnostic> {
        if p.files.is_empty() {
            return Err(Diagnostic::new(
                sc_api::diag::API0001,
                "`files` names no SDC file",
            ));
        }
        let mut t = ctx.db.begin();
        let mut commands = 0_u32;
        let mut ignored = 0_u64;
        let mut warned = 0_u64;
        let mut notes = Vec::new();
        let mut failure = None;
        for file in &p.files {
            let src = match std::fs::read(file) {
                Ok(s) => s,
                Err(e) => {
                    failure = Some(vec![Diagnostic::new(
                        sc_io::IO0002,
                        format!("cannot read `{file}`: {e}"),
                    )]);
                    break;
                }
            };
            match sdc::read(&src, file) {
                Ok((cmds, diags)) => {
                    for d in &diags {
                        let count = d.payload["count"].as_u64().unwrap_or(1);
                        if d.code() == sc_io::codes::SDC0003 {
                            ignored += count;
                        } else if d.code() == sc_io::codes::SDC0015 {
                            warned += count;
                        }
                    }
                    notes.extend(diags);
                    let n = u32::try_from(cmds.len()).unwrap_or(u32::MAX);
                    match t.add_constraints(file, cmds) {
                        Ok(_) => commands = commands.saturating_add(n),
                        Err(e) => {
                            failure = Some(vec![Diagnostic::from(e)]);
                            break;
                        }
                    }
                }
                Err(diags) => {
                    failure = Some(diags);
                    break;
                }
            }
        }
        if let Some(diags) = failure {
            // Dropping `t` leaves the design as it was. The notes and warnings of the files
            // read before the failure are emitted with the failure: `fail` emits them.
            drop(t);
            let all = notes.into_iter().chain(diags).collect();
            return Err(fail(ctx, all, "reading the SDC files"));
        }
        let _ = t.commit("io.read_sdc");
        for d in notes {
            ctx.env.emit(d);
        }
        Ok(SdcRead {
            commands,
            ignored: u32::try_from(ignored).unwrap_or(u32::MAX),
            warned: u32::try_from(warned).unwrap_or(u32::MAX),
        })
    }
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Diagnostic;
    use sc_api::fact::FactSet;
    use sc_db::Db;
    use sc_db::checkpoint::{CheckpointHash, write};
    use sc_kernel::Ctx;
    use serde_json::json;

    use crate::{BuildId, Registry};

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn run(
        reg: &Registry,
        ctx: &mut Ctx,
        p: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        reg.command("io.read_sdc").unwrap().run_json(ctx, p)
    }

    fn example() -> String {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../sc-io/testdata/sdc/example.sdc"
        )
        .to_owned()
    }

    fn write_file(dir: &std::path::Path, name: &str, text: &str) -> String {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p.display().to_string()
    }

    #[test]
    fn read_sdc_contract() {
        let reg = standard();
        let m = reg.command("io.read_sdc").unwrap().meta();
        assert_eq!(m.inputs, ["files"]);
        assert!(m.outputs.is_empty() && m.knobs.is_empty());
        assert_eq!(m.provides, [sc_api::fact::Fact::Constraints]);
        assert!(m.requires.is_empty() && m.invalidates.is_empty());
        assert!(m.undoable);
        assert_eq!(m.kind, sc_api::command::CommandKind::Mutation);
    }

    #[test]
    fn read_sdc_example() {
        let reg = standard();
        let mut ctx = Ctx::new(Db::new());
        let src = std::fs::read(example()).unwrap();
        let (expected, diags) = sc_io::sdc::read(&src, &example()).unwrap();
        let r = run(&reg, &mut ctx, json!({"files": [example()]})).unwrap();
        assert_eq!(r["commands"], expected.len());
        assert!(expected.len() > 30);
        let ignored: u64 = diags
            .iter()
            .filter(|d| d.code() == sc_io::codes::SDC0003)
            .map(|d| d.payload["count"].as_u64().unwrap())
            .sum();
        assert_eq!(r["ignored"], ignored);
        let snap = ctx.db.snapshot();
        assert_eq!(snap.design.constraints.cmds.len(), expected.len());
        assert_eq!(snap.design.constraints.files, [example()]);
    }

    #[test]
    fn two_files_keep_spans() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let a = write_file(dir.path(), "a.sdc", "create_clock -name c1 -period 10\n");
        let text = "# padding\n\n\ncreate_clock -name c2 -period 5\n";
        let b = write_file(dir.path(), "b.sdc", text);
        let mut ctx = Ctx::new(Db::new());
        run(&reg, &mut ctx, json!({"files": [a.clone()]})).unwrap();
        run(&reg, &mut ctx, json!({"files": [b.clone()]})).unwrap();
        let cp = dir.path().join("x.sccp");
        write(
            &ctx.db,
            CheckpointHash::root(b"t"),
            "test",
            FactSet::new(),
            &cp,
        )
        .unwrap();
        let (db, _) =
            sc_db::checkpoint::read(&cp, dir.path(), &crate::sections::section_registry()).unwrap();
        let set = db.snapshot().design.constraints.clone();
        assert_eq!(set.files, [a, b]);
        assert_eq!(set.cmds.len(), 2);
        assert_eq!(set.cmds[0].file, 0);
        let second = &set.cmds[1];
        assert_eq!(second.file, 1);
        let (s, e) = (second.at.start as usize, second.at.end as usize);
        assert!(e <= text.len() && s < e);
        assert!(text[s..e].starts_with("create_clock -name c2"));
    }

    fn assert_failed_step_changes_nothing(files: &[String], code: &str) -> Diagnostic {
        let reg = standard();
        let mut ctx = Ctx::new(Db::new());
        let mut t = ctx.db.begin();
        t.add_module("top");
        let _ = t.commit("setup");
        let before = ctx.db.snapshot().epoch;
        let e = run(&reg, &mut ctx, json!({"files": files})).unwrap_err();
        assert_eq!(e.code().as_str(), code);
        let snap = ctx.db.snapshot();
        assert_eq!(snap.epoch, before, "no commit on error");
        assert_eq!(snap.design.constraints.cmds.len(), 0);
        assert_eq!(snap.design.constraints.files.len(), 0);
        drop(snap);
        // The earlier step is still the one `undo` reverts.
        ctx.db.undo().unwrap();
        assert_eq!(ctx.db.snapshot().design.modules.len(), 0);
        e
    }

    #[test]
    fn read_sdc_error_fails_step() {
        let dir = tempfile::tempdir().unwrap();
        let top = write_file(dir.path(), "top.sdc", "foreach p {a b} { }\n");
        let e = assert_failed_step_changes_nothing(&[top], "SDC0002");
        assert!(matches!(
            e.locations.first(),
            Some(sc_api::diag::Location::Span { .. })
        ));
        let nested = write_file(dir.path(), "nested.sdc", "set x [foreach p {a b} { }]\n");
        assert_failed_step_changes_nothing(&[nested], "SDC0013");
        let unknown = write_file(dir.path(), "unknown.sdc", "frobnicate 1\n");
        assert_failed_step_changes_nothing(&[unknown], "SDC0004");
    }

    #[test]
    fn read_sdc_later_file_error_drops_earlier_file() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let ok = write_file(
            dir.path(),
            "ok.sdc",
            "create_clock -name c -period 10 [get_ports clk -quiet]\n",
        );
        let bad = write_file(dir.path(), "bad.sdc", "frobnicate 1\n");
        let mut ctx = Ctx::new(Db::new());
        let before = ctx.db.snapshot().epoch;
        let e = run(&reg, &mut ctx, json!({"files": [ok, bad.clone()]})).unwrap_err();
        assert_eq!(e.code().as_str(), "SDC0004");
        match e.locations.first() {
            Some(sc_api::diag::Location::Span { file, .. }) => assert_eq!(file, &bad),
            other => panic!("no span: {other:?}"),
        }
        let snap = ctx.db.snapshot();
        assert_eq!(snap.epoch, before);
        assert_eq!(snap.design.constraints.cmds.len(), 0);
        assert_eq!(snap.design.constraints.files.len(), 0);
        // The note of the first file stays in the events; the error is only returned.
        let (events, _) = ctx.env.events.take_sorted();
        let codes: Vec<_> = events.iter().map(|(_, _, d)| d.code().as_str()).collect();
        assert_eq!(codes, ["SDC0003"]);
    }

    #[test]
    fn read_sdc_two_files_in_one_call() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let ta = "create_clock -name c1 -period 10\n";
        let tb = "# padding\n\ncreate_clock -name c2 -period 5\n";
        let first = write_file(dir.path(), "a.sdc", ta);
        let second = write_file(dir.path(), "b.sdc", tb);
        let mut ctx = Ctx::new(Db::new());
        let out = run(
            &reg,
            &mut ctx,
            json!({"files": [first.clone(), second.clone()]}),
        )
        .unwrap();
        assert_eq!(out["commands"], 2);
        let set = ctx.db.snapshot().design.constraints.clone();
        assert_eq!(set.files, [first, second]);
        assert_eq!(set.cmds.len(), 2);
        for (c, (idx, text)) in set.cmds.iter().zip([(0, ta), (1, tb)]) {
            assert_eq!(c.file, idx);
            let (from, to) = (c.at.start as usize, c.at.end as usize);
            assert!(from < to && to <= text.len());
            assert!(text[from..to].starts_with("create_clock"));
        }
        assert_eq!(ctx.db.history().len(), 1, "one transaction");
    }

    #[test]
    fn read_sdc_no_files_is_an_error() {
        let reg = standard();
        let mut ctx = Ctx::new(Db::new());
        let before = ctx.db.snapshot().epoch;
        let e = run(&reg, &mut ctx, json!({"files": []})).unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");
        assert_eq!(ctx.db.snapshot().epoch, before);
    }

    #[test]
    fn read_sdc_missing_file_is_io0002() {
        assert_failed_step_changes_nothing(&["/nonexistent/x.sdc".to_owned()], "IO0002");
    }

    #[test]
    fn read_sdc_notes_reach_the_step() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let f = write_file(
            dir.path(),
            "n.sdc",
            "create_clock -name c -period 10 [get_ports clk -quiet]\n",
        );
        let mut ctx = Ctx::new(Db::new());
        let r = run(&reg, &mut ctx, json!({"files": [f]})).unwrap();
        assert_eq!(r["commands"], 1);
        assert_eq!(r["ignored"], 1);
        let (emitted, _) = ctx.env.events.take_sorted();
        assert!(
            emitted
                .iter()
                .any(|(_, _, d)| d.code() == sc_io::codes::SDC0003)
        );
    }

    #[test]
    fn read_sdc_counts_warned_uses() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let f = write_file(
            dir.path(),
            "w.sdc",
            "set_propagated_clock [get_clocks c]\nset_propagated_clock [get_clocks d]\nset_clock_transition 0.1 [get_clocks c]\ncreate_clock -name c -period 10 [get_ports clk -quiet]\n",
        );
        let mut ctx = Ctx::new(Db::new());
        let r = run(&reg, &mut ctx, json!({"files": [f]})).unwrap();
        assert_eq!(r["commands"], 1);
        assert_eq!(r["ignored"], 1);
        assert_eq!(r["warned"], 3);
        let (events, _) = ctx.env.events.take_sorted();
        let warns = events
            .iter()
            .filter(|(_, _, d)| d.code() == sc_io::codes::SDC0015)
            .count();
        assert_eq!(warns, 2, "one folded warning per command");
    }

    #[test]
    fn read_sdc_rejects_unknown_param() {
        let reg = standard();
        let mut ctx = Ctx::new(Db::new());
        let e = run(&reg, &mut ctx, json!({"files": [], "x": 1})).unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");
    }
}
