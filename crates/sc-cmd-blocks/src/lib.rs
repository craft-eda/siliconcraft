//! The `blocks.*` commands: check a floorplan constraint file against a netlist part and a base
//! floorplan part of the placement bundle, and resolve it into a new floorplan part. The model
//! and the checks are those of `sc-blocks`.

use std::path::Path;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;
use sc_blocks::resolve::part_folder;
use sc_blocks::{Constraints, Resolved};
use sc_bundle::{Floorplan, Netlist};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Adds the `blocks.*` commands to `reg`.
pub fn register(reg: &mut dyn craft_api::command::Registry<Ctx>) {
    reg.add(Box::new(CheckCmd));
    reg.add(Box::new(ResolveCmd));
}

/// The parameters of `blocks.check`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckParams {
    /// The constraint file (`sc.blocks` TOML).
    pub constraints: String,
    /// The manifest of the netlist part (`netlist.json` in its folder).
    pub netlist: String,
    /// The manifest of the base floorplan part of that netlist (`floorplan.json` in its folder):
    /// die, rows, positions, fixed nodes.
    pub floorplan: String,
}

/// The parameters of `blocks.resolve`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolveParams {
    /// The constraint file (`sc.blocks` TOML).
    pub constraints: String,
    /// The manifest of the netlist part (`netlist.json` in its folder).
    pub netlist: String,
    /// The manifest of the base floorplan part of that netlist (`floorplan.json` in its folder):
    /// die, rows, positions, fixed nodes.
    pub floorplan: String,
    /// The folder of the new floorplan part; not the folder of the base part.
    pub out: String,
}

/// One block of the result.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BlockView {
    /// The block path.
    pub path: String,
    /// The parent block path, if any.
    pub parent: Option<String>,
    /// `hard` or `soft`.
    pub kind: String,
    /// The master, if any.
    pub master: Option<String>,
    /// The orientation.
    pub orient: String,
    /// The placed rectangles `[x0, y0, x1, y1]`.
    pub boxes: Vec<[i32; 4]>,
    /// The utilisation of the shape (movable cell area over the free area), when there is free
    /// area.
    pub utilisation: Option<f64>,
    /// The utilisation limit that applies, if any.
    pub limit: Option<f64>,
}

/// The output of `blocks.check`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CheckOutput {
    /// The blocks in file order.
    pub blocks: Vec<BlockView>,
    /// The nodes of the netlist part.
    pub nodes: u64,
    /// The pins with oriented offsets in the new part.
    pub oriented_pins: u64,
    /// The blockages of the new part.
    pub blockages: u64,
}

/// The output of `blocks.resolve`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ResolveOutput {
    /// The folder of the new floorplan part.
    pub out: String,
    /// The blake3 hash of its manifest, 64 hex digits.
    pub floorplan: String,
    /// What was checked.
    #[serde(flatten)]
    pub check: CheckOutput,
}

/// Reads the inputs and resolves; every diagnostic is emitted in order, and a run with an error
/// fails with the first error.
fn run_resolve(
    ctx: &mut Ctx,
    constraints: &str,
    netlist: &str,
    floorplan: &str,
) -> Result<(Resolved, Netlist), Diagnostic> {
    let c = Constraints::read(Path::new(constraints))?;
    let net = Netlist::open(part_folder(Path::new(netlist), sc_bundle::NETLIST_FILE)?)?;
    let base = Floorplan::open(part_folder(
        Path::new(floorplan),
        sc_bundle::FLOORPLAN_FILE,
    )?)?;
    match sc_blocks::resolve(&c, &net, &base) {
        Ok(r) => {
            for d in &r.notes {
                ctx.env.events.diag(None, d.clone());
            }
            Ok((r, net))
        }
        Err(refused) => {
            for d in refused.others {
                ctx.env.events.diag(None, d);
            }
            Err(refused.error)
        }
    }
}

