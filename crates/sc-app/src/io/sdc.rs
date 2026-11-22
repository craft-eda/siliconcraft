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
    /// The SDC files, read in this order. A Tcl variable that a file sets is there for the files
    /// after it.
    pub files: Vec<String>,
    /// The mode these files belong to. Without it the files are in the mode `default`; that is
    /// a note (`DB0214`) when the design already has files in other modes. The timer resolves
    /// the constraints of each mode on their own. Not empty.
    #[serde(default)]
    pub mode: Option<String>,
    /// Variables that are set before the first file: the Tcl variables that the files read and
    /// do not set (the name of the tool in an `if`, for example).
    #[serde(default)]
    pub variables: Vec<SdcVariable>,
    /// Commands of the files that are left out, by file and line. Each gives the warning
    /// `SDC0024`; one that matches no command is `SDC0025`, and one that names a file the flow
    /// does not read is `SDC0027`.
    #[serde(default)]
    pub skips: Vec<SdcSkip>,
    /// Objects the files name that the netlist cannot have. The timer reports such an object
    /// when it resolves the constraints as a note instead of an error.
    #[serde(default)]
    pub unresolved: Vec<SdcUnresolved>,
}

/// Whether `file` ends with the path `end` by whole components, a `.` component left out of
/// both (`./a/x.sdc` names `a/x.sdc`).
fn ends_with_components(file: &str, end: &str) -> bool {
    let norm = |p: &str| -> std::path::PathBuf {
        std::path::Path::new(p)
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .collect()
    };
    norm(file).ends_with(norm(end))
}

/// A command of an SDC file that `io.read_sdc` leaves out.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SdcSkip {
    /// The file: its path, or the end of it by whole path components (`constraints/chip.sdc`
    /// names `a/constraints/chip.sdc`, not `a/myconstraints/chip.sdc`).
    pub file: String,
    /// The line the command starts on, from 1.
    pub line: u32,
    /// Why the flow leaves it out.
    pub reason: String,
}

/// A declaration that objects of a name cannot exist in the netlist.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SdcUnresolved {
    /// The name pattern for the whole name that a file looks up (`*` and `?`, which do not
    /// match a `/`).
    pub pattern: String,
    /// Why no such object can exist.
    pub reason: String,
}

/// A Tcl variable set before the first file of `io.read_sdc`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SdcVariable {
    /// The name of the variable, without `$`.
    pub name: String,
    /// The text it holds (a number is text too).
    pub value: String,
}

/// The output of `io.read_sdc`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SdcRead {
    /// The number of constraint commands stored.
    pub commands: u32,
    /// The number of commands stored for each kind of command, by the name of its `Cmd`
    /// variant.
    pub by_command: std::collections::BTreeMap<String, u32>,
    /// The number of uses of constructs the reader ignores with a note.
    pub ignored: u32,
    /// The number of uses of commands the reader skips with a warning because skipping them
    /// can make timing optimistic.
    pub warned: u32,
}

/// The port bits of the top module, for `sizeof_collection`: the netlist top when one is set,
/// else the one module of the Bit IR that no other module instantiates. `None` when the design
/// has neither (no top is known).
fn top_ports(d: &sc_db::Design) -> Option<sdc::PortNames> {
    if d.top.is_some() {
        return sdc::PortNames::from_netlist(d);
    }
    let ir = d.ext::<sc_bit::BitIr>(&sc_bit::BIT)?;
    // The top and the scalar ports are the ones `synth.map` writes the netlist with.
    let tops = sc_synth::uninstantiated(ir);
    let [top] = tops.as_slice() else {
        return None;
    };
    let scalar = sc_synth::scalar_ports(ir, *top);
    let mut out = sdc::PortNames::default();
    for p in ir.ports_of(*top) {
        let info = ir.port_info(p);
        let name = ir.str(info.name);
        // `synth.map` writes a scalar port as a scalar and any other as a vector.
        let bit = if scalar.contains(name) {
            None
        } else {
            Some(i32::try_from(info.bit).unwrap_or(i32::MAX))
        };
        let full = sdc::PortName::new(name, bit);
        if info.dir == sc_bit::BitPortDir::In {
            out.inputs.push(full);
        } else {
            out.outputs.push(full);
        }
    }
    Some(out)
}

