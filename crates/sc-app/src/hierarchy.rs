//! `design.flatten` and `design.keep`: the flat view of a hierarchical netlist and the markers
//! of kept definitions.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_db::Keep;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

/// Adds the hierarchy commands to `reg`.
pub(crate) fn add(reg: &mut Registry) {
    reg.add(Box::new(FlattenCmd));
    reg.add(Box::new(KeepCmd));
}

/// The parameters of `design.flatten`: none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignFlattenParams {}

/// The output of `design.flatten`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DesignFlattened {
    /// Instances of modules that were expanded.
    pub scopes: u32,
    /// Cells added to the top module.
    pub cells: u32,
    /// Nets added to the top module.
    pub nets: u32,
    /// Instances of kept definitions that stay as one unit.
    pub kept: u32,
    /// Modules deleted.
    pub modules: u32,
    /// Nets of the top module that a boundary joined into other nets and that now have no
    /// pin (note `DB0033`).
    pub merged_nets: u32,
}

struct FlattenCmd;

impl Command<Ctx> for FlattenCmd {
    type Params = DesignFlattenParams;
    type Output = DesignFlattened;

    /// Keeps the power intent: the hook of the record follows the instance paths, and `check_change` refuses a change that would lose names.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "design.flatten",
            "Make one flat set of cells and nets and record the hierarchy",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Moves every cell of every module instance into the top module. A cell or net is named by the path of instance names joined with `/` and its local name. Nets on the two sides of a module boundary are one net; it keeps the name of the shallowest level that names it. The expanded instances and the modules nothing else uses are deleted.\n\n\
            The logical hierarchy stays in the database: the tree of instances with the module of each, the definition it is a copy of (`design.uniquify` records its copies), the ports, pins and nets of each level, and the order of the netlist. A hierarchical netlist can be rebuilt from the flat design and this record.\n\n\
            An instance of a definition marked with `design.keep` is not expanded. It stays one cell of the flat view, with the module as its master. A module shared by several instances is expanded once for each; run `design.uniquify` first when the copies are to change apart.\n\n\
            A design with nothing to expand is not changed. A design that was flattened already is flattened again where an instance of a definition that is no longer kept is left as a cell. A boundary that joins two nets of the top module leaves one without pins, and the note `DB0033` names it. The command can be undone and invalidates `placed`, `legal` and `parasitics`.",
        )
        .with_examples(const { &[
            Example::flow(
                "Flatten a module that is used twice",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/hier.v"] }

[[step]]
path = "flatten"
command = "design.flatten"
"#,
            ),
        ]})
        .with_see_also(&["design.uniquify", "design.keep", "floorplan.init"])
        .with_diagnostics(&["DB0013", "DB0023", "DB0024", "DB0029", "DB0030", "DB0032", "DB0033", "DB0043", "PWI0004", "PWI0005", "PWI0006", "PWI0008", "PWI0009", "PWI0013"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: DesignFlattenParams) -> Result<DesignFlattened, Diagnostic> {
        let before = ctx.db.snapshot();
        let mut t = ctx.db.begin();
        let f = sc_db::flatten(&mut t).map_err(Diagnostic::from)?;
        if f.scopes > 0 {
            // A power intent record whose names would not resolve refuses the step; the
            // design stays as it was.
            sc_power_intent::check_change(&before.design, t.design())?;
            // The notes of the transaction hooks (a name of the power intent record that
            // flatten could not follow).
            for n in t.commit("design.flatten").notes {
                ctx.env.emit(n);
            }
        }
        if !f.merged.is_empty() {
            ctx.env.emit(sc_db::merged_note(&f.merged));
        }
        Ok(DesignFlattened {
            merged_nets: u32::try_from(f.merged.len()).unwrap_or(u32::MAX),
            scopes: f.scopes,
            cells: f.cells,
            nets: f.nets,
            kept: f.kept,
            modules: f.modules,
        })
    }
}

/// What a kept definition is.
#[derive(Copy, Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeepKind {
    /// A hard macro or a partition: one unit of the physical hierarchy.
    Block,
    /// A multiply instantiated block: its copies stay identical, and an edit inside one copy
    /// is refused.
    Mib,
    /// Clears the marker.
    None,
}

/// The parameters of `design.keep`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignKeepParams {
    /// The module whose definition is marked. A copy made by `design.uniquify` marks the
    /// definition it was made from.
    pub module: String,
    /// The marker.
    pub kind: KeepKind,
}

/// The output of `design.keep`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DesignKept {
    /// The definition that is marked.
    pub definition: String,
}

struct KeepCmd;

impl Command<Ctx> for KeepCmd {
    type Params = DesignKeepParams;
    type Output = DesignKept;

    /// Keeps the power intent: it only sets a marker on a definition; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "design.keep",
            "Mark a definition as kept: a block or a multiply instantiated block",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Marks the definition of `module` as a block or a multiply instantiated block (`mib`), or clears the marker (`none`). `design.flatten` does not expand an instance of a kept definition.\n\n\
            The copies of a multiply instantiated block stay identical: a database call that adds, deletes or reconnects an object inside one of them is `DB0021`. Moving a copy is not an edit. The marker is part of the design and of its checkpoints. The command can be undone.",
        )
        .with_examples(const { &[
            Example::flow(
                "Keep a module out of the flat view",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/hier.v"] }

[[step]]
path = "keep"
command = "design.keep"
params = { module = "stage", kind = "mib" }
"#,
            ),
        ]})
        .with_see_also(&["design.flatten", "design.uniquify"])
        .with_diagnostics(&["DB0027"])
        .with_undoable(true)
        .with_plain_strings(&["module"])
        .with_facts(&[Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: DesignKeepParams) -> Result<DesignKept, Diagnostic> {
        let keep = match p.kind {
            KeepKind::Block => Some(Keep::Block),
            KeepKind::Mib => Some(Keep::Mib),
            KeepKind::None => None,
        };
        let mut t = ctx.db.begin();
        sc_db::set_keep(&mut t, &p.module, keep).map_err(Diagnostic::from)?;
        let definition = t
            .design()
            .ext::<sc_db::HierRecord>(&sc_db::HIER)
            .map_or(p.module.as_str(), |r| r.definition(&p.module))
            .to_owned();
        let _ = t.commit("design.keep");
        Ok(DesignKept { definition })
    }
}