fn view(r: &Resolved, net: &Netlist) -> CheckOutput {
    let blocks = &r.header.blocks;
    CheckOutput {
        blocks: blocks
            .iter()
            .zip(&r.utilisation)
            .map(|(b, u)| BlockView {
                path: b.path.clone(),
                parent: b.parent.map(|p| blocks[p as usize].path.clone()),
                kind: match b.kind {
                    sc_bundle::BlockKind::Hard => "hard",
                    sc_bundle::BlockKind::Soft => "soft",
                }
                .to_owned(),
                master: b.master.clone(),
                orient: format!("{:?}", b.orient),
                boxes: b.boxes.clone(),
                utilisation: u.utilisation,
                limit: u.limit,
            })
            .collect(),
        nodes: net.nodes() as u64,
        oriented_pins: r.pin_fix.0.len() as u64,
        blockages: r.blockage_cap.len() as u64,
    }
}

struct CheckCmd;

impl Command<Ctx> for CheckCmd {
    type Params = CheckParams;
    type Output = CheckOutput;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "blocks.check",
            "Check a floorplan constraint file against a placement bundle",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["constraints", "netlist", "floorplan"],
        )
        .with_description(
            "Reads a floorplan constraint file (`sc.blocks`), checks it against the clusters of a netlist part and the die of a base floorplan part, and runs every check of `blocks.resolve` without writing a part: the block tree, the shapes in the die and in their parents, the siblings apart, the fixed nodes inside their blocks after they move with them, the macro arrays and the utilisation of each block. The output lists the blocks with their placed rectangles and utilisation. A file with an error fails with the first error after the others.",
        )
        .with_examples(const { &[Example::command(
            "Check the constraints of the example bundle",
            "blocks check --constraints out/help/blocks/blocks.toml --netlist out/help/blocks/netlist/netlist.json --floorplan out/help/blocks/floorplan/floorplan.json",
        )] })
        .with_see_also(&["blocks.resolve"])
    }

    fn run(&self, ctx: &mut Ctx, p: CheckParams) -> Result<CheckOutput, Diagnostic> {
        let (r, net) = run_resolve(ctx, &p.constraints, &p.netlist, &p.floorplan)?;
        Ok(view(&r, &net))
    }
}

struct ResolveCmd;

impl Command<Ctx> for ResolveCmd {
    type Params = ResolveParams;
    type Output = ResolveOutput;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "blocks.resolve",
            "Write the floorplan part of a floorplan constraint file",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["constraints", "netlist", "floorplan"],
        )
        .with_outputs(&["out"])
        .with_description(
            "Checks a floorplan constraint file as `blocks.check` does, then writes the new floorplan part into `out`: the die and rows of the base part, the block table of the file, a box set per block, every node in the box set of its innermost block, nodes moved and mirrored with their blocks, macros anchored to the die or laid out by macro arrays, the oriented pin offsets, and the blockages of the file and of the block density caps. Nothing is written when a check fails.",
        )
        .with_examples(const { &[Example::command(
            "Resolve the constraints of the example bundle into a new floorplan part",
            "blocks resolve --constraints out/help/blocks/blocks.toml --netlist out/help/blocks/netlist/netlist.json --floorplan out/help/blocks/floorplan/floorplan.json --out out/help/blocks/resolved",
        )] })
        .with_see_also(&["blocks.check"])
    }

    fn run(&self, ctx: &mut Ctx, p: ResolveParams) -> Result<ResolveOutput, Diagnostic> {
        sc_blocks::resolve::check_out(
            Path::new(&p.out),
            part_folder(Path::new(&p.floorplan), sc_bundle::FLOORPLAN_FILE)?,
        )?;
        let (r, net) = run_resolve(ctx, &p.constraints, &p.netlist, &p.floorplan)?;
        let hash = r.write(Path::new(&p.out), net.manifest_hash())?;
        Ok(ResolveOutput {
            out: p.out.clone(),
            floorplan: sc_bundle::hex(&hash),
            check: view(&r, &net),
        })
    }
}
