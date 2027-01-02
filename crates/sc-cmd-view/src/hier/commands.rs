//! `view.colour` and `view.select`: the colours and the selection of the hierarchy of a served
//! view. The state belongs to the view (`super::ViewHier`), so the window, the command line and an
//! agent see the same colours; a change gives a new version and a new tile group name.
//! In a session without a server the state lives for the call only.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Serving, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::colour::{ColourState, Entry, Op};
use craft_cmd_base::codes::INSPECT_INVALID;

pub(crate) fn add_all(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(ColourCmd));
    reg.add(Box::new(SelectCmd));
}

/// What `view.colour` does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ColourOp {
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
pub(crate) struct ColourParams {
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
    /// `visible`: whether the colour is drawn; without `node` it is every colour.
    #[serde(default)]
    pub on: Option<bool>,
    /// `get`: the version the caller has; when it is still the version of the state the answer is
    /// `unchanged` with no rows, so a poll costs nothing.
    #[serde(default)]
    pub since: Option<u64>,
    /// `get`: nodes whose shown colour the answer gives in `shown`, at most [`MAX_SHOWN`] (the rows
    /// a window shows).
    #[serde(default)]
    pub nodes: Vec<u32>,
    /// `get`: the block of nodes whose shown colour the answer gives in `shown`: the nodes from this
    /// one on, at most [`MAX_SHOWN`], clipped at the end of the hierarchy. A window that asks the
    /// blocks it needs asks the same request for a state as long as the state is the same.
    #[serde(default)]
    pub shown_from: Option<u32>,
    /// `get`: the rows of the coloured nodes start after this node (tree order), for the next page.
    #[serde(default)]
    pub after: Option<u32>,
    /// `get`: the most rows, 1 to [`MAX_ROWS`] ([`MAX_ROWS`] without it).
    #[serde(default)]
    pub limit: Option<u32>,
}

/// The most coloured rows an answer carries (`colours_total` says how many there are; `next` asks
/// the page after).
pub(crate) const MAX_ROWS: usize = 500;
/// The most nodes `nodes` may name.
pub(crate) const MAX_SHOWN: u32 = 200;

/// The colour a node shows.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ShownColour {
    /// The node.
    pub node: u32,
    /// The hue it is drawn in, 0 to 11; none when no colour reaches it or the colour that
    /// reaches it is hidden.
    pub slot: Option<u8>,
    /// The node the colour is set on (the node itself for its own colour), when one reaches it.
    pub from: Option<u32>,
}

/// A coloured node.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ColourRow {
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
    /// The area-weighted centre `[x, y]` in DBU of the placed cells of the subtree.
    pub centre: Option<[i32; 2]>,
}

/// The state of the colours and the selection.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ColourOut {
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
    /// True when `since` was the version of the state: nothing else but the version and the digest
    /// is in the answer.
    pub unchanged: bool,
    /// How many nodes are coloured; `colours` has at most 500 of them.
    pub colours_total: u32,
    /// The cells that no colour reaches (a hidden colour reaches none).
    pub uncoloured_cells: u64,
    /// The share of the design's area that the cells of the top itself hold, in percent.
    pub own_share: f64,
    /// The cells of the selected hierarchies, one count for a hierarchy inside another.
    pub selected_cells: u64,
    /// How many coloured nodes are shown (not hidden).
    pub visible_total: u32,
    /// The hues in use, ascending.
    pub used: Vec<u8>,
    /// The level every coloured node is at, when they are all at one.
    pub depth: Option<u32>,
    /// The last node of `colours` when more rows follow: the `after` of the next page.
    pub next: Option<u32>,
    /// The colour each node of `nodes` shows, in the order asked.
    pub shown: Vec<ShownColour>,
}

/// The state of a view with no colour and no selection.
fn empty_out() -> ColourOut {
    ColourOut {
        version: 0,
        digest: ColourState::default().digest(),
        colours: Vec::new(),
        selection: Vec::new(),
        hues: super::colour::SLOTS,
        unchanged: false,
        colours_total: 0,
        uncoloured_cells: 0,
        own_share: 0.0,
        selected_cells: 0,
        visible_total: 0,
        used: Vec::new(),
        depth: None,
        next: None,
        shown: Vec::new(),
    }
}

