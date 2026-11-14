//! The hierarchy browser: the model of the left dock, its tree, the filter, the selection and the
//! colours, and the layer on the canvas.
//!
//! `Hier` is the model. It decides what to ask (`tick`), takes what came back (`apply`) and holds
//! no connection: asks leave through the session threads. Everything in it is pure and tested
//! without a window; the drawing is in `view` and `tilelayer`. The server owns the hierarchy, its
//! sums, the order of the children, the filter, the colours and the selection (`design.object`
//! and `design.find` on `hier_node`, `view.colour`, `view.select`); the model keeps the pages it
//! got and the answers of the commands, and draws them.
//!
//! - The tree is read lazily: the top on open, the children of a node when it opens, a page of
//!   [`wire::PAGE`] at a time (`Show next` asks the next), in the order the server gives them
//!   (by area or by name, a change of order loads again).
//! - A filter is a glob made of the text between stars, sent after the text has been still for a
//!   moment; the answer is the matches with their ancestors in tree order, paged the same way.
//! - The colours and the selection are those of the server's state for the view: every change is a
//!   command, the answer is the new state, and the state is asked again once a second so the
//!   changes of the command line show up. The colour of a row is computed here by the rules of
//!   the server (own, else the nearest coloured ancestor, a deeper colour wins, a hidden colour
//!   is none).
//! - One request of a kind is on its way at a time; a failure waits before the next.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

pub mod tilelayer;
pub mod view;
pub mod wire;

#[cfg(test)]
mod tests;

pub use wire::{Answer, Ask, Reply, Why};

use crate::kit::axis::group;
use crate::slot::Slot;
use wire::{ColourWire, Node, Slack, Sort};

/// The shortest time between two polls of the colours.
pub const POLL_SECS: f64 = 1.0;
/// The time the filter text stays still before it is sent.
pub const FILTER_SECS: f64 = 0.25;
/// The wait after a failure.
pub const FAIL_SECS: f64 = 3.0;

/// What the Layers tab does with the cells that have no colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Uncoloured {
    /// They stay as the placement draws them.
    #[default]
    AsPlacement,
    /// They are dimmed.
    Dimmed,
}

/// A colour a row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The hue, 0 to 11.
    pub slot: u8,
    /// The node the colour is set on: the row itself for its own colour.
    pub from: u32,
}

impl Shown {
    /// The colour is the row's own.
    #[must_use]
    pub fn own(self, id: u32) -> bool {
        self.from == id
    }
}

/// The children of a node that were loaded.
#[derive(Clone, Debug, Default)]
struct Kids {
    loaded: Vec<u32>,
    next: Option<u64>,
    sort: Sort,
    inflight: bool,
    more: bool,
    asked: bool,
}

/// The answer of the filter: the nodes in tree order, whether each matches itself.
#[derive(Clone, Debug, Default)]
struct Found {
    pat: String,
    items: Vec<(u32, bool)>,
    next: Option<String>,
    count: Option<u64>,
    inflight: bool,
    more: bool,
    /// Every match is being read to be selected: the matches so far.
    collecting: Option<Vec<u32>>,
}

/// A row of the tree table.
#[derive(Clone, Debug, PartialEq)]
pub enum TreeRow {
    /// A node.
    Node {
        /// The node.
        id: u32,
        /// Its level.
        depth: u32,
        /// It is open (its children are shown).
        open: bool,
        /// With a filter: the node matches itself, else it is an ancestor kept for the path.
        matched: bool,
    },
    /// `50 of 96 loaded · Show next 46`.
    More {
        /// The parent whose children continue.
        parent: u32,
        /// The level of the rows.
        depth: u32,
        /// Loaded so far.
        loaded: u32,
        /// In all.
        total: u32,
    },
    /// `Loading children of <instance>…`.
    Loading {
        /// The node.
        parent: u32,
        /// The level of the rows.
        depth: u32,
    },
    /// `87 more matches · Show next 50`.
    MoreMatches {
        /// The matches not loaded yet, when known.
        remaining: Option<u64>,
    },
}

/// The legend of the colours on the canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct Legend {
    /// `depth 1` or `in view`.
    pub subtitle: String,
    /// A row per coloured hierarchy: the hue, the name and the value.
    pub rows: Vec<(u8, String, String)>,
    /// The cells of the top that no colour covers, with the value.
    pub own: Option<(String, String)>,
}