/// `SDC0019` for each `set_driving_cell` of `cmds` (read from `src`, named `file`) that names a
/// library cell the loaded libraries do not have, or not in the library `-library` names. With
/// no libraries loaded nothing is checked: they may be loaded later, and the timer reports the
/// cell when it resolves the command.
fn driving_cell_checks(
    libs: Option<&sc_db::LibSet>,
    cmds: &[sc_db::constraints::Constraint],
    src: &[u8],
    file: &str,
) -> Vec<Diagnostic> {
    let Some(libs) = libs else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in cmds {
        let sc_db::constraints::Cmd::SetDrivingCell {
            lib_cell, library, ..
        } = &c.cmd
        else {
            continue;
        };
        let why = match libs.cell(lib_cell) {
            None => "no loaded library has it".to_owned(),
            Some(id) => {
                let have = &libs.libs[libs.lib_of(id).0].library.name;
                match library {
                    Some(l) if l != have => {
                        format!("it is in library `{have}`, not in `{l}`")
                    }
                    _ => continue,
                }
            }
        };
        let at = (c.at.start as usize).min(src.len());
        let line = src[..at].split(|&b| b == b'\n').count();
        out.push(
            Diagnostic::new(
                sc_io::codes::SDC0019,
                format!(
                    "{file}:{line}: set_driving_cell names library cell `{lib_cell}`, but {why}"
                ),
            )
            .at(sc_api::diag::Location::Span {
                file: file.to_owned(),
                start: c.at.start,
                end: c.at.end,
            }),
        );
    }
    out
}

struct ReadSdcCmd;

impl Command<Ctx> for ReadSdcCmd {
    type Params = ReadSdcParams;
    type Output = SdcRead;