/// The answer for a caller that has the version already.
fn unchanged_out(version: u64, state: &ColourState) -> ColourOut {
    ColourOut {
        version,
        digest: state.digest(),
        unchanged: true,
        ..empty_out()
    }
}

/// What a `get` asks besides the state: the page of the rows and the nodes whose colour it gives.
#[derive(Default)]
pub(super) struct Page<'a> {
    after: Option<u32>,
    limit: usize,
    nodes: &'a [u32],
}

/// The colour node `n` shows in `state`.
fn shown_of(h: &super::HierIndex, state: &ColourState, n: u32) -> ShownColour {
    let from = state.source(h, n);
    let colour = from.and_then(|a| state.colours.get(&a));
    ShownColour {
        node: n,
        slot: colour.filter(|c| !c.hidden).map(|c| c.slot),
        from: from.filter(|_| colour.is_some_and(|c| !c.hidden)),
    }
}

/// The answer for the state of `entry` at `version`: what the page asks (`O(page)` and
/// `O(nodes asked x depth)`) and the summary of the state, made once per state. Called with the
/// store unlocked.
pub(super) fn out(h: &super::HierIndex, version: u64, entry: &Entry, page: &Page<'_>) -> ColourOut {
    let state = &entry.state;
    let sum = entry.summary(h);
    let start = page.after.map_or(0, |a| a.saturating_add(1));
    let limit = if page.limit == 0 {
        MAX_ROWS
    } else {
        page.limit
    };
    let mut rows = state.colours.range(start..);
    let taken: Vec<(&u32, &super::colour::Colour)> = rows.by_ref().take(limit).collect();
    let next = if rows.next().is_some() {
        taken.last().map(|(n, _)| **n)
    } else {
        None
    };
    ColourOut {
        version,
        digest: entry.digest.clone(),
        colours: taken
            .into_iter()
            .map(|(n, c)| ColourRow {
                node: *n,
                name: h.name(*n).to_owned(),
                path: h.path(*n).to_owned(),
                slot: c.slot,
                hidden: c.hidden,
                cells: h.sub(*n).cells,
                share: h.share(*n),
                bbox: h.sub(*n).placed().then(|| h.sub(*n).bbox),
                centre: h.sub(*n).centre(),
            })
            .collect(),
        selection: state.selection.iter().copied().collect(),
        hues: super::colour::SLOTS,
        unchanged: false,
        colours_total: u32::try_from(state.colours.len()).unwrap_or(u32::MAX),
        uncoloured_cells: sum.uncoloured_cells,
        own_share: if h.total_area() > 0.0 {
            100.0 * h.own(0).area / h.total_area()
        } else {
            0.0
        },
        selected_cells: sum.selected_cells,
        visible_total: sum.visible_total,
        used: sum.used.clone(),
        depth: sum.depth,
        next,
        shown: page.nodes.iter().map(|n| shown_of(h, state, *n)).collect(),
    }
}

