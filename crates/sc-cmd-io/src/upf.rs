//! `io.read_upf`: reads UPF power intent files into the power intent record.

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(ReadUpfCmd));
    reg.add(Box::new(WriteUpfCmd));
}

/// The parameters of `io.read_upf`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadUpfParams {
    /// The UPF files, read in this order by one interpreter. A file that one of them loads
    /// with `load_upf` is found relative to the loading file and must be below the folder of a
    /// file named here.
    pub files: Vec<String>,
}

/// The strategies of the record, by kind.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct UpfStrategies {
    /// `set_isolation`.
    pub isolation: u32,
    /// `set_level_shifter`.
    pub level_shifter: u32,
    /// `set_repeater`.
    pub repeater: u32,
    /// `set_retention`.
    pub retention: u32,
}

/// The output of `io.read_upf`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct UpfRead {
    /// The number of power domains.
    pub domains: u32,
    /// The number of supply ports.
    pub supply_ports: u32,
    /// The number of supply nets.
    pub supply_nets: u32,
    /// The number of supply sets.
    pub supply_sets: u32,
    /// The number of strategies of each kind. They are candidates: which one applies to which
    /// port is decided by the steps that use them.
    pub strategies: UpfStrategies,
    /// The number of power states of all objects.
    pub power_states: u32,
    /// The number of power switches.
    pub switches: u32,
    /// The notes and warnings of the read, by code.
    pub notes: BTreeMap<String, u32>,
}

struct ReadUpfCmd;

impl Command<Ctx> for ReadUpfCmd {
    type Params = ReadUpfParams;
    type Output = UpfRead;

    /// Keeps the power intent: it makes the record.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_upf",
            "Read UPF power intent files into the design",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["files"],
        )
        .with_keeps_power_intent()
        .with_description(
            "Reads IEEE 1801-2018 (UPF) files as Tcl, in the order given, resolves their names against the netlist and keeps the result as the power intent record of the design: the power domains with their elements, the supplies, the power states, the switches, and the isolation, level shifter, repeater and retention strategies as candidates. The instances the files place by hand (`-instance`) are named in the strategies.\n\n\
            Read the netlist and load the libraries first. The supply pins of the library cells are the implicit supply ports of their instances. A design takes one read, so give all files in one call; a second read is an error. A failed read leaves the design as it was. The step reports the counts of the record and the notes of the read by code.",
        )
        .with_examples(const { &[
            Example::flow(
                "Read the power intent of a small design",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "intent"
command = "io.read_upf"
params = { files = ["crates/sc-app/help/data/flat.upf"] }
"#,
            ),
        ]})
        .with_see_also(&["io.read_verilog", "lib.load", "design.flatten"])
        .with_diagnostics(&["PWI0001", "PWI0002", "PWI0003", "PWI0004", "PWI0005", "PWI0006", "PWI0007", "PWI0008", "PWI0009", "PWI0010", "PWI0011", "PWI0012", "UPF0001", "UPF0004", "UPF0005", "UPF0013", "UPF0014", "UPF0015"])
        .with_undoable(true)
        .with_facts(&[Fact::Library, Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: ReadUpfParams) -> Result<UpfRead, Diagnostic> {
        if p.files.is_empty() {
            return Err(Diagnostic::new(
                sc_api::diag::API0001,
                "`files` names no UPF file",
            ));
        }
        let snap = ctx.db.snapshot();
        let read = sc_power_intent::read_upf(&snap.design, &p.files);
        drop(snap);
        match read {
            Ok((rec, notes)) => {
                let counts = sc_power_intent::Counts::of(&rec.intent, &notes);
                let mut t = ctx.db.begin();
                if let Err(e) = t.set_extension(Arc::new(rec)) {
                    drop(t);
                    return Err(Diagnostic::from(e));
                }
                let committed = t.commit("io.read_upf");
                for n in committed.notes.into_iter().chain(notes) {
                    ctx.env.emit(n);
                }
                Ok(UpfRead {
                    domains: counts.domains,
                    supply_ports: counts.supply_ports,
                    supply_nets: counts.supply_nets,
                    supply_sets: counts.supply_sets,
                    strategies: UpfStrategies {
                        isolation: counts.isolation,
                        level_shifter: counts.level_shifter,
                        repeater: counts.repeater,
                        retention: counts.retention,
                    },
                    power_states: counts.power_states,
                    switches: counts.switches,
                    notes: counts.notes,
                })
            }
            Err(diags) => Err(fail(ctx, diags, "reading UPF")),
        }
    }
}

/// The parameters of `io.write_upf`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteUpfParams {
    /// The UPF file to write.
    pub path: String,
}

/// The output of `io.write_upf`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct UpfWritten {
    /// The file written.
    pub path: String,
    /// The number of commands written.
    pub commands: u32,
}

struct WriteUpfCmd;

impl Command<Ctx> for WriteUpfCmd {
    type Params = WriteUpfParams;
    type Output = UpfWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_upf",
            "Write the power intent of the design as UPF",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Writes the power intent record of the design (see `io.read_upf`) as UPF commands to `path`: the power domains, supplies, power states, switches, strategies, cell definitions, power models and attributes. The file reads back to the same record. The commands are in the order of the files they came from, with rooted names and `set_scope` where the scope changes; the form is the current one of IEEE 1801-2018, except for a legacy power state table, which is written as `create_pst` and `add_pst_state` because no current form holds it, and for the supply states of an object when one has a minimum or maximum voltage, which are written as `add_port_state` because `add_supply_state` has no form for them. What a power model made when it was applied is not written, the `apply_power_model` is. The file and line of each command, and what comes from the design and its library, are not part of the file.\n\n\
            A design without a record is `PWI0015`; a record that UPF cannot express is `PWI0016` and nothing is written. The step does not read the file back.",
        )
        .with_examples(const { &[
            Example::flow(
                "Write the power intent of a small design",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "intent"
command = "io.read_upf"
params = { files = ["crates/sc-app/help/data/flat.upf"] }

[[step]]
path = "write"
command = "io.write_upf"
params = { path = "out/help/flat_out.upf" }
"#,
            ),
        ]})
        .with_outputs(&["path"])
        .with_see_also(&["io.read_upf"])
        .with_diagnostics(&["IO0002", "PWI0015", "PWI0016"])
        .with_facts(&[Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteUpfParams) -> Result<UpfWritten, Diagnostic> {
        let snap = ctx.db.snapshot();
        let Some(rec) = sc_power_intent::PowerIntent::of(&snap.design) else {
            return Err(Diagnostic::new(
                sc_power_intent::codes::NO_RECORD,
                "the design has no power intent record; read UPF files with `io.read_upf` first",
            ));
        };
        let text = sc_upf::write(&rec.intent)
            .map_err(|e| Diagnostic::new(sc_power_intent::codes::UNWRITABLE, e.to_string()))?;
        drop(snap);
        std::fs::write(&p.path, &text).map_err(|e| {
            Diagnostic::new(sc_format::IO0002, format!("cannot write {}: {e}", p.path))
        })?;
        let commands = text
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("set_scope"))
            .count();
        Ok(UpfWritten {
            path: p.path,
            commands: u32::try_from(commands).unwrap_or(u32::MAX),
        })
    }
}
