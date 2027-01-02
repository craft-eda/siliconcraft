//! `io.read_sdc`: reads SDC files into the constraint model.

use std::collections::BTreeSet;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use craft_word::{OpKind, StrId, ValueId, WordIr};
use sc_sdc as sdc;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use craft_kernel::fail;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(ReadSdcCmd));
}

/// The parameters of `io.read_sdc`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadSdcParams {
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
pub(crate) struct SdcSkip {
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
pub(crate) struct SdcUnresolved {
    /// The name pattern for the whole name that a file looks up (`*` and `?`, which do not
    /// match a `/`).
    pub pattern: String,
    /// Why no such object can exist.
    pub reason: String,
}

/// A Tcl variable set before the first file of `io.read_sdc`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SdcVariable {
    /// The name of the variable, without `$`.
    pub name: String,
    /// The text it holds (a number is text too).
    pub value: String,
}

/// The output of `io.read_sdc`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SdcRead {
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
/// else the one module of the Bit IR, or before the stage `lower` of the Word IR, that no other
/// module instantiates. `None` when the design has none of them (no top is known). An `inout`
/// port is an input and an output.
fn top_ports(d: &craft_db::Design) -> Option<sdc::PortNames> {
    if d.top.is_some() {
        return sc_io::sdc::port_names_from_netlist(d);
    }
    if let Some(ir) = d.ext::<craft_bit::BitIr>(&craft_bit::BIT) {
        return bit_ports(ir);
    }
    word_ports(d.ext::<WordIr>(&craft_word::WORD)?)
}

/// The port bits of the top of the Bit IR.
fn bit_ports(ir: &craft_bit::BitIr) -> Option<sdc::PortNames> {
    // The top and the scalar ports are the ones the stage `map` writes the netlist with.
    let tops = sc_synth::uninstantiated(ir);
    let [top] = tops.as_slice() else {
        return None;
    };
    let scalar = sc_synth::scalar_ports(ir, *top);
    let mut out = sdc::PortNames::default();
    for p in ir.ports_of(*top).into_iter().chain(ir.inouts_of(*top)) {
        let info = ir.port_info(p);
        let name = ir.str(info.name);
        // The stage `map` writes a scalar port as a scalar and any other as a vector.
        let bit = if scalar.contains(name) {
            None
        } else {
            Some(i32::try_from(info.bit).unwrap_or(i32::MAX))
        };
        let full = sdc::PortName::new(name, bit);
        match info.dir {
            craft_bit::BitPortDir::In => out.inputs.push(full),
            craft_bit::BitPortDir::Out | craft_bit::BitPortDir::TriOut => out.outputs.push(full),
            craft_bit::BitPortDir::Inout => {
                out.inputs.push(full.clone());
                out.outputs.push(full);
            }
        }
    }
    Some(out)
}

/// The port bits of the top of the Word IR, with the names that the stage `lower` gives them in
/// the Bit IR: a port of one bit that is declared without a range is a scalar, any other is a
/// vector.
fn word_ports(ir: &WordIr) -> Option<sdc::PortNames> {
    let modules = ir.modules();
    let called: BTreeSet<u32> = modules
        .iter()
        .flat_map(|&m| ir.ops_of(m))
        .filter(|&op| ir.op_kind(op) == OpKind::Inst)
        .map(|op| ir.op_attr(op)[0])
        .collect();
    let mut tops = modules
        .into_iter()
        .filter(|&m| !ir.is_library(m) && !called.contains(&m.raw()));
    let top = tops.next()?;
    if tops.next().is_some() {
        return None;
    }
    let bits = |name: &str, width: u32, vector: bool| -> Vec<sdc::PortName> {
        if width == 1 && !vector {
            return vec![sdc::PortName::new(name, None)];
        }
        (0..width)
            .map(|b| sdc::PortName::new(name, Some(i32::try_from(b).unwrap_or(i32::MAX))))
            .collect()
    };
    let mut out = sdc::PortNames::default();
    for op in ir.ops_of(top) {
        let (list, value) = match ir.op_kind(op) {
            OpKind::Input => (&mut out.inputs, ir.op_results(op).next().map(ValueId::new)),
            OpKind::Output => (&mut out.outputs, ir.op_args(op).first().copied()),
            _ => continue,
        };
        let name = ir.str(StrId::new(ir.op_attr(op)[0]));
        let width = ir.value_width(value?);
        list.extend(bits(name, width, ir.port_is_vector(op)));
    }
    for p in ir.inout_ports(top) {
        let names = bits(p.name, p.width, p.vector);
        out.inputs.extend(names.iter().cloned());
        out.outputs.extend(names);
    }
    Some(out)
}