/// The node on screen in Properties and its timing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    /// The node.
    pub node: Node,
    /// The nodes from the top to it.
    pub path: Vec<Node>,
}

/// The model of the hierarchy browser.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of the dock and the layer"
)]
pub struct Hier {
    cid: String,
    /// The top node.
    pub top: Option<Node>,
    nodes: BTreeMap<u32, Node>,
    kids: BTreeMap<u32, Kids>,
    /// The open nodes.
    pub open: BTreeSet<u32>,
    /// The order of the children.
    pub sort: Sort,
    /// The text of the filter field.
    pub filter: String,
    filter_at: f64,
    found: Option<Found>,
    /// The colours and the selection of the server.
    pub colours: ColourWire,
    /// The text of the depth field.
    pub depth_text: String,
    /// The legend is shown on the canvas.
    pub legend_on: bool,
    /// The node whose palette is open.
    pub palette: Option<u32>,
    /// The text of the depth field of the palette.
    pub palette_depth: String,
    /// Where the palette is shown: its top left corner on screen.
    pub palette_at: [f32; 2],
    /// Open every node above this level as its children arrive.
    expand_depth: Option<u32>,
    /// The node in full when one is selected.
    pub details: Option<Details>,
    /// The timing of its subtree: the node and the answer (none: not run).
    pub slack: Option<(u32, Option<Slack>)>,
    /// The opacity of the fill of the coloured cells, percent.
    pub opacity: u8,
    /// What happens to the cells without a colour.
    pub uncoloured: Uncoloured,
    /// The number of the selection (`crate::slot::next_selection`), 0 for none.
    pub selected_at: u64,
    /// The cells of a hierarchy the canvas is to show: its box in DBU.
    zoom: Option<[i32; 4]>,
    zoom_to: Option<Vec<u32>>,
    pending: Vec<Ask>,
    s_top: Slot,
    s_colour: Slot,
    s_find: Slot,
    s_count: Slot,
    s_object: Slot,
    s_slack: Slot,
    s_owner: Slot,
    last_poll: f64,
    last_touch: f64,
    /// The last failure.
    pub error: Option<String>,
    /// The cell under the pointer and the node of its cluster, once known.
    pub hover: Option<(u32, u32)>,
    hover_row: Option<u32>,
}

fn pattern(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty()).then(|| format!("*{}*", t.to_lowercase()))
}

impl Hier {
    /// A model for the view `cid`.
    #[must_use]
    pub fn new(cid: &str) -> Hier {
        Hier {
            cid: cid.to_owned(),
            top: None,
            nodes: BTreeMap::new(),
            kids: BTreeMap::new(),
            open: BTreeSet::new(),
            sort: Sort::Area,
            filter: String::new(),
            filter_at: 0.0,
            found: None,
            colours: ColourWire::default(),
            depth_text: "1".to_owned(),
            legend_on: true,
            palette: None,
            palette_depth: "1".to_owned(),
            palette_at: [0.0; 2],
            expand_depth: None,
            details: None,
            slack: None,
            opacity: 60,
            uncoloured: Uncoloured::AsPlacement,
            selected_at: 0,
            zoom: None,
            zoom_to: None,
            pending: Vec::new(),
            s_top: Slot::default(),
            s_colour: Slot::default(),
            s_find: Slot::default(),
            s_count: Slot::default(),
            s_object: Slot::default(),
            s_slack: Slot::default(),
            s_owner: Slot::default(),
            last_poll: f64::NEG_INFINITY,
            last_touch: 0.0,
            error: None,
            hover: None,
            hover_row: None,
        }
    }

    /// Follows the content id on screen: another one starts the browser over (the options of the
    /// view stay).
    pub fn sync_cid(&mut self, cid: &str) {
        if self.cid == cid {
            return;
        }
        let mut fresh = Hier::new(cid);
        fresh.sort = self.sort;
        fresh.legend_on = self.legend_on;
        fresh.opacity = self.opacity;
        fresh.uncoloured = self.uncoloured;
        *self = fresh;
    }

    /// A node the model knows.
    #[must_use]
    pub fn node(&self, id: u32) -> Option<&Node> {
        self.nodes
            .get(&id)
            .or_else(|| self.top.as_ref().filter(|t| t.id == id))
    }

    /// The levels of the hierarchy, once the top is known.
    #[must_use]
    pub fn levels(&self) -> Option<u32> {
        self.top.as_ref().map(|t| t.levels)
    }