    /// Keeps the power intent: it stores constraints; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_sdc",
            "Read SDC constraint files",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["files"],
        )
        .with_plain_strings(&[
            "mode",
            "variables[].name",
            "variables[].value",
            "skips[].file",
            "skips[].reason",
            "unresolved[].pattern",
            "unresolved[].reason",
        ])
        .with_keeps_power_intent()
        .with_description(
            "Reads SDC files into the design as typed constraint commands, in the order given. Object queries such as `get_ports` stay unresolved here, except that `sizeof_collection` of a port query counts the ports of the top module (the netlist top, or the Bit IR). The timing commands resolve them against the netlist later.\n\n\
            `mode` names the mode of the files (default: `default`). The timer resolves the constraints of each mode on their own.\n\n\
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
        .with_diagnostics(&["IO0002", "SDC0001", "SDC0002", "SDC0003", "SDC0004", "SDC0015", "SDC0018", "SDC0019", "DB0213", "DB0214"])
        .with_undoable(true)
        .with_facts(&[], &[Fact::Constraints], &[])
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one pass: read, skip rows, declarations, store"
    )]
    fn run(&self, ctx: &mut Ctx, p: ReadSdcParams) -> Result<SdcRead, Diagnostic> {
        if p.files.is_empty() {
            return Err(Diagnostic::new(
                sc_api::diag::API0001,
                "`files` names no SDC file",
            ));
        }
        if p.mode.as_deref() == Some("") {
            return Err(Diagnostic::new(
                sc_api::diag::API0001,
                "`mode` is empty: name the mode or leave it out",
            ));
        }
        let mode = p
            .mode
            .clone()
            .unwrap_or_else(|| sc_db::constraints::DEFAULT_MODE.to_owned());
        let snap = ctx.db.snapshot();
        let ports = top_ports(&snap.design);
        let libs = snap.design.libs.clone();
        let default_after_modes = p.mode.is_none() && snap.design.constraints.has_modes();
        drop(snap);
        let mut t = ctx.db.begin();
        let mut commands = 0_u32;
        let mut by_command: std::collections::BTreeMap<String, u32> =
            std::collections::BTreeMap::new();
        let mut vars: sdc::Vars = p
            .variables
            .iter()
            .map(|v| (v.name.clone(), v.value.clone()))
            .collect();
        let mut ignored = 0_u64;
        let mut warned = 0_u64;
        let mut notes = Vec::new();
        let mut failure = None;
        let mut used = vec![false; p.skips.len()];
        for file in &p.files {
            let src = match std::fs::read(file) {
                Ok(s) => s,
                Err(e) => {
                    failure = Some(vec![Diagnostic::new(
                        sc_format::IO0002,
                        format!("cannot read `{file}`: {e}"),
                    )]);
                    break;
                }
            };
            let skips: Vec<sdc::Skip> = p
                .skips
                .iter()
                .enumerate()
                .filter(|(_, s)| ends_with_components(file, &s.file))
                .map(|(i, s)| {
                    used[i] = true;
                    sdc::Skip {
                        line: s.line,
                        reason: s.reason.clone(),
                    }
                })
                .collect();
            match sdc::read_skipping(&src, file, ports.as_ref(), &mut vars, &skips) {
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
                    notes.extend(driving_cell_checks(libs.as_deref(), &cmds, &src, file));
                    let n = u32::try_from(cmds.len()).unwrap_or(u32::MAX);
                    for c in &cmds {
                        // The variant name is the key of the tagged form of the command.
                        let kind = match serde_json::to_value(&c.cmd) {
                            Ok(serde_json::Value::Object(o)) => {
                                o.keys().next().cloned().unwrap_or_default()
                            }
                            Ok(serde_json::Value::String(s)) => s,
                            _ => String::new(),
                        };
                        *by_command.entry(kind).or_insert(0) += 1;
                    }
                    if default_after_modes {
                        notes.push(Diagnostic::new(
                            sc_db::error::DB0214,
                            format!(
                                "{file} is read without a mode and goes to the mode `{mode}`, \
                                 while other modes exist"
                            ),
                        ));
                    }
                    match t.add_constraints(file, &mode, cmds) {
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
        if failure.is_none() {
            let unread: Vec<Diagnostic> = p
                .skips
                .iter()
                .zip(&used)
                .filter(|(_, u)| !**u)
                .map(|(s, _)| {
                    Diagnostic::new(
                        sc_io::codes::SDC0027,
                        format!(
                            "the skip of line {} of `{}` (`{}`) names a file that is not read",
                            s.line, s.file, s.reason
                        ),
                    )
                })
                .collect();
            if !unread.is_empty() {
                failure = Some(unread);
            }
        }
        if failure.is_none() && !p.unresolved.is_empty() {
            let rows: Vec<sc_db::constraints::Constraint> = p
                .unresolved
                .iter()
                .map(|u| sc_db::constraints::Constraint {
                    file: 0,
                    at: sc_db::constraints::SrcSpan { start: 0, end: 0 },
                    cmd: sc_db::constraints::Cmd::KnownMissing {
                        pattern: u.pattern.clone(),
                        reason: u.reason.clone(),
                    },
                })
                .collect();
            if let Err(e) = t.add_constraints("sdc_unresolved of the flow", &mode, rows) {
                failure = Some(vec![Diagnostic::from(e)]);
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
            by_command,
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
        format!(
            "{}/../sc-io/testdata/sdc/example.sdc",
            crate::manifest_dir()
        )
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

    /// A variable that the flow gives is read by the files (the tool name of an `if`), and a
    /// variable that a file sets is there for the next file of the call.
    #[test]
    fn read_sdc_variables_come_from_the_flow_and_from_the_file_before() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let setup = write_file(dir.path(), "setup.tcl", "set PERIOD 5\n");
        let sdc = write_file(
            dir.path(),
            "a.sdc",
            "if { $tool eq \"tool_a\" } {\ncreate_clock -name c1 -period $PERIOD\n} else {\ncreate_clock -name c2 -period 99\n}\n",
        );
        let mut ctx = Ctx::new(Db::new());
        let out = run(
            &reg,
            &mut ctx,
            json!({"files": [setup, sdc.clone()], "variables": [{"name": "tool", "value": "tool_a"}]}),
        )
        .unwrap();
        assert_eq!(out["commands"], 1);
        assert_eq!(out["by_command"], json!({"CreateClock": 1}));
        let set = ctx.db.snapshot().design.constraints.clone();
        let sc_db::constraints::Cmd::CreateClock { name, period, .. } = &set.cmds[0].cmd else {
            panic!("{:?}", set.cmds[0]);
        };
        assert_eq!((name.as_deref(), *period), (Some("c1"), 5.0));
        // Without the variable the read fails with SDC0007 and the design is as it was.
        let mut ctx = Ctx::new(Db::new());
        let e = run(&reg, &mut ctx, json!({"files": [sdc]})).unwrap_err();
        assert_eq!(e.code().as_str(), "SDC0007");
        assert_eq!(ctx.db.snapshot().design.constraints.files.len(), 0);
    }

    /// A skip leaves one command out with a warning that names the line and the reason, a skip
    /// that matches no command is `SDC0025` and one that names no file read is `SDC0027`, and a declaration of the flow is stored.
    #[test]
    fn read_sdc_skips_and_declared_missing_objects() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let sdc = write_file(
            dir.path(),
            "a.sdc",
            "create_clock -name c1 -period 5\nunknown_cmd 1\ncreate_clock -name c2 -period 6\n",
        );
        let skip =
            |file: &str, line: u32| json!({"file": file, "line": line, "reason": "not defined"});
        let mut ctx = Ctx::new(Db::new());
        let out = run(
            &reg,
            &mut ctx,
            json!({
                "files": [sdc.clone()],
                "skips": [skip("a.sdc", 2)],
                "unresolved": [{"pattern": "u/*/SR", "reason": "inside the pad"}],
            }),
        )
        .unwrap();
        assert_eq!(out["commands"], 2);
        let cmds = &ctx.db.snapshot().design.constraints.cmds;
        assert!(matches!(
            &cmds[2].cmd,
            sc_db::constraints::Cmd::KnownMissing { pattern, reason }
                if pattern == "u/*/SR" && reason == "inside the pad"
        ));
        let (events, _) = ctx.env.events.take_sorted();
        let warned = events
            .into_iter()
            .map(|(_, _, d)| d)
            .find(|d| d.code().as_str() == "SDC0024")
            .expect("the warning of the skip");
        assert!(warned.message.contains("line 2"), "{}", warned.message);
        assert!(warned.message.contains("not defined"), "{}", warned.message);
        // Without the skip the unknown command is an error.
        let mut ctx = Ctx::new(Db::new());
        let e = run(&reg, &mut ctx, json!({"files": [sdc.clone()]})).unwrap_err();
        assert_eq!(e.code().as_str(), "SDC0004");
        // A line that starts no command.
        let mut ctx = Ctx::new(Db::new());
        let e = run(
            &reg,
            &mut ctx,
            json!({"files": [sdc.clone()], "skips": [skip("a.sdc", 2), skip("a.sdc", 9)]}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "SDC0025");
        assert!(e.message.contains("line 9"), "{}", e.message);
        // A file that is not read.
        let mut ctx = Ctx::new(Db::new());
        let e = run(
            &reg,
            &mut ctx,
            json!({"files": [sdc], "skips": [skip("a.sdc", 2), skip("b.sdc", 1)]}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "SDC0027");
        assert!(e.message.contains("b.sdc"), "{}", e.message);
    }

    /// A skip names a file by whole path components: `a.sdc` is not the end of `data.sdc`.
    #[test]
    fn read_sdc_skip_file_matches_whole_path_components() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let sdc = write_file(
            dir.path(),
            "data.sdc",
            "create_clock -name c1 -period 5\nunknown_cmd 1\n",
        );
        let skip = |file: &str| json!({"file": file, "line": 2, "reason": "not defined"});
        let mut ctx = Ctx::new(Db::new());
        let e = run(
            &reg,
            &mut ctx,
            json!({"files": [sdc.clone()], "skips": [skip("a.sdc")]}),
        )
        .unwrap_err();
        // The skip of `a.sdc` leaves nothing out of `data.sdc`: the unknown command is an error.
        assert_eq!(e.code().as_str(), "SDC0004");
        let mut ctx = Ctx::new(Db::new());
        run(
            &reg,
            &mut ctx,
            json!({"files": [sdc], "skips": [skip("data.sdc")]}),
        )
        .unwrap();
    }

    #[test]
    fn a_skip_file_is_matched_without_dot_components() {
        assert!(super::ends_with_components("/w/a/x.sdc", "./a/x.sdc"));
        assert!(super::ends_with_components("./w/./a/x.sdc", "a/x.sdc"));
        assert!(!super::ends_with_components("/w/ba/x.sdc", "./a/x.sdc"));
        assert!(!super::ends_with_components("/w/data.sdc", "./a.sdc"));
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

    /// The result of a run and the diagnostics it emitted.
    fn run_with_notes(
        reg: &Registry,
        ctx: &mut Ctx,
        p: serde_json::Value,
    ) -> (Result<serde_json::Value, Diagnostic>, Vec<Diagnostic>) {
        let r = run(reg, ctx, p);
        let (emitted, _) = ctx.env.events.take_sorted();
        (r, emitted.into_iter().map(|(_, _, d)| d).collect())
    }

    fn modes_of(ctx: &Ctx) -> Vec<String> {
        let snap = ctx.db.snapshot();
        snap.design.constraints.file_modes.clone()
    }

    #[test]
    fn sdc_without_mode_is_default() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let a = write_file(dir.path(), "a.sdc", "create_clock -name c1 -period 10\n");
        let mut ctx = Ctx::new(Db::new());
        run(&reg, &mut ctx, json!({"files": [a]})).unwrap();
        assert_eq!(modes_of(&ctx), ["default"]);
        assert_eq!(ctx.db.snapshot().design.constraints.modes(), ["default"]);
    }

    #[test]
    fn two_modes_keep_their_files() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let a = write_file(dir.path(), "a.sdc", "create_clock -name c1 -period 10\n");
        let b = write_file(dir.path(), "b.sdc", "create_clock -name c2 -period 5\n");
        let mut ctx = Ctx::new(Db::new());
        run(
            &reg,
            &mut ctx,
            json!({"files": [a.clone()], "mode": "func"}),
        )
        .unwrap();
        run(
            &reg,
            &mut ctx,
            json!({"files": [b.clone()], "mode": "scan"}),
        )
        .unwrap();
        let c = ctx.db.snapshot().design.constraints.clone();
        assert_eq!(c.modes(), ["func", "scan"]);
        assert_eq!(c.of_mode("func").files, [a]);
        assert_eq!(c.of_mode("scan").files, [b]);
        // An explicit `default` is the same as no mode, and is no note.
        let d = write_file(dir.path(), "d.sdc", "create_clock -name c3 -period 2\n");
        let (_, notes) = run_with_notes(&reg, &mut ctx, json!({"files": [d], "mode": "default"}));
        assert!(
            notes.iter().all(|n| n.code().as_str() != "DB0214"),
            "{notes:?}"
        );
        assert_eq!(modes_of(&ctx), ["func", "scan", "default"]);
    }

    #[test]
    fn no_mode_after_modes_exist_is_default_with_a_note() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let a = write_file(dir.path(), "a.sdc", "create_clock -name c1 -period 10\n");
        let b = write_file(dir.path(), "b.sdc", "create_clock -name c2 -period 5\n");
        let mut ctx = Ctx::new(Db::new());
        let (_, notes) = run_with_notes(&reg, &mut ctx, json!({"files": [a], "mode": "func"}));
        assert!(
            notes.iter().all(|n| n.code().as_str() != "DB0214"),
            "{notes:?}"
        );
        let (r, notes) = run_with_notes(&reg, &mut ctx, json!({"files": [b.clone()]}));
        r.unwrap();
        assert_eq!(modes_of(&ctx), ["func", "default"]);
        let n: Vec<_> = notes
            .iter()
            .filter(|n| n.code().as_str() == "DB0214")
            .collect();
        assert_eq!(n.len(), 1, "{notes:?}");
        assert!(n[0].message.contains(&b), "{}", n[0].message);
        assert!(n[0].message.contains("default"), "{}", n[0].message);
    }

    #[test]
    fn an_empty_mode_is_refused_and_changes_nothing() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let a = write_file(dir.path(), "a.sdc", "create_clock -name c1 -period 10\n");
        let mut ctx = Ctx::new(Db::new());
        let before = ctx.db.snapshot().epoch;
        let e = run(&reg, &mut ctx, json!({"files": [a], "mode": ""})).unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");
        assert!(e.message.contains("mode"), "{}", e.message);
        assert_eq!(ctx.db.snapshot().epoch, before);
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
            "set_min_pulse_width 1 [get_clocks c]\nset_min_pulse_width 1 [get_clocks d]\nset_clock_transition 0.1 [get_clocks c]\ncreate_clock -name c -period 10 [get_ports clk -quiet]\n",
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
    const GATE: &str = "set d [get_ports -quiet missing_i]\n\
        if {[sizeof_collection $d] == 0} {\n  set d [get_ports inputs_i]\n}\n\
        set_input_delay 1 -clock clk $d\n";

    fn first_pattern(ctx: &Ctx) -> Vec<String> {
        let snap = ctx.db.snapshot();
        let sc_db::constraints::Cmd::SetIoDelay { ports, .. } =
            &snap.design.constraints.cmds[0].cmd
        else {
            panic!("{:?}", snap.design.constraints.cmds[0].cmd);
        };
        let sc_db::constraints::ObjSpec::Query(q) = &ports[0] else {
            panic!("{:?}", ports[0]);
        };
        q.patterns.clone()
    }

    #[test]
    fn read_sdc_sizes_a_port_query_from_the_netlist_top() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let f = write_file(dir.path(), "g.sdc", GATE);
        let mut ctx = Ctx::new(Db::new());
        let mut t = ctx.db.begin();
        let top = t.add_module("top");
        t.add_port(top, "clk", None, sc_db::PortDir::Input).unwrap();
        t.add_port(top, "inputs_i", Some(0), sc_db::PortDir::Input)
            .unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("setup");
        run(&reg, &mut ctx, json!({"files": [f.clone()]})).unwrap();
        assert_eq!(first_pattern(&ctx), ["inputs_i"]);

        // A port of that name makes the collection non-empty, so the body is not read.
        let mut ctx = Ctx::new(Db::new());
        let mut t = ctx.db.begin();
        let top = t.add_module("top");
        t.add_port(top, "missing_i", None, sc_db::PortDir::Input)
            .unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("setup");
        run(&reg, &mut ctx, json!({"files": [f]})).unwrap();
        assert_eq!(first_pattern(&ctx), ["missing_i"]);
    }

    /// `then` when the top module has these port counts, else `else`: each size is checked
    /// on its own so a wrong count fails the test that names it.
    fn gate(cond: &str) -> String {
        format!(
            "if {{{cond}}} {{\n  set_input_delay 1 -clock clk [get_ports yes_i]\n}} else {{\n  \
             set_input_delay 1 -clock clk [get_ports no_i]\n}}\n"
        )
    }

    fn taken(ctx: &Ctx) -> Vec<String> {
        first_pattern(ctx)
    }

    fn read_gate(ctx: &mut Ctx, cond: &str) -> Vec<String> {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let f = write_file(dir.path(), "g.sdc", &gate(cond));
        run(&reg, ctx, json!({"files": [f]})).unwrap();
        taken(ctx)
    }

    #[test]
    fn read_sdc_counts_the_ports_of_the_netlist_top_only() {
        let mut ctx = Ctx::new(Db::new());
        let mut t = ctx.db.begin();
        let top = t.add_module("top");
        let other = t.add_module("other");
        t.add_port(top, "clk", None, sc_db::PortDir::Input).unwrap();
        t.add_port(top, "v", Some(0), sc_db::PortDir::Input)
            .unwrap();
        t.add_port(top, "v", Some(1), sc_db::PortDir::Input)
            .unwrap();
        t.add_port(top, "q", None, sc_db::PortDir::Output).unwrap();
        t.add_port(top, "pad", None, sc_db::PortDir::Inout).unwrap();
        // A port that was deleted and a port of another module are not top ports.
        let dead = t
            .add_port(top, "gone", None, sc_db::PortDir::Input)
            .unwrap();
        t.delete_port(dead).unwrap();
        t.add_port(other, "other_i", None, sc_db::PortDir::Input)
            .unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("setup");
        // Inputs: clk, v[0], v[1], pad. Outputs: q, pad. All: 5 distinct.
        let cond = "[sizeof_collection [all_inputs]] == 4 && [sizeof_collection [all_outputs]] == 2 \
                    && [sizeof_collection [get_ports *]] == 5 \
                    && [sizeof_collection [get_ports -quiet gone]] == 0 \
                    && [sizeof_collection [get_ports -quiet other_i]] == 0 \
                    && [sizeof_collection [get_ports v]] == 2 \
                    && [sizeof_collection [get_ports {v[*]}]] == 2 \
                    && [sizeof_collection [get_ports clk]] == 1";
        assert_eq!(read_gate(&mut ctx, cond), ["yes_i"]);
        // The gate is not always true.
        let mut ctx2 = Ctx::new(Db::new());
        let mut t = ctx2.db.begin();
        let top = t.add_module("top");
        t.add_port(top, "other_i", None, sc_db::PortDir::Input)
            .unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("setup");
        assert_eq!(read_gate(&mut ctx2, cond), ["no_i"]);
    }

    #[test]
    fn read_sdc_counts_the_ports_of_the_bit_ir_top() {
        let mut ctx = Ctx::new(Db::new());
        let mut t = ctx.db.begin();
        let mut bit = sc_bit::BitIr::new();
        let m = bit.add_module("top");
        let x = bit.add_input(m, "x", 0).unwrap();
        let v0 = bit.add_input(m, "v", 0).unwrap();
        bit.add_input(m, "v", 1).unwrap();
        bit.add_output(m, "o", 0, x).unwrap();
        bit.add_tri_output(m, "t", 0, x, v0, sc_core::id::LibCellId::new(0))
            .unwrap();
        // A module that top instantiates is not the top.
        let leaf = bit.add_module("leaf");
        let l = bit.add_input(leaf, "leaf_i", 0).unwrap();
        bit.add_output(leaf, "leaf_o", 0, l).unwrap();
        bit.inst(m, leaf, "u0", &[x]).unwrap();
        t.set_extension(std::sync::Arc::new(bit)).unwrap();
        let _ = t.commit("setup");
        // Inputs x, v[0], v[1]; outputs o and the tri-state t. The scalar `x` is `x`, not
        // `x[0]`; the vector `v` is named by `v` and by each `v[i]`.
        let cond = "[sizeof_collection [all_inputs]] == 3 && [sizeof_collection [all_outputs]] == 2 \
                    && [sizeof_collection [get_ports x]] == 1 \
                    && [sizeof_collection [get_ports -quiet {x[0]}]] == 0 \
                    && [sizeof_collection [get_ports v]] == 2 \
                    && [sizeof_collection [get_ports {v[*]}]] == 2 \
                    && [sizeof_collection [get_ports t]] == 1 \
                    && [sizeof_collection [get_ports -quiet leaf_i]] == 0";
        assert_eq!(read_gate(&mut ctx, cond), ["yes_i"]);
        // A port that exists makes a size non-zero.
        let mut ctx2 = Ctx::new(Db::new());
        let mut t = ctx2.db.begin();
        let mut bit = sc_bit::BitIr::new();
        let m = bit.add_module("top");
        bit.add_input(m, "missing_i", 0).unwrap();
        t.set_extension(std::sync::Arc::new(bit)).unwrap();
        let _ = t.commit("setup");
        assert_eq!(
            read_gate(
                &mut ctx2,
                "[sizeof_collection [get_ports -quiet missing_i]] == 0"
            ),
            ["no_i"]
        );
    }

    #[test]
    fn read_sdc_two_tops_in_the_bit_ir_have_no_port_list() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let f = write_file(
            dir.path(),
            "g.sdc",
            &gate("[sizeof_collection [all_inputs]] == 0"),
        );
        let mut ctx = Ctx::new(Db::new());
        let mut t = ctx.db.begin();
        let mut bit = sc_bit::BitIr::new();
        bit.add_module("a");
        bit.add_module("b");
        t.set_extension(std::sync::Arc::new(bit)).unwrap();
        let _ = t.commit("setup");
        let e = run(&reg, &mut ctx, json!({"files": [f]})).unwrap_err();
        assert_eq!(e.code().as_str(), "SDC0018");
    }

    #[test]
    fn read_sdc_without_a_top_cannot_size_a_port_query() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let f = write_file(dir.path(), "g.sdc", GATE);
        let mut ctx = Ctx::new(Db::new());
        let e = run(&reg, &mut ctx, json!({"files": [f]})).unwrap_err();
        assert_eq!(e.code().as_str(), "SDC0018");
        assert_eq!(ctx.db.snapshot().design.constraints.cmds.len(), 0);
    }

    /// A session with the sky130 library built and loaded.
    fn sky130_session(reg: &Registry, dir: &std::path::Path) -> Ctx {
        let hd = sc_testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        let sclib = dir.join("hd.sclib").display().to_string();
        let mut ctx = Ctx::new(Db::new());
        for d in <sc_libbuild::LibFitKnobs as sc_api::knob::Knobs>::defs() {
            ctx.env.knobs.insert(d.name, d.default);
        }
        let p = json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": sclib,
        });
        reg.command("lib.build")
            .unwrap()
            .run_json(&mut ctx, p)
            .unwrap();
        reg.command("lib.load")
            .unwrap()
            .run_json(&mut ctx, json!({"corner": "tt", "sclib": [sclib]}))
            .unwrap();
        let _ = ctx.env.events.take_sorted();
        ctx
    }

    #[test]
    fn read_sdc_driving_cell_not_in_the_libraries_warns() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = sky130_session(&reg, dir.path());
        let own = ctx.db.snapshot().design.libs.as_ref().unwrap().libs[0]
            .library
            .name
            .clone();
        let text = format!(
            "create_clock -name c -period 10\n\
                    set_driving_cell -lib_cell sky130_fd_sc_hd__inv_1 -pin Y [all_inputs]\n\
                    set_driving_cell -lib_cell INVx1_ASAP7_75t_R -pin Y [all_inputs]\n\
                    set_driving_cell -lib_cell sky130_fd_sc_hd__inv_1 -library other -pin Y \
                    [all_inputs]\n\
                    set_driving_cell -lib_cell sky130_fd_sc_hd__inv_1 -library {own} -pin Y \
                    [all_inputs]\n"
        );
        let f = write_file(dir.path(), "d.sdc", &text);
        run(&reg, &mut ctx, json!({"files": [f.clone()]})).unwrap();
        let (events, _) = ctx.env.events.take_sorted();
        let ds: Vec<Diagnostic> = events
            .into_iter()
            .map(|(_, _, d)| d)
            .filter(|d| d.code().as_str() == "SDC0019")
            .collect();
        assert_eq!(ds.len(), 2, "{ds:?}");
        let a = &ds[0];
        assert_eq!(a.severity(), sc_api::diag::Severity::Warning);
        assert!(a.message.contains("`INVx1_ASAP7_75t_R`"), "{}", a.message);
        assert!(a.message.contains(&format!("{f}:3")), "{}", a.message);
        match a.locations.first() {
            Some(sc_api::diag::Location::Span { file, start, .. }) => {
                assert_eq!(file, &f);
                assert_eq!(
                    *start as usize,
                    text.find("set_driving_cell -lib_cell INVx1").unwrap()
                );
            }
            other => panic!("no span: {other:?}"),
        }
        let b = &ds[1];
        assert!(
            b.message.contains("`sky130_fd_sc_hd__inv_1`"),
            "{}",
            b.message
        );
        assert!(b.message.contains("`other`"), "{}", b.message);
        assert!(b.message.contains(&format!("{f}:4")), "{}", b.message);
    }

    #[test]
    fn read_sdc_driving_cell_without_libraries_is_not_checked() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let f = write_file(
            dir.path(),
            "d.sdc",
            "set_driving_cell -lib_cell NOPE -pin Y [all_inputs]\n",
        );
        let mut ctx = Ctx::new(Db::new());
        run(&reg, &mut ctx, json!({"files": [f]})).unwrap();
        let (events, _) = ctx.env.events.take_sorted();
        assert!(
            events
                .iter()
                .all(|(_, _, d)| d.code().as_str() != "SDC0019")
        );
    }
}