macro_rules! flat_example {
    ($title:literal, $id:literal, $params:literal) => {
        Example::script(
            $title,
            concat!(
                "lib.load -corner tt -sclib out/help/hd.sclib -label load\n",
                "io.read_verilog -files crates/sc-app/help/data/hier.v -label netlist\n",
                "design.flatten -label flatten\n",
                $id,
                " ",
                $params,
                " -label query\n"
            ),
        )
    };
}
pub(crate) use flat_example;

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
            "Colours the nodes of the recorded hierarchy (the instance tree that `design.flatten` records; a node is a number of `design.find` with kind `hier_node`, 0 is the top). A hierarchy is drawn in its own colour, else in that of its nearest coloured ancestor, else uncoloured, and a deeper colour wins. The palette has 12 hues (`slot` 0 to 11); with more coloured hierarchies than hues they repeat. `op` is `get` (the state, the default), `set` (`node` and `slot`), `children` (every child of `node` without a colour of its own takes the hue its siblings use least, the lowest first, so the unused hues come first), `depth` (clears all colours, then colours every node at level `depth` in the order of their area, the largest first; with `node`, clears the colours below it and colours the nodes `depth` levels below it with the hues in least use), `clear` (`node`), `clear_below` (the colours below `node`), `clear_all`, and `visible` (`node` and `on`: a hidden colour draws its cells uncoloured and keeps its hue). The answer is the state: its `version`, its `digest` (the name of the tile group `hier-<digest>`) and the coloured nodes. A node that is not in the hierarchy, a slot above 11, a node without children or a level the hierarchy does not reach is `APP1415`; a design without a recorded hierarchy is `APP1423` and one whose record is not a tree `APP1424`. `visible` without `node` shows or hides every colour in one change, and `get` with `since` answers `unchanged` (only the version and the digest) while the version has not moved; the answer also gives the cells no colour reaches, the share of the top's own cells and the cells of the selection (a nested hierarchy counted once), the hues in use (`used`), the number of colours shown (`visible_total`) and the level of the colours when they are all at one (`depth`). With `get`, `nodes` (at most 200) gives the colour each of those nodes shows (`shown`: the hue and the node it is set on, none for a hidden colour), `shown_from` gives the same for the block of at most 200 nodes that starts at that node (clipped at the end of the hierarchy; not with `nodes`; an answer with a page is in full, also with `since`), and `after` and `limit` (1 to 500, 500 without it) page the coloured rows: `next` is the `after` of the next page. The commands change the state of the view, not the design.\n\n\
            The viewer server keeps the state per content id, so the window and the command line show the same colours; a session keeps it for the call only.",
        )
        .with_examples(const { &[
            flat_example!("Colour the children of the top and read the state", "view.colour", "-op children -node 0"),
        ] })
        .with_see_also(&["view.select", "design.find", "design.object"])
        .with_diagnostics(&["APP1415", "APP1423", "APP1424"])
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
            ColourOp::Visible => {
                let on = p.on.ok_or_else(|| need("on"))?;
                p.node.map_or(Op::VisibleAll(on), |n| Op::Visible(n, on))
            }
        };
        let paged =
            !p.nodes.is_empty() || p.shown_from.is_some() || p.after.is_some() || p.limit.is_some();
        if paged && op != Op::Get {
            return Err(Diagnostic::new(
                INSPECT_INVALID,
                "`nodes`, `shown_from`, `after` and `limit` go with `op = \"get\"` only",
            ));
        }
        if p.shown_from.is_some() && !p.nodes.is_empty() {
            return Err(Diagnostic::new(
                INSPECT_INVALID,
                "`nodes` and `shown_from` name the same thing, give one",
            ));
        }
        if p.nodes.len() > MAX_SHOWN as usize {
            return Err(Diagnostic::new(
                INSPECT_INVALID,
                format!("`nodes` names {} nodes, at most {MAX_SHOWN}", p.nodes.len()),
            ));
        }
        let limit = match p.limit {
            None => MAX_ROWS,
            Some(l) if (1..=MAX_ROWS).contains(&(l as usize)) => l as usize,
            Some(l) => {
                return Err(Diagnostic::new(
                    INSPECT_INVALID,
                    format!("`limit` is {l}, it is 1 to {MAX_ROWS}"),
                ));
            }
        };
        let snap = ctx.db.snapshot();
        let view = super::of(ctx);
        if op == Op::Get
            && !paged
            && let Some(v) = p.since
        {
            let store = view.store();
            if store.version() == v {
                return Ok(unchanged_out(v, store.current()));
            }
        }
        let h = match view.index(&snap.design) {
            Ok(h) => h,
            // Nothing is coloured in a design that has no hierarchy: `get` says so.
            Err(_) if op == Op::Get && *view.store().current() == ColourState::default() => {
                return Ok(empty_out());
            }
            Err(e) => return Err(e),
        };
        if let Some(n) = p
            .nodes
            .iter()
            .chain(&p.after)
            .chain(&p.shown_from)
            .find(|n| **n >= h.len())
        {
            return Err(Diagnostic::new(
                INSPECT_INVALID,
                format!("the hierarchy has {} nodes, no node {n}", h.len()),
            ));
        }
        // A `get` copies nothing under the lock: the state is read from its entry after it.
        let (version, entry) = {
            let mut store = view.store();
            if op != Op::Get {
                let next = store.current().apply(h, op)?;
                store.set(next);
            }
            (store.version(), store.current_entry())
        };
        let block: Vec<u32>;
        let nodes: &[u32] = match p.shown_from {
            Some(from) => {
                block = (from..h.len().min(from.saturating_add(MAX_SHOWN))).collect();
                &block
            }
            None => &p.nodes,
        };
        let page = Page {
            after: p.after,
            limit,
            nodes,
        };
        Ok(out(h, version, &entry, &page))
    }
}