    /// The filter is on (its pattern was applied).
    #[must_use]
    pub fn filtering(&self) -> bool {
        self.found.is_some()
    }

    // ---- asking ----

    /// What to ask at `now`.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the kinds of request, in order"
    )]
    pub fn tick(&mut self, now: f64) -> Vec<Ask> {
        let mut out: Vec<Ask> = std::mem::take(&mut self.pending);
        let cid = self.cid.clone();
        if self.top.is_none() {
            if self.s_top.ready(now) {
                self.s_top.inflight = true;
                out.push(Ask::Top { cid });
            }
            return out;
        }
        // The canvas draws the state of the server whether or not the dock is drawn: slower when it is not.
        let every = if now - self.last_touch < 3.0 {
            POLL_SECS
        } else {
            POLL_SECS * 5.0
        };
        if self.s_colour.ready(now) && now - self.last_poll >= every {
            self.last_poll = now;
            self.s_colour.inflight = true;
            out.push(Ask::Colour {
                cid: cid.clone(),
                params: serde_json::json!({}),
            });
        }
        // The filter text, once it has been still.
        let want = pattern(&self.filter);
        let applied = self.found.as_ref().map(|f| f.pat.clone());
        if want != applied && now - self.filter_at >= FILTER_SECS && self.s_find.ready(now) {
            match &want {
                Some(pat) => {
                    self.found = Some(Found {
                        pat: pat.clone(),
                        inflight: true,
                        ..Found::default()
                    });
                    self.s_find.inflight = true;
                    out.push(Ask::Find {
                        cid: cid.clone(),
                        pat: pat.clone(),
                        after: None,
                    });
                    if self.s_count.ready(now) {
                        self.s_count.inflight = true;
                        out.push(Ask::Count {
                            cid: cid.clone(),
                            pat: pat.clone(),
                        });
                    }
                }
                None => self.found = None,
            }
        }
        if let Some(f) = &mut self.found
            && (f.more || f.collecting.is_some())
            && !f.inflight
            && f.next.is_some()
            && self.s_find.ready(now)
        {
            f.more = false;
            f.inflight = true;
            self.s_find.inflight = true;
            out.push(Ask::Find {
                cid: cid.clone(),
                pat: f.pat.clone(),
                after: f.next.clone(),
            });
        }
        if let Some(d) = self.expand_depth {
            let before = self.open.len();
            let next: Vec<u32> = self
                .nodes
                .values()
                .filter(|n| n.depth < d && n.children > 0)
                .map(|n| n.id)
                .collect();
            self.open.extend(next);
            if self.open.len() == before && !self.kids.values().any(|k| k.inflight) {
                self.expand_depth = None;
            }
        }
        // The children of the open nodes, one page at a time.
        let sort = self.sort;
        let mut asks = Vec::new();
        for id in self.open.iter().copied().chain([0]) {
            let children = self.nodes.get(&id).map_or(0, |n| n.children);
            let k = self.kids.entry(id).or_default();
            if k.sort != sort {
                *k = Kids {
                    sort,
                    ..Kids::default()
                };
            }
            if k.inflight || children == 0 {
                continue;
            }
            let first = !k.asked;
            if first || (k.more && k.next.is_some()) {
                k.inflight = true;
                k.asked = true;
                k.more = false;
                asks.push(Ask::Children {
                    cid: cid.clone(),
                    node: id,
                    sort,
                    after: if first { 0 } else { k.next.unwrap_or(0) },
                });
            }
        }
        out.extend(asks);
        // The node in Properties and its timing.
        if let Some(id) = self.selected_one() {
            {
                if self.details.as_ref().map(|d| d.node.id) != Some(id) && self.s_object.ready(now)
                {
                    self.s_object.inflight = true;
                    out.push(Ask::Object {
                        cid: cid.clone(),
                        node: id,
                    });
                } else if self.details.as_ref().map(|d| d.node.id) == Some(id)
                    && self.slack.as_ref().map(|s| s.0) != Some(id)
                    && self.s_slack.ready(now)
                {
                    self.s_slack.inflight = true;
                    out.push(Ask::Slack {
                        cid: cid.clone(),
                        node: id,
                    });
                }
            }
        } else {
            self.details = None;
            self.slack = None;
        }
        // Boxes of the selected nodes the model does not know, for the labels and the zoom.
        if self.s_object.ready(now)
            && !self.s_object.inflight
            && let Some(id) = self.colours.selection.iter().copied().find(|id| {
                self.node(*id)
                    .is_none_or(|n| n.bbox.is_none() && n.cells > 0)
                    && self.selected_one() != Some(*id)
            })
        {
            self.s_object.inflight = true;
            out.push(Ask::Object { cid, node: id });
        }
        out
    }

    /// The selected node when exactly one is.
    #[must_use]
    pub fn selected_one(&self) -> Option<u32> {
        match self.colours.selection.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    }

    // ---- taking answers ----

    /// Takes an answer. An answer for another content id is dropped.
    #[allow(clippy::too_many_lines, reason = "one arm per kind of answer")]
    pub fn apply(&mut self, now: f64, active: &str, ans: Answer) {
        if ans.ask.cid() != active || self.cid != active {
            return;
        }
        let fail = |slot: &mut Slot, e: &str, error: &mut Option<String>| {
            slot.fail(now, FAIL_SECS, FAIL_SECS * 4.0);
            *error = Some(e.to_owned());
        };
        match (ans.ask, ans.reply) {
            (Ask::Top { .. }, Reply::Top(n)) => {
                self.s_top.ok();
                self.error = None;
                self.open.insert(0);
                self.nodes.insert(0, (*n).clone());
                self.top = Some(*n);
            }
            (Ask::Top { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_top, &e, &mut self.error);
            }
            (Ask::Children { node, sort, .. }, Reply::Children(items, next)) => {
                self.error = None;
                let ids: Vec<u32> = items.iter().map(|n| n.id).collect();
                for n in items {
                    self.nodes.insert(n.id, n);
                }
                let k = self.kids.entry(node).or_default();
                k.inflight = false;
                if k.sort == sort {
                    for id in ids {
                        if !k.loaded.contains(&id) {
                            k.loaded.push(id);
                        }
                    }
                    k.next = next;
                }
            }
            (Ask::Children { node, .. }, Reply::Down(e) | Reply::Failed(e)) => {
                self.kids.entry(node).or_default().inflight = false;
                self.error = Some(e);
            }
            (Ask::Find { pat, after, .. }, Reply::Found(items, next)) => {
                self.s_find.ok();
                let Some(f) = self.found.as_mut().filter(|f| f.pat == pat) else {
                    return;
                };
                f.inflight = false;
                for (n, m) in items {
                    let id = n.id;
                    self.nodes.insert(id, n);
                    if !f.items.iter().any(|x| x.0 == id) {
                        f.items.push((id, m));
                    } else if m && let Some(x) = f.items.iter_mut().find(|x| x.0 == id) {
                        x.1 = true;
                    }
                    if m && let Some(c) = &mut f.collecting {
                        c.push(id);
                    }
                }
                let _ = after;
                f.next = next;
                if f.next.is_none()
                    && let Some(all) = f.collecting.take()
                {
                    self.pending.push(Ask::Select {
                        cid: self.cid.clone(),
                        params: serde_json::json!({"op": "set", "nodes": all}),
                    });
                }
            }
            (Ask::Find { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_find, &e, &mut self.error);
                if let Some(f) = &mut self.found {
                    f.inflight = false;
                }
            }
            (Ask::Count { pat, .. }, Reply::Count(n)) => {
                self.s_count.ok();
                if let Some(f) = self.found.as_mut().filter(|f| f.pat == pat) {
                    f.count = Some(n);
                }
            }
            (Ask::Count { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_count, &e, &mut self.error);
            }
            (Ask::Colour { .. } | Ask::Select { .. }, Reply::Colour(c)) => {
                self.s_colour.ok();
                self.error = None;
                if c.selection != self.colours.selection {
                    self.selected_at = crate::slot::next_selection();
                    if c.selection.len() != 1 {
                        self.details = None;
                        self.slack = None;
                    }
                }
                self.colours = c;
                self.zoom_when_known();
            }
            (Ask::Colour { .. } | Ask::Select { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_colour, &e, &mut self.error);
            }
            (Ask::Object { node, .. }, Reply::Object(n, path)) => {
                self.s_object.ok();
                self.nodes.insert(node, (*n).clone());
                for p in &path {
                    self.nodes.entry(p.id).or_insert_with(|| p.clone());
                }
                if self.selected_one() == Some(node) {
                    self.details = Some(Details { node: *n, path });
                }
                self.zoom_when_known();
            }
            (Ask::Object { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_object, &e, &mut self.error);
            }
            (Ask::Slack { node, .. }, Reply::Slack(s)) => {
                self.s_slack.ok();
                self.slack = Some((node, Some(s)));
            }
            (Ask::Slack { .. }, Reply::Pending) => {
                self.s_slack.later(now, 1.0);
            }
            (Ask::Slack { node, .. }, Reply::NoTiming) => {
                self.s_slack.ok();
                self.slack = Some((node, None));
            }
            (Ask::Slack { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_slack, &e, &mut self.error);
            }
            (Ask::Owner { row, why, .. }, Reply::Chain(chain)) => {
                self.s_owner.ok();
                let add = matches!(why, Why::Pick(true));
                for n in &chain {
                    self.nodes.insert(n.id, n.clone());
                }
                let ids: Vec<u32> = chain.iter().map(|n| n.id).collect();
                let Some(pick) = self.cluster_of(&ids) else {
                    return;
                };
                if why == Why::Hover {
                    if self.hover_row == Some(row) {
                        self.hover = Some((row, pick));
                    }
                } else {
                    self.open_to(&ids);
                    self.pending.push(Ask::Select {
                        cid: self.cid.clone(),
                        params: serde_json::json!({"op": if add { "add" } else { "set" }, "nodes": [pick]}),
                    });
                }
            }
            (Ask::Owner { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_owner, &e, &mut self.error);
            }
            _ => {}
        }
    }

    fn zoom_when_known(&mut self) {
        let Some(ids) = &self.zoom_to else { return };
        let boxes: Vec<Option<[i32; 4]>> = ids
            .iter()
            .map(|id| self.node(*id).and_then(|n| n.bbox))
            .collect();
        if ids.iter().any(|id| self.node(*id).is_none()) {
            return;
        }
        let known: Vec<[i32; 4]> = boxes.into_iter().flatten().collect();
        self.zoom = known.iter().copied().reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        });
        self.zoom_to = None;
    }

    // ---- the colours ----

    /// The colour a node shows: its own, else that of the nearest coloured ancestor (a hidden
    /// colour is none, and a deeper colour wins).
    #[must_use]
    pub fn colour_of(&self, id: u32) -> Option<Shown> {
        let by: BTreeMap<u32, (u8, bool)> = self
            .colours
            .colours
            .iter()
            .map(|c| (c.node, (c.slot, c.hidden)))
            .collect();
        let mut at = Some(id);
        while let Some(a) = at {
            if let Some(&(slot, hidden)) = by.get(&a) {
                return (!hidden).then_some(Shown { slot, from: a });
            }
            at = self.node(a).and_then(|n| n.parent);
        }
        None
    }

    /// The hues in use.
    #[must_use]
    pub fn used_slots(&self) -> BTreeSet<u8> {
        self.colours.colours.iter().map(|c| c.slot).collect()
    }

    /// The node has a colour of its own.
    #[must_use]
    pub fn own_slot(&self, id: u32) -> Option<u8> {
        self.colours
            .colours
            .iter()
            .find(|c| c.node == id)
            .map(|c| c.slot)
    }

    /// The level every coloured node is at, when they are all at one.
    #[must_use]
    pub fn colour_depth(&self) -> Option<u32> {
        let mut depths = self.colours.colours.iter().map(|c| {
            self.node(c.node).map_or_else(
                || {
                    u32::try_from(c.path.matches('/').count())
                        .unwrap_or(u32::MAX)
                        .saturating_add(1)
                },
                |n| n.depth,
            )
        });
        let first = depths.next()?;
        depths.all(|d| d == first).then_some(first)
    }

    /// A command of the colours or the selection.
    fn colour_cmd(&mut self, params: serde_json::Value) {
        self.pending.push(Ask::Colour {
            cid: self.cid.clone(),
            params,
        });
    }

    /// Colours `node` with `slot`.
    pub fn set_colour(&mut self, node: u32, slot: u8) {
        self.colour_cmd(serde_json::json!({"op": "set", "node": node, "slot": slot}));
    }

    /// Clears the colour of `node`.
    pub fn clear_colour(&mut self, node: u32) {
        self.colour_cmd(serde_json::json!({"op": "clear", "node": node}));
    }

    /// Clears the colours below `node`.
    pub fn clear_below(&mut self, node: u32) {
        self.colour_cmd(serde_json::json!({"op": "clear_below", "node": node}));
    }

    /// Colours the children of `node`.
    pub fn colour_children(&mut self, node: u32) {
        self.colour_cmd(serde_json::json!({"op": "children", "node": node}));
        self.open.insert(node);
    }

    /// Clears every colour.
    pub fn clear_all(&mut self) {
        self.colour_cmd(serde_json::json!({"op": "clear_all"}));
    }

    /// Colours by depth, the number of `text`; false when the text is not a level.
    pub fn colour_depth_from(&mut self, text: &str) -> bool {
        let Ok(d) = text.trim().parse::<u32>() else {
            return false;
        };
        if d == 0 || self.levels().is_some_and(|l| d >= l) {
            return false;
        }
        self.colour_cmd(serde_json::json!({"op": "depth", "depth": d}));
        true
    }

    /// Colours by depth below `node`: the children at that many levels down.
    pub fn colour_depth_below(&mut self, node: u32, text: &str) -> bool {
        let Ok(d) = text.trim().parse::<u32>() else {
            return false;
        };
        if d == 0 {
            return false;
        }
        self.colour_cmd(serde_json::json!({"op": "depth", "node": node, "depth": d}));
        true
    }

    /// Shows or hides the colour of `node`.
    pub fn set_visible(&mut self, node: u32, on: bool) {
        self.colour_cmd(serde_json::json!({"op": "visible", "node": node, "on": on}));
    }

    // ---- the tree ----

    /// Opens or closes a node (a node without children does nothing).
    pub fn toggle(&mut self, id: u32) {
        if self.node(id).is_none_or(|n| n.children == 0) {
            return;
        }
        if !self.open.remove(&id) {
            self.open.insert(id);
        }
    }

    /// Opens every node above level `depth`, loading what is needed.
    pub fn expand_to(&mut self, depth: u32) {
        self.expand_depth = Some(depth);
    }

    /// Closes every node but the top.
    pub fn collapse_all(&mut self) {
        self.expand_depth = None;
        self.open.clear();
        self.open.insert(0);
    }

    /// The rows on screen as text, one line per row, indented by level.
    #[must_use]
    pub fn as_text(&self) -> String {
        let mut s = String::new();
        for r in self.rows() {
            if let TreeRow::Node { id, depth, .. } = r
                && let Some(n) = self.node(id)
            {
                let _ = writeln!(
                    s,
                    "{}{} {} {} cells {} macros {} um2",
                    "  ".repeat(depth as usize),
                    n.name,
                    n.module,
                    n.cells,
                    n.macros,
                    n.area.round()
                );
            }
        }
        s
    }

    /// Shows the next page of the children of `parent`, or of the matches.
    pub fn show_more(&mut self, parent: Option<u32>) {
        match parent {
            Some(p) => {
                if let Some(k) = self.kids.get_mut(&p) {
                    k.more = true;
                }
            }
            None => {
                if let Some(f) = &mut self.found {
                    f.more = true;
                }
            }
        }
    }

    /// A click on a row: selects the node, or with `add` adds it to the selection or takes it out.
    pub fn click(&mut self, id: u32, add: bool) {
        self.pending.push(Ask::Select {
            cid: self.cid.clone(),
            params: serde_json::json!({"op": if add { "add" } else { "set" }, "nodes": [id]}),
        });
    }

    /// A double click: selects the node and zooms to its hierarchy.
    pub fn double_click(&mut self, id: u32) {
        self.click(id, false);
        self.zoom_to_nodes(vec![id]);
    }

    /// Clears the selection.
    pub fn clear_selection(&mut self) {
        self.pending.push(Ask::Select {
            cid: self.cid.clone(),
            params: serde_json::json!({"op": "clear"}),
        });
    }

    /// Zooms to the selected hierarchies.
    pub fn zoom_to_selected(&mut self) {
        let ids = self.colours.selection.clone();
        if !ids.is_empty() {
            self.zoom_to_nodes(ids);
        }
    }

    fn zoom_to_nodes(&mut self, ids: Vec<u32>) {
        self.zoom_to = Some(ids);
        self.zoom_when_known();
    }

    /// The box the canvas is to show, once.
    pub fn take_zoom(&mut self) -> Option<[i32; 4]> {
        self.zoom.take()
    }

    /// Selects every match of the filter (Enter): the matches are read to the end, then selected.
    pub fn select_matches(&mut self) {
        let Some(f) = &mut self.found else { return };
        let have: Vec<u32> = f.items.iter().filter(|x| x.1).map(|x| x.0).collect();
        if f.next.is_none() {
            self.pending.push(Ask::Select {
                cid: self.cid.clone(),
                params: serde_json::json!({"op": "set", "nodes": have}),
            });
        } else {
            f.collecting = Some(have);
        }
    }

    /// A click on the canvas on a cell named `inst`: the hierarchy of its cluster is selected, or
    /// with `add` added to the selection.
    pub fn pick_cell(&mut self, row: u32, add: bool) {
        self.pending.push(Ask::Owner {
            cid: self.cid.clone(),
            row,
            why: Why::Pick(add),
        });
    }

    /// The pointer is over the cell in instance row `row` (none: over no cell).
    pub fn hover_cell(&mut self, row: Option<u32>) {
        if self.hover_row == row {
            return;
        }
        self.hover_row = row;
        self.hover = None;
        if let Some(row) = row {
            self.pending.push(Ask::Owner {
                cid: self.cid.clone(),
                row,
                why: Why::Hover,
            });
        }
    }

    /// The node a click on a cell selects, given the nodes from the top to its scope: the node whose
    /// colour the cell shows (the cluster), else the level below the top, else the top.
    #[must_use]
    pub fn cluster_of(&self, chain: &[u32]) -> Option<u32> {
        let last = *chain.last()?;
        self.colour_of(last)
            .map(|s| s.from)
            .or_else(|| chain.get(1).copied())
            .or(Some(last))
    }

    fn open_to(&mut self, chain: &[u32]) {
        for id in chain.iter().take(chain.len().saturating_sub(1)) {
            self.open.insert(*id);
        }
    }

    /// The rows of the table.
    #[must_use]
    pub fn rows(&self) -> Vec<TreeRow> {
        let mut out = Vec::new();
        if let Some(f) = &self.found {
            for (id, matched) in &f.items {
                let Some(n) = self.node(*id) else { continue };
                out.push(TreeRow::Node {
                    id: *id,
                    depth: n.depth,
                    open: n.children > 0
                        && f.items
                            .iter()
                            .any(|x| self.node(x.0).and_then(|y| y.parent) == Some(*id)),
                    matched: *matched,
                });
            }
            if f.next.is_some() || f.inflight {
                out.push(TreeRow::MoreMatches {
                    remaining: f
                        .count
                        .map(|c| c.saturating_sub(f.items.iter().filter(|x| x.1).count() as u64)),
                });
            }
            return out;
        }
        if self.top.is_some() {
            self.walk(0, &mut out);
        }
        out
    }

    fn walk(&self, id: u32, out: &mut Vec<TreeRow>) {
        let Some(n) = self.node(id) else { return };
        let open = self.open.contains(&id) && n.children > 0;
        out.push(TreeRow::Node {
            id,
            depth: n.depth,
            open,
            matched: true,
        });
        if !open {
            return;
        }
        let Some(k) = self.kids.get(&id) else {
            out.push(TreeRow::Loading {
                parent: id,
                depth: n.depth + 1,
            });
            return;
        };
        for c in &k.loaded {
            self.walk(*c, out);
        }
        if k.next.is_some() {
            out.push(TreeRow::More {
                parent: id,
                depth: n.depth + 1,
                loaded: u32::try_from(k.loaded.len()).unwrap_or(u32::MAX),
                total: n.children,
            });
        }
        if k.inflight {
            out.push(TreeRow::Loading {
                parent: id,
                depth: n.depth + 1,
            });
        }
    }

    // ---- texts ----

    /// The count in the filter bar: `132 matches`, `8 at depth 1`, or nothing.
    #[must_use]
    pub fn count_text(&self) -> String {
        if let Some(f) = &self.found {
            return f.count.map_or_else(String::new, |n| {
                format!("{} match{}", group(n), if n == 1 { "" } else { "es" })
            });
        }
        let n = self.colours.colours.len();
        if n == 0 {
            return String::new();
        }
        match self.colour_depth() {
            Some(d) => format!("{n} at depth {d}"),
            None => format!("{n} coloured"),
        }
    }

    /// The cells of the selected hierarchies (nodes the model does not know count none).
    #[must_use]
    pub fn selected_cells(&self) -> u64 {
        self.colours
            .selection
            .iter()
            .filter_map(|id| self.node(*id))
            .map(|n| n.cells)
            .sum()
    }

    /// The status bar text: `8 hierarchies coloured`, `Hierarchy · i_div · 10 508 cells`.
    #[must_use]
    pub fn status_text(&self) -> Option<String> {
        match self.colours.selection.as_slice() {
            [] => {
                let n = self.colours.colours.len();
                (n > 0)
                    .then(|| format!("{n} hierarch{} coloured", if n == 1 { "y" } else { "ies" }))
            }
            [one] => self
                .node(*one)
                .map(|n| format!("Hierarchy · {} · {} cells", n.name, group(n.cells))),
            many => Some(format!(
                "{} hierarchies selected · {} cells",
                many.len(),
                group(self.selected_cells())
            )),
        }
    }

    /// Whether the clusters of the canvas are picked as hierarchies: there are colours.
    #[must_use]
    pub fn picking(&self) -> bool {
        !self.colours.colours.is_empty()
    }

    /// The legend. At fit, with every colour at one level: the level and the area shares and the cells
    /// of the top that no colour covers; else the hierarchies that meet `view` with their cells.
    #[must_use]
    pub fn legend(&self, view: Option<[i32; 4]>, fit: bool) -> Option<Legend> {
        let rows: Vec<&wire::ColourRow> =
            self.colours.colours.iter().filter(|c| !c.hidden).collect();
        if rows.is_empty() {
            return None;
        }
        let top = self.top.as_ref().map_or("top", |t| t.name.as_str());
        let leaf = |p: &str| p.rsplit('/').next().unwrap_or(p).to_owned();
        if let (true, Some(d)) = (fit, self.colour_depth()) {
            let covered: f64 = rows.iter().map(|r| r.share).sum();
            let shares = |s: f64| {
                if s >= 10.0 {
                    format!("{s:.0}%")
                } else {
                    format!("{s:.1}%")
                }
            };
            return Some(Legend {
                subtitle: format!("depth {d}"),
                rows: rows
                    .iter()
                    .map(|r| (r.slot, leaf(&r.path), shares(r.share)))
                    .collect(),
                own: Some((
                    format!("{top} (own cells)"),
                    shares((100.0 - covered).max(0.0)),
                )),
            });
        }
        let meets = |b: &[i32; 4]| {
            view.is_none_or(|v| b[0] < v[2] && b[2] > v[0] && b[1] < v[3] && b[3] > v[1])
        };
        let rows: Vec<(u8, String, String)> = rows
            .iter()
            .filter(|r| r.bbox.as_ref().is_none_or(meets))
            .map(|r| {
                let label = match r.path.rsplit_once('/') {
                    Some((_, l)) => format!("…/{l}"),
                    None => r.path.clone(),
                };
                (r.slot, label, group(r.cells))
            })
            .collect();
        Some(Legend {
            subtitle: "in view".to_owned(),
            rows,
            own: None,
        })
    }

    /// Whether the model waits for something and wants a frame (a request is on its way).
    #[must_use]
    pub fn needs_wake(&self, now: f64) -> bool {
        let filter_due = pattern(&self.filter) != self.found.as_ref().map(|f| f.pat.clone());
        !self.pending.is_empty()
            || self.s_top.inflight
            || self.s_colour.inflight
            || filter_due
            || self.kids.values().any(|k| k.inflight)
            || self.s_object.waiting(now)
            || self.top.is_none()
    }

    /// The panel was drawn at `now`.
    pub fn touch(&mut self, now: f64) {
        self.last_touch = now;
    }

    /// The filter text changed at `now`.
    pub fn filter_changed(&mut self, now: f64) {
        self.filter_at = now;
    }

    /// Sorting changed: the children are loaded again in the new order.
    pub fn set_sort(&mut self, sort: Sort) {
        if self.sort != sort {
            self.sort = sort;
        }
    }

    /// The pattern that is applied, for tests and the match marking.
    #[must_use]
    pub fn needle(&self) -> Option<String> {
        let t = self.filter.trim().to_lowercase();
        (!t.is_empty()).then_some(t)
    }
}

/// What the status bar hints while the clusters of the canvas are picked as hierarchies.
pub const PICK_HINT: &str = if cfg!(target_os = "macos") {
    "Click to select · Cmd-click to add"
} else {
    "Click to select · Ctrl-click to add"
};
