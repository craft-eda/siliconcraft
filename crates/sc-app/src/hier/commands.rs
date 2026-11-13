//! `view.colour` and `view.select`: the colours and the selection of the hierarchy of a served
//! view. The state belongs to the view (`super::ViewHier`), so the window, the command line and an
//! agent see the same colours; a change gives a new version and a new tile group name.
//! In a session without a server the state lives for the call only.

use sc_api::command::{
    Command, CommandKind, CommandMeta, Example, Registry as _, Serving, Stability,
};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::colour::{ColourState, Op};
use crate::codes::INSPECT_INVALID;
use crate::registry::Registry;

pub(crate) fn add_all(reg: &mut Registry) {
    reg.add(Box::new(ColourCmd));
    reg.add(Box::new(SelectCmd));
}

/// What `view.colour` does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ColourOp {
    /// Gives the state as it is.
    #[default]
    Get,
    /// Colours `node` with `slot`.
    Set,
    /// Colours the children of `node`, the hues their siblings do not use first.
    Children,
    /// Colours every node at level `depth` after clearing every colour; with `node`, the nodes `depth`
    /// levels below it after clearing the colours below it.
    Depth,
    /// Clears the colour of `node`.
    Clear,
    /// Clears the colours of the nodes below `node`.
    ClearBelow,
    /// Clears every colour.
    ClearAll,
    /// Shows or hides the colour of `node` (`on`).
    Visible,
}

/// The parameters of `view.colour`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ColourParams {
    /// What to do; `get` without it.
    #[serde(default)]
    pub op: ColourOp,
    /// The node of the hierarchy, a number of `design.find` with kind `hier_node` (0 is the top).
    #[serde(default)]
    pub node: Option<u32>,
    /// `set`: the hue, 0 to 11.
    #[serde(default)]
    pub slot: Option<u8>,
    /// `depth`: the level, 1 for the children of the top.
    #[serde(default)]
    pub depth: Option<u32>,
    /// `visible`: whether the colour is drawn.
    #[serde(default)]
    pub on: Option<bool>,
}

/// A coloured node.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ColourRow {
    /// The node.
    pub node: u32,
    /// The instance name.
    pub name: String,
    /// The path of instance names from the top, empty for the top.
    pub path: String,
    /// The hue, 0 to 11.
    pub slot: u8,
    /// Whether the colour is hidden.
    pub hidden: bool,
    /// The cells in the subtree.
    pub cells: u32,
    /// The area of the subtree as a share of the design, in percent.
    pub share: f64,
    /// The box `[x0, y0, x1, y1]` in DBU of the placed cells of the subtree.
    pub bbox: Option<[i32; 4]>,
}

/// The state of the colours and the selection.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ColourOut {
    /// The version of the state: it grows with every change.
    pub version: u64,
    /// The digest of the state, the name of its tile group `hier-<digest>` (`0` when empty).
    pub digest: String,
    /// The coloured nodes in tree order.
    pub colours: Vec<ColourRow>,
    /// The selected nodes in tree order.
    pub selection: Vec<u32>,
    /// The hues of the palette.
    pub hues: u8,
}

/// The state of a view with no colour and no selection.
fn empty_out() -> ColourOut {
    ColourOut {
        version: 0,
        digest: ColourState::default().digest(),
        colours: Vec::new(),
        selection: Vec::new(),
        hues: super::colour::SLOTS,
    }
}

fn out(h: &super::HierIndex, version: u64, state: &ColourState) -> ColourOut {
    ColourOut {
        version,
        digest: state.digest(),
        colours: state
            .colours
            .iter()
            .map(|(n, c)| ColourRow {
                node: *n,
                name: h.name(*n).to_owned(),
                path: h.path(*n).to_owned(),
                slot: c.slot,
                hidden: c.hidden,
                cells: h.sub(*n).cells,
                share: h.share(*n),
                bbox: h.sub(*n).placed().then(|| h.sub(*n).bbox),
            })
            .collect(),
        selection: state.selection.iter().copied().collect(),
        hues: super::colour::SLOTS,
    }
}

macro_rules! flat_example {
    ($title:literal, $id:literal, $params:literal) => {
        Example::flow(
            $title,
            concat!(
                "[[step]]\npath = \"load\"\ncommand = \"lib.load\"\n",
                "params = { corner = \"tt\", sclib = [\"out/help/hd.sclib\"] }\n\n",
                "[[step]]\npath = \"netlist\"\ncommand = \"io.read_verilog\"\n",
                "params = { files = [\"crates/sc-app/help/data/hier.v\"] }\n\n",
                "[[step]]\npath = \"flatten\"\ncommand = \"design.flatten\"\n\n",
                "[[step]]\npath = \"query\"\ncommand = \"",
                $id,
                "\"\nparams = ",
                $params,
                "\n"
            ),
        )
    };
}

fn meta(id: &'static str, summary: &'static str, description: &'static str) -> CommandMeta {
    CommandMeta::new(
        id,
        summary,
        CommandKind::Query,
        Stability::Experimental,
        &[],
        &[],
    )
    .with_description(description)
    .with_serving(Serving::Yes)
    .with_facts(&[Fact::Netlist], &[], &[])
}

struct ColourCmd;

impl Command<Ctx> for ColourCmd {
    type Params = ColourParams;
    type Output = ColourOut;