/// What `view.select` does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SelectOp {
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
pub(crate) struct SelectParams {
    /// What to do; `get` without it.
    #[serde(default)]
    pub op: SelectOp,
    /// The nodes of the hierarchy.
    #[serde(default)]
    pub nodes: Vec<u32>,
    /// With `set` and `add`: also every node whose instance or module name matches this pattern,
    /// read as `match` says, as `design.find` with `hier_node` lists them.
    #[serde(default)]
    pub pattern: Option<String>,
    /// How `pattern` is read, as in `design.find`: `glob` (the default: `*` and `?`, case ignored,
    /// no escape), `exact` or
    /// `fuzzy` (the characters in order, the one matcher of names).
    #[serde(default, rename = "match")]
    pub match_mode: crate::inspect::MatchParam,
}

struct SelectCmd;

impl Command<Ctx> for SelectCmd {
    type Params = SelectParams;
    type Output = ColourOut;

    fn meta(&self) -> CommandMeta {
        meta(
            "view.select",
            "Select hierarchies of the design",
            "Selects nodes of the recorded hierarchy (numbers of `design.find` with kind `hier_node`, and with `pattern` every node whose name or module matches it, read as `match` says: `glob` (the default: `*` and `?`, case ignored, no escape), `exact` or `fuzzy`, as in `design.find`); the viewer draws the cells of the selected hierarchies in the highlight colour and dims the rest. `op` is `get` (the default), `set` (exactly `nodes`), `add` (`nodes` join the selection, a selected one is taken out) or `clear`. A node that is not in the hierarchy is `APP1415`. The answer is the state of `view.colour`. The viewer server keeps the selection with the colours of the view.",
        )
        .with_examples(const { &[
            flat_example!("Select the top", "view.select", "-op set -nodes {0}"),
        ] })
        .with_plain_strings(&["pattern"])
        .with_see_also(&["view.colour", "design.find"])
        .with_diagnostics(&["APP1415", "APP1423", "APP1424"])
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
        let mut nodes = p.nodes.clone();
        if let Some(pat) = p.pattern.as_deref() {
            if pat.is_empty() || pat.len() > 4096 {
                return Err(Diagnostic::new(
                    INSPECT_INVALID,
                    "`pattern` is empty or too long",
                ));
            }
            nodes.extend(h.matched(p.match_mode.into(), pat).list.iter().copied());
        }
        let (version, entry) = {
            let mut store = view.store();
            let next = match p.op {
                SelectOp::Get => None,
                SelectOp::Set => Some(store.current().select(h, Some(&nodes), false)?),
                SelectOp::Add => Some(store.current().select(h, Some(&nodes), true)?),
                SelectOp::Clear => Some(store.current().select(h, None, false)?),
            };
            if let Some(next) = next {
                store.set(next);
            }
            (store.version(), store.current_entry())
        };
        Ok(out(h, version, &entry, &Page::default()))
    }
}
