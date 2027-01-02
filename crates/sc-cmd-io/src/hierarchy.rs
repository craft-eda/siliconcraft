//! `design.flatten` and `design.block`: the flat view of a hierarchical netlist and the blocks.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::{Fact, SYNTH_CONTRACTS};
use craft_core::names::NameLookup;
use craft_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes::BLOCK_UNKNOWN;

/// Adds the hierarchy commands to `reg`.
pub(crate) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(FlattenCmd));
    reg.add(Box::new(BlockCmd));
}

/// The parameters of `design.flatten`: none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DesignFlattenParams {}

/// The output of `design.flatten`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct DesignFlattened {
    /// Instances of modules that were expanded.
    pub scopes: u32,
    /// Cells added to the top module.
    pub cells: u32,
    /// Nets added to the top module.
    pub nets: u32,
    /// Instances of blocks that stay as one unit.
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
            The logical hierarchy stays in the database: the tree of instances with the module of each, the definition it is a copy of (the `uniquify` stage of `synthesize` records its copies), the ports, pins and nets of each level, and the order of the netlist. A hierarchical netlist can be rebuilt from the flat design and this record.\n\n\
            An instance of a block (`design.block`) is not expanded. It stays one cell of the flat view, with the module as its master. A module shared by several instances is expanded once for each; run the `uniquify` stage of `synthesize` first when the copies are to change apart.\n\n\
            A design with nothing to expand is not changed. A design that was flattened already is flattened again where an instance of a definition that is no longer a block is left as a cell. A boundary that joins two nets of the top module leaves one without pins, and the note `DB0033` names it. The command can be undone and invalidates `placed`, `legal` and `parasitics`.",
        )
        .with_examples(const { &[
            Example::script(
                "Flatten a module that is used twice",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-app/help/data/hier.v -label netlist
design.flatten -label flatten
",
            ),
        ]})
        .with_see_also(&["synthesize", "design.block", "floorplan.init"])
        .with_diagnostics(&["DB0013", "DB0023", "DB0029", "DB0030", "DB0032", "DB0033", "DB0043", "DB0047", "PWI0004", "PWI0005", "PWI0006", "PWI0008", "PWI0009", "PWI0013"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: DesignFlattenParams) -> Result<DesignFlattened, Diagnostic> {
        // The walks to the sinks behind the pins of the kept scopes run on all threads.
        let f = sc_synth::flatten_design(&mut ctx.db, &mut ctx.env)?;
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

/// The parameters of `design.block`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DesignBlockParams {
    /// The RTL name of the definition. Every module elaborated from it (each parameter set)
    /// and every module of the design with that name, or copied from it by the `uniquify` stage of `synthesize`,
    /// is a block.
    pub module: String,
}

/// The output of `design.block`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct DesignBlocked {
    /// The definition that is a block.
    pub definition: String,
}

struct BlockCmd;

/// The row of `design.block` in the contracts: it names a definition, so it needs no fact.
fn block_contract() -> &'static craft_api::fact::SynthContract {
    #[allow(clippy::expect_used, reason = "the table has a row for design.block")]
    SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == "design.block")
        .expect("SYNTH_CONTRACTS has a row for design.block")
}

/// True when some module of the Word IR is elaborated from `module`, or a live module of the
/// design has the name.
fn names_a_module(d: &craft_db::Design, module: &str) -> bool {
    let in_word = d
        .ext::<craft_word::WordIr>(&craft_word::WORD)
        .is_some_and(|w| {
            w.modules().into_iter().any(|m| {
                sc_synth::is_module_of(
                    d.ext::<craft_db::HierRecord>(&craft_db::HIER),
                    w.module_name(m),
                    module,
                )
            })
        });
    in_word
        || (0..d.modules.len())
            .any(|m| *d.modules.alive.get(m) && d.name(*d.modules.name.get(m)) == module)
}

impl Command<Ctx> for BlockCmd {
    type Params = DesignBlockParams;
    type Output = DesignBlocked;

    /// Keeps the power intent: it only sets a marker on a definition; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "design.block",
            "Make a definition a block",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Makes the definition `module` a block, by its RTL name. Every module of the Word IR elaborated from it (each parameter set) and every module of the design with that name, or copied from it by the `uniquify` stage of `synthesize`, is a block. The command works before the design has modules: the marker is a name, and a name that no module of the Word IR or the design comes from is `APP1446`.\n\n\
            A block is a kept scope; it is not crossed: the stage `lower` copies every instance but those of the blocks. `design.flatten` does not expand an instance of it, and no constant, equality, unread or register fact passes its ports in either direction in the stage `lower`, the stage `dce` and `synth.check`. The logic optimisation works inside it as in any module, and its ports and their names stay. A the stage `lower` that ran before the command did not apply it: run the stage `lower` again.\n\n\
            A block module that occurs more than once (counted on the definition graph, for each module) is a multiply instantiated block: a database call that adds, deletes or reconnects an object inside it is `DB0021`. A block module that occurs once can be edited. A copy that the `uniquify` stage of `synthesize` makes is a module of its own with one occurrence: it is a block (a fixed boundary), is not guarded, and later stages may change it for its own context, so copies of a block may differ. Adding or deleting an instance of a module can change the count, and the set of guarded modules follows. Moving a copy is not an edit. The marker is part of the design and of its checkpoints. The command can be undone; there is no command that removes a block.",
        )
        .with_examples(const { &[
            Example::script(
                "Make a module a block",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-app/help/data/hier.v -label netlist
design.block -module stage -label block
",
            ),
        ]})
        .with_see_also(&["design.flatten", "synthesize"])
        .with_diagnostics(&["APP1446"])
        .with_undoable(true)
        .with_plain_strings(&["module"])
        .with_facts(
            block_contract().requires,
            block_contract().provides,
            block_contract().invalidates,
        )
    }

    fn run(&self, ctx: &mut Ctx, p: DesignBlockParams) -> Result<DesignBlocked, Diagnostic> {
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        if !names_a_module(&snap.design, &p.module) {
            return Err(Diagnostic::new(
                BLOCK_UNKNOWN,
                format!(
                    "no module of the Word IR or of the design comes from the definition {}",
                    p.module
                ),
            ));
        }
        let mut t = ctx.db.begin();
        craft_db::set_block(&mut t, &p.module).map_err(Diagnostic::from)?;
        let definition = t
            .design()
            .ext::<craft_db::HierRecord>(&craft_db::HIER)
            .map_or(p.module.as_str(), |r| r.definition(&p.module))
            .to_owned();
        let _ = t.commit("design.block");
        Ok(DesignBlocked { definition })
    }
}
