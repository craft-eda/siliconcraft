//! The hierarchy browser: the model of the left dock, its tree, the filter, the selection and the
//! colours, and the layer on the canvas.
//!
//! `Hier` is the model. It decides what to ask (`tick`), takes what came back (`apply`) and holds
//! no connection: asks leave through the session threads. Everything in it is pure and tested
//! without a window; the drawing is in `view` and `tilelayer`. The server owns the hierarchy, its
//! sums, the order of the children, the filter, the colours, the selection and every number the
//! panel shows (`design.object` and `design.find` on `hier_node`, `view.colour`, `view.select`);
//! the model keeps the pages it got and the answers of the commands, and draws them.
//!
//! - The tree is read lazily: the top on open, the children of a node when it opens, a page of
//!   [`wire::PAGE`] at a time (`Show next` asks the next), in the order the server gives them
//!   (by area or by name, a change of order loads again).
//! - A filter is the text as typed, matched on the server by the one fuzzy matcher of names, sent
//!   after the text has been still for a moment (the characters it matched are marked); the answer is the first matches of each parent with the ancestors in tree order, and a
//!   row per parent that has more (`N more matches`) that asks the next page of that parent.
//! - The colours and the selection are those of the server's state for the view: every change is a
//!   command, the answer is the new state, and the state is asked again once a second with the
//!   version the window has, so a change of the command line shows up and a poll that finds
//!   nothing new costs nothing. The colour each shown row, the node in Properties and the palette
//!   show is the server's (`view.colour` with `shown_from`: a fixed block of [`wire::SHOWN_MAX`]
//!   nodes and the version, so the request of a state does not depend on the rows on screen), asked
//!   again when the version moves, and dropped when the version goes down (a snapshot, or a
//!   server that started again); the hues in use, the counts and the level are the state's. The
//!   coloured rows of the Layers group come a page at a time.
//! - The rows of the table are made when something changed, not every frame.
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
use wire::{ColourRow, ColourWire, Hit, Node, Slack, Sort};

/// The shortest time between two polls of the colours.
pub const POLL_SECS: f64 = 1.0;
/// The time the filter text stays still before it is sent.
pub const FILTER_SECS: f64 = 0.25;
/// The time the search text stays still before it is sent.
pub const SEARCH_SECS: f64 = 0.25;
/// The wait after a failure.
pub const FAIL_SECS: f64 = 3.0;
/// The most pages of children asked at one time (Expand to depth opens many nodes at once).
pub const PAGES_IN_FLIGHT: usize = 4;
/// How long after it was drawn the dock counts as shown.
pub const SHOWN_SECS: f64 = 1.0;

/// What the Layers tab does with the cells that have no colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Uncoloured {
    /// They stay as the placement draws them.
    AsPlacement,
    /// They are dimmed.
    #[default]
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