/// `SDC0019` for each `set_driving_cell` of `cmds` (read from `src`, named `file`) that names a
/// library cell the loaded libraries do not have, or not in the library `-library` names. With
/// no libraries loaded nothing is checked: they may be loaded later, and the timer reports the
/// cell when it resolves the command.
fn driving_cell_checks(
    libs: Option<&craft_db::LibSet>,
    cmds: &[craft_db::constraints::Constraint],
    src: &[u8],
    file: &str,
) -> Vec<Diagnostic> {
    let Some(libs) = libs else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in cmds {
        let craft_db::constraints::Cmd::SetDrivingCell {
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
                sdc::SDC0019,
                format!(
                    "{file}:{line}: set_driving_cell names library cell `{lib_cell}`, but {why}"
                ),
            )
            .at(craft_api::diag::Location::Span {
                file: file.to_owned(),
                start: c.at.start.into(),
                end: c.at.end.into(),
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
            "Reads SDC files into the design as typed constraint commands, in the order given. Object queries such as `get_ports` stay unresolved here, except that `sizeof_collection` of a port query counts the ports of the top module (of the netlist, else of the Bit IR, else of the Word IR). The timing commands resolve them against the netlist later.\n\n\
            `mode` names the mode of the files (default: `default`). The timer resolves the constraints of each mode on their own.\n\n\
            Constructs the reader ignores are notes. A command that the reader skips although that can make timing optimistic is a warning (`SDC0015`).\n\n\
            If any file fails, the design is unchanged. The notes and warnings of the files read before the failure are still reported.",
        )
        .with_examples(const { &[
            Example::script(
                "Read the constraints of a small design",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_sdc -files crates/sc-app/help/data/flat.sdc -label constraints
",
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
                craft_api::diag::API0001,
                "`files` names no SDC file",
            ));
        }
        if p.mode.as_deref() == Some("") {
            return Err(Diagnostic::new(
                craft_api::diag::API0001,
                "`mode` is empty: name the mode or leave it out",
            ));
        }
        let mode = p
            .mode
            .clone()
            .unwrap_or_else(|| craft_db::constraints::DEFAULT_MODE.to_owned());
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
                        craft_format::IO0002,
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
            match sc_io::sdc::read_skipping(&src, file, ports.as_ref(), &mut vars, &skips) {
                Ok((cmds, diags)) => {
                    for d in &diags {
                        let count = d.payload["count"].as_u64().unwrap_or(1);
                        if d.code() == sdc::SDC0003 {
                            ignored += count;
                        } else if d.code() == sdc::SDC0015 {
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
                            craft_db::error::DB0214,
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
                        sdc::SDC0027,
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
            let rows: Vec<craft_db::constraints::Constraint> = p
                .unresolved
                .iter()
                .map(|u| craft_db::constraints::Constraint {
                    file: 0,
                    at: craft_db::constraints::SrcSpan { start: 0, end: 0 },
                    cmd: craft_db::constraints::Cmd::KnownMissing {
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
    #[test]
    fn a_skip_file_is_matched_without_dot_components() {
        assert!(super::ends_with_components("/w/a/x.sdc", "./a/x.sdc"));
        assert!(super::ends_with_components("./w/./a/x.sdc", "a/x.sdc"));
        assert!(!super::ends_with_components("/w/ba/x.sdc", "./a/x.sdc"));
        assert!(!super::ends_with_components("/w/data.sdc", "./a.sdc"));
    }
}