    fn meta(&self) -> CommandMeta {
        meta(
            "view.colour",
            "Colour the hierarchy of the design",
            "Colours the nodes of the recorded hierarchy (the instance tree that `design.flatten` records; a node is a number of `design.find` with kind `hier_node`, 0 is the top). A hierarchy is drawn in its own colour, else in that of its nearest coloured ancestor, else uncoloured, and a deeper colour wins. The palette has 12 hues (`slot` 0 to 11); with more coloured hierarchies than hues they repeat. `op` is `get` (the state, the default), `set` (`node` and `slot`), `children` (every child of `node` without a colour of its own takes the hue its siblings use least, the lowest first, so the unused hues come first), `depth` (clears all colours, then colours every node at level `depth` in the order of their area, the largest first; with `node`, clears the colours below it and colours the nodes `depth` levels below it with the hues in least use), `clear` (`node`), `clear_below` (the colours below `node`), `clear_all`, and `visible` (`node` and `on`: a hidden colour draws its cells uncoloured and keeps its hue). The answer is the state: its `version`, its `digest` (the name of the tile group `hier-<digest>`) and the coloured nodes. A node that is not in the hierarchy, a slot above 11, a node without children or a level the hierarchy does not reach is `APP1415`; a design without a recorded hierarchy is `APP1416`.\n\n\
            The viewer server keeps the state per content id, so the window and the command line show the same colours; a session keeps it for the call only.",
        )
        .with_examples(const { &[
            flat_example!("Colour the children of the top and read the state", "view.colour", "{ op = \"children\", node = 0 }"),
        ] })
        .with_see_also(&["view.select", "design.find", "design.object"])
        .with_diagnostics(&["APP1415", "APP1416"])
    }

    fn run(&self, ctx: &mut Ctx, p: ColourParams) -> Result<ColourOut, Diagnostic> {
        let need =
            |what: &str| Diagnostic::new(INSPECT_INVALID, format!("this `op` needs `{what}`"));
        let op = match p.op {
            ColourOp::Get => Op::Get,
            ColourOp::Set => Op::Set(
                p.node.ok_or_else(|| need("node"))?,
                p.slot.ok_or_else(|| need("slot"))?,
            ),
            ColourOp::Children => Op::Children(p.node.ok_or_else(|| need("node"))?),
            ColourOp::Depth => Op::Depth(p.depth.ok_or_else(|| need("depth"))?, p.node),
            ColourOp::Clear => Op::Clear(p.node.ok_or_else(|| need("node"))?),
            ColourOp::ClearBelow => Op::ClearBelow(p.node.ok_or_else(|| need("node"))?),
            ColourOp::ClearAll => Op::ClearAll,
            ColourOp::Visible => Op::Visible(
                p.node.ok_or_else(|| need("node"))?,
                p.on.ok_or_else(|| need("on"))?,
            ),
        };
        let snap = ctx.db.snapshot();
        let view = super::of(ctx);
        let h = match view.index(&snap.design) {
            Ok(h) => h,
            // Nothing is coloured in a design that has no hierarchy: `get` says so.
            Err(_) if op == Op::Get && *view.store().current() == ColourState::default() => {
                return Ok(empty_out());
            }
            Err(e) => return Err(e),
        };
        let mut store = view.store();
        let next = store.current().apply(h, op)?;
        store.set(next);
        Ok(out(h, store.version(), store.current()))
    }
}

/// What `view.select` does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SelectOp {
    /// Gives the selection as it is.
    #[default]
    Get,
    /// Selects exactly `nodes`.
    Set,
    /// Adds `nodes`; a node that is selected already is taken out.
    Add,
    /// Selects nothing.
    Clear,
}

/// The parameters of `view.select`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SelectParams {
    /// What to do; `get` without it.
    #[serde(default)]
    pub op: SelectOp,
    /// The nodes of the hierarchy.
    #[serde(default)]
    pub nodes: Vec<u32>,
}

struct SelectCmd;

impl Command<Ctx> for SelectCmd {
    type Params = SelectParams;
    type Output = ColourOut;

    fn meta(&self) -> CommandMeta {
        meta(
            "view.select",
            "Select hierarchies of the design",
            "Selects nodes of the recorded hierarchy (numbers of `design.find` with kind `hier_node`); the viewer draws the cells of the selected hierarchies in the highlight colour and dims the rest. `op` is `get` (the default), `set` (exactly `nodes`), `add` (`nodes` join the selection, a selected one is taken out) or `clear`. A node that is not in the hierarchy is `APP1415`. The answer is the state of `view.colour`. The viewer server keeps the selection with the colours of the view.",
        )
        .with_examples(const { &[
            flat_example!("Select the top", "view.select", "{ op = \"set\", nodes = [0] }"),
        ] })
        .with_see_also(&["view.colour", "design.find"])
        .with_diagnostics(&["APP1415", "APP1416"])
    }

    fn run(&self, ctx: &mut Ctx, p: SelectParams) -> Result<ColourOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let view = super::of(ctx);
        let h = match view.index(&snap.design) {
            Ok(h) => h,
            Err(_)
                if p.op == SelectOp::Get && *view.store().current() == ColourState::default() =>
            {
                return Ok(empty_out());
            }
            Err(e) => return Err(e),
        };
        let mut store = view.store();
        let next = match p.op {
            SelectOp::Get => store.current().clone(),
            SelectOp::Set => store.current().select(h, Some(&p.nodes), false)?,
            SelectOp::Add => store.current().select(h, Some(&p.nodes), true)?,
            SelectOp::Clear => store.current().select(h, None, false)?,
        };
        store.set(next);
        Ok(out(h, store.version(), store.current()))
    }
}
