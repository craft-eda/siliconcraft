//! `io.write_sdc`: the constraints of a design as SDC.
//!
//! The text is made by `sc_io::sdc::write` from the stored commands of one mode, in the order
//! they were read. A design with several modes needs the mode named. The command is serial: its
//! work is one pass over the commands, which are few against the design.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes::{SDC_WRITE_MODE_UNKNOWN, SDC_WRITE_MODE_UNNAMED};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(WriteSdcCmd));
}

/// The parameters of `io.write_sdc`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteSdcParams {
    /// The SDC file to write.
    pub path: String,
    /// The mode whose constraints are written. Needed when the design has more than one mode;
    /// without it a design with one mode writes that mode.
    #[serde(default)]
    pub mode: Option<String>,
}

/// The output of `io.write_sdc`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SdcWritten {
    /// The file, as given.
    pub path: String,
    /// The mode written.
    pub mode: String,
    /// The number of SDC commands written.
    pub commands: u32,
}

struct WriteSdcCmd;

impl Command<Ctx> for WriteSdcCmd {
    type Params = WriteSdcParams;
    type Output = SdcWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_sdc",
            "Write the constraints as SDC",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Writes the constraints of one mode as SDC 2.2 to `path`: every command the SDC reader stores, in the order it was read, with all its options. Reading the file with `io.read_sdc` gives the same constraints (spans aside). Object queries are written as the queries that were read; the file holds no resolved names.\n\n\
            A setting that is not an SDC command, such as the latency at the ports set by `timing.set_io_latency`, is left out with `SDC0028`; the declarations of the flow for objects the netlist cannot have are left out with `SDC0029`. A name or text that cannot be written so that it reads back as itself is `SDC0030`, a number that is not finite `SDC0031`, a constraint that lacks a part SDC needs `SDC0032`; nothing is written then.\n\n\
            A design with more than one mode needs `mode` (`APP1443`); a mode the design does not have is `APP1442`. The command changes nothing in the design.",
        )
        .with_examples(const { &[
            Example::flow(
                "Write the constraints that were read",
                r#"[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "sdc"
command = "io.write_sdc"
params = { path = "out/help/flat_out.sdc" }
"#,
            ),
        ]})
        .with_see_also(&["io.read_sdc", "io.write_spef"])
        .with_diagnostics(&["SDC0028", "SDC0029", "SDC0030", "SDC0031", "SDC0032", "APP1442", "APP1443", "IO0002"])
        .with_outputs(&["path"])
        .with_plain_strings(&["mode"])
        .with_summary(&["io.sdc.commands"])
        .with_facts(&[Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteSdcParams) -> Result<SdcWritten, Diagnostic> {
        let snap = ctx.db.snapshot();
        let all = &snap.design.constraints;
        let modes = all.modes();
        let mode = match p.mode {
            Some(m) if modes.contains(&m.as_str()) => m,
            Some(m) => {
                return Err(Diagnostic::new(
                    SDC_WRITE_MODE_UNKNOWN,
                    format!(
                        "the design has no mode `{m}`; its modes are: {}",
                        modes.join(", ")
                    ),
                ));
            }
            None => match modes.as_slice() {
                [] => sc_db::constraints::DEFAULT_MODE.to_owned(),
                [one] => (*one).to_owned(),
                _ => {
                    return Err(Diagnostic::new(
                        SDC_WRITE_MODE_UNNAMED,
                        format!(
                            "the design has {} modes ({}); name one with `mode`",
                            modes.len(),
                            modes.join(", ")
                        ),
                    ));
                }
            },
        };
        let written = sc_io::sdc::write(&all.of_mode(&mode)).map_err(|mut errs| {
            let first = errs.remove(0);
            for e in errs {
                ctx.env.emit(e);
            }
            first
        })?;
        for d in written.diags {
            ctx.env.emit(d);
        }
        std::fs::write(&p.path, &written.text).map_err(|e| {
            Diagnostic::new(sc_format::IO0002, format!("cannot write {}: {e}", p.path))
        })?;
        ctx.env
            .events
            .metric(None, "io.sdc.commands", f64::from(written.commands));
        Ok(SdcWritten {
            path: p.path,
            mode,
            commands: written.commands,
        })
    }
}