/// The answer of the filter: the nodes in tree order (whether each matches itself), the parents that
/// have more matches than shown and the ones being asked for.
#[derive(Clone, Debug, Default)]
struct Found {
    pat: String,
    items: BTreeMap<u32, bool>,
    /// The characters of the instance name and of the module of each match that the server
    /// matched.
    hits: BTreeMap<u32, [Vec<u32>; 2]>,
    /// A parent: how many more matches it has, and the last of its matches the window has.
    more: BTreeMap<u32, (u32, u32)>,
    asking: BTreeSet<u32>,
    wanted: BTreeSet<u32>,
    next: Option<String>,
    count: Option<u64>,
    inflight: bool,
    more_pages: bool,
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
    /// `87 more matches · Show next 50`: after the matches of one parent, at their level.
    MoreMatches {
        /// The parent whose matches continue; none for the matches after the last page.
        parent: Option<u32>,
        /// The level of the rows.
        depth: u32,
        /// The matches not shown, when known.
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

/// The pattern of the filter text: the text as typed, trimmed (the one fuzzy matcher of names on
/// the server; lower case ignores case).
fn pattern(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// The path of a node as the panel shows it: from the first child, with a leading `/`.
#[must_use]
pub fn shown_path(path: &str) -> String {
    craft_core::hier_name::rooted(path)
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
    /// The colour each node shows, as the server gave it, with the version of the state it is of.
    shown: BTreeMap<u32, (u64, Option<Shown>)>,
    /// The coloured rows of the pages after the first answer, and the cursor of the next page.
    more_rows: Vec<ColourRow>,
    more_next: Option<u32>,
    /// A page came of a newer version than the state: no page is asked until the state comes.
    page_behind: bool,
    /// The colours shown came of a newer version than the state: none are asked until it comes.
    shown_behind: bool,
    /// How many coloured rows the Layers group shows.
    pub layer_rows: usize,
    /// A click on a cell waits for the colours of its nodes: the row, why and the nodes. Kept apart
    /// from a waiting hover, so a hover never replaces a click.
    pending_pick: Option<(u32, Why, Vec<u32>)>,
    /// A hover on a cell waits for the colours of its nodes: the row and the nodes.
    pending_hover: Option<(u32, Why, Vec<u32>)>,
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
    expand_depth: Option<u32>,
    /// With a depth to open: the most nodes the opening makes known.
    expand_cap: Option<usize>,
    /// The node in full when one is selected.
    pub details: Option<Details>,
    /// The timing of its subtree: the node and the answer (none: not run).
    pub slack: Option<(u32, Option<Slack>)>,
    /// The build of the served timer once it is ready (`timing` state `ready`); none while timing
    /// has not run, runs or failed. The timing of a subtree is asked only of a ready timer, so
    /// reading the card never starts timing.
    pub timer: Option<u64>,
    /// The opacity of the fill of the coloured cells, percent.
    pub opacity: u8,
    /// What happens to the cells without a colour.
    pub uncoloured: Uncoloured,
    /// The number of the selection (`crate::slot::next_selection`), 0 for none: set when this window
    /// changes the selection, not when another client does.
    pub selected_at: u64,
    own_selects: u32,
    selection_changed: bool,
    zoom: Option<[i32; 4]>,
    zoom_to: Option<Vec<u32>>,
    pending: Vec<Ask>,
    rows_cache: std::sync::Arc<Vec<TreeRow>>,
    /// The most characters of the cells, macros, area and share of the rows of `rows_cache`.
    num_chars: [usize; 4],
    rows_dirty: bool,
    s_top: Slot,
    s_colour: Slot,
    s_find: Slot,
    s_count: Slot,
    s_object: Slot,
    s_slack: Slot,
    s_owner: Slot,
    s_hits: Slot,
    s_shown: Slot,
    s_page: Slot,
    last_poll: f64,
    last_touch: f64,
    /// The last failure.
    pub error: Option<String>,
    /// The cell under the pointer and the node of its cluster, once known.
    pub hover: Option<(u32, u32)>,
    hover_row: Option<u32>,
    /// The search of instances and nets is open.
    pub find_open: bool,
    /// The text of the search field.
    pub find_text: String,
    find_at: f64,
    find_sent: String,
    /// What the search found.
    pub hits: Vec<Hit>,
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
            shown: BTreeMap::new(),
            more_rows: Vec::new(),
            page_behind: false,
            shown_behind: false,
            more_next: None,
            layer_rows: wire::PAGE as usize,
            pending_pick: None,
            pending_hover: None,
            depth_text: "1".to_owned(),
            legend_on: true,
            palette: None,
            palette_depth: "1".to_owned(),
            palette_at: [0.0; 2],
            expand_depth: None,
            expand_cap: None,
            details: None,
            slack: None,
            timer: None,
            opacity: 60,
            uncoloured: Uncoloured::Dimmed,
            selected_at: 0,
            own_selects: 0,
            selection_changed: false,
            zoom: None,
            zoom_to: None,
            pending: Vec::new(),
            rows_cache: std::sync::Arc::new(Vec::new()),
            num_chars: [0; 4],
            rows_dirty: true,
            s_top: Slot::default(),
            s_colour: Slot::default(),
            s_find: Slot::default(),
            s_count: Slot::default(),
            s_object: Slot::default(),
            s_slack: Slot::default(),
            s_owner: Slot::default(),
            s_hits: Slot::default(),
            s_shown: Slot::default(),
            s_page: Slot::default(),
            last_poll: f64::NEG_INFINITY,
            last_touch: f64::NEG_INFINITY,
            error: None,
            hover: None,
            hover_row: None,
            find_open: false,
            find_text: String::new(),
            find_at: 0.0,
            find_sent: String::new(),
            hits: Vec::new(),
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
        fresh.last_touch = self.last_touch;
        *self = fresh;
    }

    /// Follows the served timer: `build` is its build once it is ready, none otherwise. Another
    /// build asks the timing of the node in Properties again.
    pub fn sync_timer(&mut self, build: Option<u64>) {
        if self.timer != build {
            self.timer = build;
            self.slack = None;
        }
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

    /// The panel was drawn at `now`.
    pub fn touch(&mut self, now: f64) {
        self.last_touch = now;
    }

    /// Whether the Hierarchy tab is on screen at `now`: it was drawn a moment ago.
    #[must_use]
    pub fn shown(&self, now: f64) -> bool {
        now - self.last_touch < SHOWN_SECS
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
        // The canvas draws the state of the server whether or not the dock is drawn: slower when
        // it is not. The poll names the version the window has.
        let every = if self.shown(now) {
            POLL_SECS
        } else {
            POLL_SECS * 5.0
        };
        if self.s_colour.ready(now) && now - self.last_poll >= every {
            self.last_poll = now;
            self.s_colour.inflight = true;
            out.push(Ask::Colour {
                cid: cid.clone(),
                params: wire::poll_params(self.colours.version),
            });
        }
        // The colours of the nodes on screen that are not known for this version: one block of
        // nodes at a time, the first that holds a wanted node.
        if self.s_shown.ready(now)
            && !self.shown_behind
            && let Some(from) = self.shown_missing_block()
        {
            self.s_shown.inflight = true;
            out.push(Ask::Shown {
                cid: cid.clone(),
                from,
                version: self.colours.version,
            });
        }
        // The next page of coloured rows when the Layers group shows more than there are.
        if self.layer_rows > self.colours.colours.len() + self.more_rows.len()
            && self.s_page.ready(now)
            && !self.page_behind
        {
            let next = if self.more_rows.is_empty() {
                self.colours.next
            } else {
                self.more_next
            };
            if let Some(after) = next {
                self.s_page.inflight = true;
                out.push(Ask::ColourPage {
                    cid: cid.clone(),
                    after,
                });
            }
        }
        // The filter text, once it has been still.
        let want = pattern(&self.filter);
        let applied = self.found.as_ref().map(|f| f.pat.clone());
        if want != applied && now - self.filter_at >= FILTER_SECS && self.s_find.ready(now) {
            self.rows_dirty = true;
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
        if let Some(f) = &mut self.found {
            if f.more_pages && !f.inflight && f.next.is_some() && self.s_find.ready(now) {
                f.more_pages = false;
                f.inflight = true;
                self.s_find.inflight = true;
                out.push(Ask::Find {
                    cid: cid.clone(),
                    pat: f.pat.clone(),
                    after: f.next.clone(),
                });
            }
            // The next matches of a parent, one parent at a time.
            if !f.inflight
                && let Some(&parent) = f.wanted.iter().find(|p| !f.asking.contains(p))
                && self.s_find.ready(now)
            {
                f.wanted.remove(&parent);
                f.asking.insert(parent);
                self.s_find.inflight = true;
                out.push(Ask::FindUnder {
                    cid: cid.clone(),
                    pat: f.pat.clone(),
                    parent,
                    after: f.more.get(&parent).map(|m| crate::hier::node_ref(m.1)),
                });
            }
        }
        if let Some(d) = self.expand_depth {
            let before = self.open.len();
            let mut next: Vec<u32> = self
                .nodes
                .values()
                .filter(|n| n.depth < d && n.children > 0 && !self.open.contains(&n.id))
                .map(|n| n.id)
                .collect();
            let settled = !self.kids.values().any(|k| k.inflight);
            let next_left = !next.is_empty();
            if let Some(cap) = self.expand_cap {
                next = self.within_cap(next, cap, settled);
            }
            self.open.extend(next);
            if self.open.len() != before {
                self.rows_dirty = true;
            }
            if self.open.len() == before && settled && !(self.expand_cap.is_some() && next_left) {
                self.expand_depth = None;
            }
        }
        // The children of the open nodes, a few pages at a time.
        let sort = self.sort;
        let mut inflight = self.kids.values().filter(|k| k.inflight).count();
        for id in self.open.iter().copied().chain([0]) {
            let children = self.nodes.get(&id).map_or(0, |n| n.children);
            let k = self.kids.entry(id).or_default();
            if k.sort != sort {
                *k = Kids {
                    sort,
                    ..Kids::default()
                };
                self.rows_dirty = true;
            }
            if k.inflight || children == 0 || inflight >= PAGES_IN_FLIGHT {
                continue;
            }
            let first = !k.asked;
            if first || (k.more && k.next.is_some()) {
                k.inflight = true;
                k.asked = true;
                k.more = false;
                inflight += 1;
                self.rows_dirty = true;
                out.push(Ask::Children {
                    cid: cid.clone(),
                    node: id,
                    sort,
                    after: if first { 0 } else { k.next.unwrap_or(0) },
                });
            }
        }
        // The node in Properties and its timing.
        if let Some(id) = self.selected_one() {
            if self.details.as_ref().map(|d| d.node.id) != Some(id) && self.s_object.ready(now) {
                self.s_object.inflight = true;
                out.push(Ask::Object {
                    cid: cid.clone(),
                    node: id,
                });
            } else if self.details.as_ref().map(|d| d.node.id) == Some(id)
                && self.timer.is_some()
                && self.slack.as_ref().map(|s| s.0) != Some(id)
                && self.s_slack.ready(now)
            {
                self.s_slack.inflight = true;
                out.push(Ask::Slack {
                    cid: cid.clone(),
                    node: id,
                });
            }
        } else {
            self.details = None;
            self.slack = None;
        }
        // Boxes of the selected nodes the model does not know, for the labels and the zoom.
        if self.s_object.ready(now)
            && !self.s_object.inflight
            && let Some(id) = self.colours.selection.iter().copied().take(64).find(|id| {
                self.node(*id)
                    .is_none_or(|n| n.bbox.is_none() && n.cells > 0)
                    && self.selected_one() != Some(*id)
            })
        {
            self.s_object.inflight = true;
            out.push(Ask::Object {
                cid: cid.clone(),
                node: id,
            });
        }
        // The search of instances and nets, once the text has been still.
        let text = self.find_text.trim().to_owned();
        if self.find_open
            && text != self.find_sent
            && now - self.find_at >= SEARCH_SECS
            && self.s_hits.ready(now)
        {
            self.find_sent.clone_from(&text);
            if text.is_empty() {
                self.hits.clear();
            } else {
                self.s_hits.inflight = true;
                out.push(Ask::Search { cid, text });
            }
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
        self.rows_dirty = true;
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
            (Ask::Find { pat, .. }, Reply::Found(items, next)) => {
                self.s_find.ok();
                let Some(f) = self.found.as_mut().filter(|f| f.pat == pat) else {
                    return;
                };
                f.inflight = false;
                for (n, matched) in items {
                    let id = n.id;
                    if matched {
                        f.hits.insert(id, n.hits.clone());
                    }
                    if let (Some(more), Some(parent)) = (n.more, n.parent) {
                        f.more.insert(parent, (more, id));
                    }
                    let e = f.items.entry(id).or_insert(matched);
                    *e = *e || matched;
                    self.nodes.insert(id, n);
                }
                f.next = next;
            }
            (Ask::FindUnder { pat, parent, .. }, Reply::Found(items, _)) => {
                self.s_find.ok();
                let Some(f) = self.found.as_mut().filter(|f| f.pat == pat) else {
                    return;
                };
                f.asking.remove(&parent);
                f.more.remove(&parent);
                for (n, _) in items {
                    let id = n.id;
                    f.hits.insert(id, n.hits.clone());
                    if let Some(more) = n.more {
                        f.more.insert(parent, (more, id));
                    }
                    f.items.insert(id, true);
                    self.nodes.insert(id, n);
                }
            }
            (Ask::Find { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_find, &e, &mut self.error);
                if let Some(f) = &mut self.found {
                    f.inflight = false;
                }
            }
            (Ask::FindUnder { parent, .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_find, &e, &mut self.error);
                if let Some(f) = &mut self.found {
                    f.asking.remove(&parent);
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
            (ask @ (Ask::Colour { .. } | Ask::Select { .. }), Reply::Colour(c)) => {
                self.s_colour.ok();
                self.error = None;
                let own = matches!(ask, Ask::Select { .. });
                let adds = matches!(&ask, Ask::Select { params, .. } if params["op"] == "add");
                if own {
                    self.own_selects = self.own_selects.saturating_sub(1);
                }
                if !c.unchanged {
                    self.page_behind = false;
                }
                if c.unchanged {
                    self.shown_behind = false;
                    return;
                }
                if c.selection != self.colours.selection {
                    if own {
                        self.selected_at = crate::slot::next_selection();
                        self.selection_changed = !c.selection.is_empty() && !adds;
                    }
                    if c.selection.len() != 1 {
                        self.details = None;
                        self.slack = None;
                    }
                }
                if c.version != self.colours.version {
                    self.more_rows.clear();
                    self.more_next = None;
                    self.shown_behind = false;
                    let old = self.colours.version;
                    if c.version < old {
                        // The state went back (a snapshot has states, not a history, and a
                        // server that started again counts from 0): nothing known is of this
                        // state, and a colour of a higher version must not stand for it.
                        self.shown.clear();
                    } else {
                        // The colours shown stay until the new ones come; older ones go, so the
                        // map holds the nodes shown in two versions at most.
                        self.shown.retain(|_, e| e.0 >= old);
                    }
                }
                self.colours = c;
                self.zoom_when_known();
            }
            (Ask::Shown { version, .. }, Reply::Colour(c)) => {
                self.s_shown.ok();
                // An answer of another state than the window has is dropped. When the window
                // asked for the state it still has, the server moved on: the next ask waits for
                // the poll that brings the window there. Otherwise the window moved on itself.
                if c.version != self.colours.version {
                    if version == self.colours.version {
                        self.last_poll = f64::NEG_INFINITY;
                        self.shown_behind = true;
                    }
                    return;
                }
                for w in &c.shown {
                    let s = w.slot.map(|slot| Shown {
                        slot,
                        from: w.from.unwrap_or(w.node),
                    });
                    self.shown.insert(w.node, (c.version, s));
                }
                for (row, why, ids) in [self.pending_pick.take(), self.pending_hover.take()]
                    .into_iter()
                    .flatten()
                {
                    self.resolve_owner(row, why, ids);
                }
            }
            (Ask::Shown { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_shown, &e, &mut self.error);
            }
            (Ask::ColourPage { .. }, Reply::Colour(c)) => {
                self.s_page.ok();
                if c.version == self.colours.version {
                    self.more_rows.extend(c.colours);
                    self.more_next = c.next;
                } else if c.version > self.colours.version {
                    // The server moved on: poll now; no page is asked until the state comes.
                    self.last_poll = f64::NEG_INFINITY;
                    self.page_behind = true;
                }
            }
            (Ask::ColourPage { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_page, &e, &mut self.error);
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
            (Ask::Slack { .. }, Reply::Pending) => {
                self.s_slack.later(now, 1.0);
            }
            (Ask::Slack { node, .. }, Reply::Slack(s)) => {
                self.s_slack.ok();
                self.slack = Some((node, Some(s)));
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
                for n in &chain {
                    self.nodes.insert(n.id, n.clone());
                }
                let ids: Vec<u32> = chain.iter().map(|n| n.id).collect();
                self.resolve_owner(row, why, ids);
            }
            (Ask::Owner { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_owner, &e, &mut self.error);
            }
            (Ask::Search { text, .. }, Reply::Hits(hits)) => {
                self.s_hits.ok();
                if text == self.find_sent {
                    self.hits = hits;
                }
            }
            (Ask::Search { .. }, Reply::Down(e) | Reply::Failed(e)) => {
                fail(&mut self.s_hits, &e, &mut self.error);
            }
            _ => {}
        }
    }

    /// The nodes from the top to the scope of the cell in row `row` are known: once the colours
    /// they show are known for this version, the cluster is the tip (`Hover`) or is selected.
    fn resolve_owner(&mut self, row: u32, why: Why, ids: Vec<u32>) {
        let v = self.colours.version;
        if ids
            .iter()
            .any(|id| self.shown.get(id).is_none_or(|e| e.0 < v))
        {
            if why == Why::Hover {
                self.pending_hover = Some((row, why, ids));
            } else {
                self.pending_pick = Some((row, why, ids));
            }
            return;
        }
        let Some(pick) = self.cluster_of(&ids) else {
            return;
        };
        if why == Why::Hover {
            if self.hover_row == Some(row) {
                self.hover = Some((row, pick));
            }
        } else {
            let add = matches!(why, Why::Pick(true));
            self.open_to(&ids);
            self.own_selects += 1;
            self.pending.push(Ask::Select {
                cid: self.cid.clone(),
                params: serde_json::json!({"op": if add { "add" } else { "set" }, "nodes": [pick]}),
            });
        }
    }

    /// The first node of the first block of shown colours with a wanted node whose colour is not
    /// known for this version.
    fn shown_missing_block(&self) -> Option<u32> {
        let v = self.colours.version;
        self.shown_wanted()
            .into_iter()
            .find(|id| self.shown.get(id).is_none_or(|e| e.0 < v))
            .map(wire::block_of)
    }

    /// Whether the colour of every node the window shows is known for the state it has.
    #[must_use]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn shown_known(&self) -> bool {
        self.shown_missing_block().is_none()
    }

    /// The nodes whose colours the window shows: the rows of the tree, the node in Properties, the
    /// node of the palette and the nodes of a cell waiting for them.
    fn shown_wanted(&self) -> Vec<u32> {
        let mut out: Vec<u32> = self
            .rows_cache
            .iter()
            .filter_map(|r| match r {
                TreeRow::Node { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        out.extend(self.details.as_ref().map(|d| d.node.id));
        out.extend(self.palette);
        for (_, _, ids) in self.pending_pick.iter().chain(&self.pending_hover) {
            out.extend(ids.iter().copied());
        }
        let mut seen = BTreeSet::new();
        out.retain(|id| seen.insert(*id));
        out
    }

    /// Every coloured row the window has: the first page of the state and the pages after it that
    /// came (the Layers group asks them). The legend and the labels of the clusters read these.
    pub fn loaded_colour_rows(&self) -> impl Iterator<Item = &ColourRow> {
        self.colours.colours.iter().chain(&self.more_rows)
    }

    /// The coloured rows the Layers group shows, in tree order: the first [`Hier::layer_rows`] of
    /// the pages that came.
    #[must_use]
    pub fn colour_rows(&self) -> Vec<&ColourRow> {
        self.colours
            .colours
            .iter()
            .chain(&self.more_rows)
            .take(self.layer_rows)
            .collect()
    }

    /// The Layers group shows the next page of coloured rows.
    pub fn show_more_colours(&mut self) {
        self.layer_rows += wire::PAGE as usize;
    }

    fn zoom_when_known(&mut self) {
        let Some(ids) = &self.zoom_to else { return };
        if ids.iter().any(|id| self.node(*id).is_none()) {
            return;
        }
        let known: Vec<[i32; 4]> = ids
            .iter()
            .filter_map(|id| self.node(*id).and_then(|n| n.bbox))
            .collect();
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

    /// The colour a node shows, as the server gave it (its own, else that of the nearest coloured
    /// ancestor; a hidden colour is none); none until the server answered for the node.
    #[must_use]
    pub fn colour_of(&self, id: u32) -> Option<Shown> {
        self.shown.get(&id).and_then(|e| e.1)
    }

    /// The hues in use, from the state.
    #[must_use]
    pub fn used_slots(&self) -> BTreeSet<u8> {
        self.colours.used.iter().copied().collect()
    }

    /// The node has a colour of its own (that is shown).
    #[must_use]
    pub fn own_slot(&self, id: u32) -> Option<u8> {
        self.colour_of(id).filter(|s| s.own(id)).map(|s| s.slot)
    }

    /// The level every coloured node is at, when they are all at one (the state's).
    #[must_use]
    pub fn colour_depth(&self) -> Option<u32> {
        self.colours.depth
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
        self.rows_dirty = true;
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

    /// Shows or hides every colour: one command, one new state.
    pub fn set_visible_all(&mut self, on: bool) {
        self.colour_cmd(serde_json::json!({"op": "visible", "on": on}));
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
        self.rows_dirty = true;
    }

    /// Opens every node above level `depth`, loading what is needed.
    pub fn expand_to(&mut self, depth: u32) {
        self.expand_depth = Some(depth);
        self.expand_cap = None;
    }

    /// Opens the nodes above level `depth` a level at a time, in tree order, and stops when the
    /// nodes of the next one to open would make more than `cap` nodes known (a node shows its
    /// first page of children). What is opened depends on the design and not on the order the
    /// answers come in.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn expand_to_within(&mut self, depth: u32, cap: usize) {
        self.expand_depth = Some(depth);
        self.expand_cap = Some(cap);
    }

    /// The part of `next` that is opened under a cap of `cap` known nodes: nothing while an answer
    /// is on its way, else the nodes of the shallowest level that fit; when not all fit, the
    /// expansion ends.
    fn within_cap(&mut self, next: Vec<u32>, cap: usize, settled: bool) -> Vec<u32> {
        let asked = self.open.iter().all(|id| {
            self.nodes.get(id).is_none_or(|n| n.children == 0)
                || self.kids.get(id).is_some_and(|k| k.asked)
        });
        if !settled || !asked {
            return Vec::new();
        }
        let Some(level) = next
            .iter()
            .filter_map(|id| self.nodes.get(id).map(|n| n.depth))
            .min()
        else {
            return Vec::new();
        };
        let mut known = self.nodes.len() + 1;
        let mut out = Vec::new();
        let mut cut = false;
        for id in next {
            let Some(n) = self.nodes.get(&id).filter(|n| n.depth == level) else {
                continue;
            };
            let add = (n.children as usize).min(wire::PAGE as usize);
            if known + add > cap {
                cut = true;
                break;
            }
            known += add;
            out.push(id);
        }
        if cut {
            self.expand_depth = None;
        }
        out
    }

    /// Closes every node but the top.
    pub fn collapse_all(&mut self) {
        self.expand_depth = None;
        self.open.clear();
        self.open.insert(0);
        self.rows_dirty = true;
    }

    /// The rows on screen as text, one line per row, indented by level.
    #[must_use]
    pub fn as_text(&mut self) -> String {
        let mut s = String::new();
        let rows = self.rows();
        for r in rows.iter().cloned() {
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

    /// Shows the next page of the children of `parent`.
    pub fn show_more(&mut self, parent: Option<u32>) {
        match parent {
            Some(p) => {
                if let Some(k) = self.kids.get_mut(&p) {
                    k.more = true;
                }
            }
            None => self.show_more_matches(None),
        }
    }

    /// Shows the next matches of `parent` (the next page of the matches after the last page when
    /// none).
    pub fn show_more_matches(&mut self, parent: Option<u32>) {
        if let Some(f) = &mut self.found {
            match parent {
                Some(p) => {
                    f.wanted.insert(p);
                }
                None => f.more_pages = true,
            }
        }
    }

    /// A click on a row: selects the node, or with `add` adds it to the selection or takes it out.
    pub fn click(&mut self, id: u32, add: bool) {
        self.own_selects += 1;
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
        if self.colours.selection.is_empty() {
            return;
        }
        self.own_selects += 1;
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

    /// The selection was changed from this window to something: a cell pick is then dropped, once.
    pub fn take_selection_changed(&mut self) -> bool {
        std::mem::take(&mut self.selection_changed)
    }

    /// Selects every match of the filter (Enter): one command that names the pattern.
    pub fn select_matches(&mut self) {
        let Some(f) = &self.found else { return };
        self.own_selects += 1;
        self.pending.push(Ask::Select {
            cid: self.cid.clone(),
            params: serde_json::json!({"op": "set", "pattern": f.pat, "match": "fuzzy"}),
        });
    }

    /// A click on the canvas on the cell in instance row `row`: the hierarchy of its cluster is
    /// selected, or with `add` added to the selection.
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

    /// The text of the search changed at `now`.
    pub fn find_changed(&mut self, now: f64) {
        self.find_at = now;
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
        self.rows_dirty = true;
    }

    /// The rows of the table, made again only when something changed.
    pub fn rows(&mut self) -> std::sync::Arc<Vec<TreeRow>> {
        if self.rows_dirty {
            self.rows_cache = std::sync::Arc::new(self.build_rows());
            self.num_chars = self.count_chars(&self.rows_cache);
            self.rows_dirty = false;
        }
        std::sync::Arc::clone(&self.rows_cache)
    }

    /// The most characters the cells, macros, area and share columns show for the rows of
    /// [`Hier::rows`]: the number columns are as wide as their widest value, made once with the
    /// rows.
    pub fn number_chars(&mut self) -> [usize; 4] {
        let _ = self.rows();
        self.num_chars
    }

    fn count_chars(&self, rows: &[TreeRow]) -> [usize; 4] {
        let mut most = [0usize; 4];
        for r in rows {
            let TreeRow::Node { id, .. } = r else {
                continue;
            };
            let Some(n) = self.node(*id) else { continue };
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "an area in square microns, rounded as the column shows it"
            )]
            let area = n.area.round().max(0.0) as u64;
            let texts = [
                crate::kit::axis::group(n.cells),
                if n.macros == 0 {
                    "·".to_owned()
                } else {
                    crate::kit::axis::group(n.macros)
                },
                crate::kit::axis::group(area),
                crate::kit::tree::share_text(n.share),
            ];
            for (m, t) in most.iter_mut().zip(texts) {
                *m = (*m).max(t.chars().count());
            }
        }
        most
    }

    fn build_rows(&self) -> Vec<TreeRow> {
        let mut out = Vec::new();
        if let Some(f) = &self.found {
            // The nodes in tree order; a parent that has more matches gets its row after all the
            // nodes of its subtree that are in the window.
            let mut stack: Vec<u32> = Vec::new();
            let close = |stack: &mut Vec<u32>, out: &mut Vec<TreeRow>, upto: Option<u32>| {
                while let Some(&p) = stack.last() {
                    if upto.is_some_and(|n| self.is_inside(p, n)) {
                        break;
                    }
                    stack.pop();
                    if let Some(&(more, _)) = f.more.get(&p) {
                        out.push(TreeRow::MoreMatches {
                            parent: Some(p),
                            depth: self.node(p).map_or(0, |n| n.depth + 1),
                            remaining: Some(u64::from(more)),
                        });
                    }
                }
            };
            let parents: BTreeSet<u32> = f
                .items
                .keys()
                .filter_map(|id| self.node(*id).and_then(|n| n.parent))
                .collect();
            for (id, matched) in &f.items {
                let Some(n) = self.node(*id) else { continue };
                close(&mut stack, &mut out, Some(*id));
                out.push(TreeRow::Node {
                    id: *id,
                    depth: n.depth,
                    open: n.children > 0 && parents.contains(id),
                    matched: *matched,
                });
                if f.more.contains_key(id) {
                    stack.push(*id);
                }
            }
            close(&mut stack, &mut out, None);
            if f.next.is_some() || f.inflight {
                out.push(TreeRow::MoreMatches {
                    parent: None,
                    depth: 0,
                    remaining: None,
                });
            }
            return out;
        }
        if self.top.is_some() {
            self.walk(0, &mut out);
        }
        out
    }

    /// Whether `n` is inside the subtree of `p` (or is `p`), by the parents the model knows.
    fn is_inside(&self, p: u32, n: u32) -> bool {
        let mut at = Some(n);
        while let Some(a) = at {
            if a == p {
                return true;
            }
            at = self.node(a).and_then(|x| x.parent);
        }
        false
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
        if k.inflight || !k.asked {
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
        match self.colour_depth() {
            Some(d) if self.colours.colours_total > 0 => {
                format!("{} at depth {d}", self.colours.colours_total)
            }
            // Colours at several levels: no single level to count.
            None if self.colours.colours_total > 0 => String::new(),
            // Nothing coloured: the count of the level shown, the children of the top.
            _ => self
                .top
                .as_ref()
                .filter(|t| t.children > 0)
                .map_or_else(String::new, |t| format!("{} at depth 1", t.children)),
        }
    }

    /// The cells of the selected hierarchies, one count for a hierarchy inside another (the
    /// server's number).
    #[must_use]
    pub fn selected_cells(&self) -> u64 {
        self.colours.selected_cells
    }

    /// The status bar text: `8 hierarchies coloured`, `Hierarchy · i_div · 10 508 cells`.
    #[must_use]
    pub fn status_text(&self) -> Option<String> {
        match self.colours.selection.as_slice() {
            [] => {
                let n = self.colours.colours_total;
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

    /// The legend. At fit, with every colour at one level: the level and the area shares and the
    /// cells of the top that no colour covers; else the hierarchies that meet `view` with their
    /// cells.
    #[must_use]
    pub fn legend(&self, view: Option<[i32; 4]>, fit: bool) -> Option<Legend> {
        let rows: Vec<&wire::ColourRow> = self.loaded_colour_rows().filter(|c| !c.hidden).collect();
        if rows.is_empty() {
            return None;
        }
        let top = self.top.as_ref().map_or("top", |t| t.name.as_str());
        let leaf = |p: &str| craft_core::hier_name::split_leaf(p).1.to_owned();
        if let (true, Some(d)) = (fit, self.colour_depth()) {
            // The legend gives the shares with one decimal at every size, as the mock-up does.
            let shares = |s: f64| format!("{s:.1}%");
            return Some(Legend {
                subtitle: format!("depth {d}"),
                rows: rows
                    .iter()
                    .map(|r| (r.slot, leaf(&r.path), shares(r.share)))
                    .collect(),
                own: Some((format!("{top} (own cells)"), shares(self.colours.own_share))),
            });
        }
        let meets = |b: &[i32; 4]| {
            view.is_none_or(|v| b[0] < v[2] && b[2] > v[0] && b[1] < v[3] && b[3] > v[1])
        };
        let rows: Vec<(u8, String, String)> = rows
            .iter()
            .filter(|r| r.bbox.as_ref().is_none_or(meets))
            .map(|r| {
                let label = match craft_core::hier_name::split_leaf(&r.path) {
                    (Some(_), l) => craft_core::hier_name::object("…", l),
                    (None, _) => r.path.clone(),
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

    /// The filter text changed at `now`.
    pub fn filter_changed(&mut self, now: f64) {
        self.filter_at = now;
    }

    /// Sorting changed: the children are loaded again in the new order.
    pub fn set_sort(&mut self, sort: Sort) {
        if self.sort != sort {
            self.sort = sort;
            self.rows_dirty = true;
        }
    }

    /// The characters of the instance name and of the module of `id` that the filter matched,
    /// as the server gave them; none outside a filter or for an ancestor kept for the path.
    #[must_use]
    pub fn filter_hits(&self, id: u32) -> Option<&[Vec<u32>; 2]> {
        self.found.as_ref()?.hits.get(&id)
    }
}

/// The reference of a node as the commands take it.
#[must_use]
pub fn node_ref(n: u32) -> String {
    format!("hier:{n}")
}

/// What the status bar hints while a click on the canvas picks a hierarchy.
pub const PICK_HINT: &str = if cfg!(target_os = "macos") {
    "Click to select · Cmd-click to add"
} else {
    "Click to select · Ctrl-click to add"
};
