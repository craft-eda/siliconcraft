//! The clock tree debugger: the model of the Clock Tree panel, the diagram, and the clock tree
//! layer on the canvas.
//!
//! `ClockTree` is the model. It decides what to ask (`tick`), takes what came back (`apply`) and
//! holds no connection: asks leave through the session threads. Everything in it is pure and
//! tested without a window; the drawing is in `view` and `diagram`, the layout in `layout`.
//!
//! - Every ask and answer carries the content id and the build of the timer (the timing state
//!   says which); an answer for another one is dropped, and a new build clears what was loaded.
//! - The cut is asked again when the selected tree, the expanded or the collapsed nodes change;
//!   the cut on screen stays until the new one is there.
//! - One request of a kind is on its way at a time; a busy server (`429`) is asked again after a
//!   backoff, a failure after a pause, and nothing is asked while the panel is not on screen.

use std::collections::BTreeSet;

pub mod diagram;
pub mod layout;
pub mod tilelayer;
pub mod view;
pub mod wire;

pub use wire::{Answer, Ask, Edge, Reply, Side};

use wire::{Cut, Enable, TreeRep};

/// A panel that drew within this many seconds is on screen.
pub const VISIBLE_SECS: f64 = 1.5;
/// The wait after a busy answer, doubling to four times this.
pub const BUSY_SECS: f64 = 1.0;
/// The wait after a failure.
pub const FAIL_SECS: f64 = 3.0;

/// Which arrivals the diagram shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The earliest arrivals.
    Early,
    /// The latest arrivals.
    Late,
    /// Both: early as outline above late as filled.
    Both,
}

impl Mode {
    /// The sides drawn, early first.
    #[must_use]
    pub fn sides(self) -> &'static [Side] {
        match self {
            Mode::Early => &[Side::Early],
            Mode::Late => &[Side::Late],
            Mode::Both => &[Side::Early, Side::Late],
        }
    }

    /// The index in the header control (`Early`, `Late`, `Both`).
    #[must_use]
    pub fn index(self) -> usize {
        match self {
            Mode::Early => 0,
            Mode::Late => 1,
            Mode::Both => 2,
        }
    }

    /// The mode of a header control index.
    #[must_use]
    pub fn of_index(i: usize) -> Mode {
        match i {
            0 => Mode::Early,
            1 => Mode::Late,
            _ => Mode::Both,
        }
    }
}

/// One kind of request: at most one is on its way, and the next waits for a time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Slot {
    inflight: bool,
    not_before: f64,
    streak: u32,
}

impl Slot {
    fn ready(&self, now: f64) -> bool {
        !self.inflight && now >= self.not_before
    }

    fn ok(&mut self) {
        self.inflight = false;
        self.streak = 0;
    }

    fn fail(&mut self, now: f64, base: f64, max: f64) {
        self.inflight = false;
        self.streak = self.streak.saturating_add(1);
        let wait = base * f64::from(1_u32 << (self.streak - 1).min(3));
        self.not_before = now + wait.min(max);
    }
}

/// What the cut on screen was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CutKey {
    build: u64,
    tree: u32,
    expand: Vec<u32>,
    collapse: Vec<u32>,
}

/// The state of the diagram's camera: the pixels per ns and the offsets, for time and for the
/// slot axis. `fit` asks for the fit on the next draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// Pixels per ns.
    pub y_scale: f32,
    /// Pixels of the top of the axis from the top of the diagram.
    pub y_off: f32,
    /// Pixels per slot.
    pub x_scale: f32,
    /// Pixels of the left of the first slot from the left of the diagram.
    pub x_off: f32,
    /// Fit on the next draw.
    pub fit: bool,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            y_scale: 400.0,
            y_off: 26.0,
            x_scale: 40.0,
            x_off: 10.0,
            fit: true,
        }
    }
}

/// The model of the Clock Tree panel.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent view switches of the panel and the layers"
)]
pub struct ClockTree {
    cid: String,
    build: Option<u64>,
    /// Early, Late or Both.
    pub mode: Mode,
    /// The edge at the pins.
    pub edge: Edge,
    /// The tree the diagram shows.
    pub tree: u32,
    /// The figures and latency of every tree.
    pub trees: Option<Vec<TreeRep>>,
    /// The selected tree with its histogram.
    pub detail: Option<TreeRep>,
    /// The cut of the selected tree.
    pub cut: Option<Cut>,
    cut_key: Option<CutKey>,
    /// The selected node and the report of its subtree.
    pub sub: Option<(u32, TreeRep)>,
    /// The selected node.
    pub sel: Option<u32>,
    /// The enable of the gates asked for (a node and what the library says; none for a node that
    /// is no clock gate).
    pub enables: std::collections::HashMap<u32, Option<Enable>>,
    /// The node under the pointer in the diagram and the time it got there.
    hover: Option<(u32, f64)>,
    /// Nodes the user opened.
    pub expanded: BTreeSet<u32>,
    /// Nodes the user closed.
    pub collapsed: BTreeSet<u32>,
    /// The camera of the diagram.
    pub camera: Camera,
    /// The selected node owns the Properties dock: the last thing selected, a node here or an
    /// object of the canvas, shows its properties. A selection on the canvas clears it.
    pub owns_props: bool,
    /// The camera follows the size of the area and the extent of the cut until the user zooms or
    /// pans, so the time axis always spans the whole height.
    pub auto_fit: bool,
    /// What the last fit was for: the width and height of the area, the slots and the end of time.
    pub fit_key: [f32; 4],
    /// The sinks are drawn on the canvas.
    pub show_sinks: bool,
    /// Trees whose layer on the canvas is off.
    pub hidden: BTreeSet<u32>,
    /// A canvas box the shell zooms to, once: `[x0, y0, x1, y1]` in DBU.
    zoom: Option<[i32; 4]>,
    s_trees: Slot,
    s_tree: Slot,
    s_cut: Slot,
    s_sub: Slot,
    s_gate: Slot,
    last_touch: f64,
    /// The last failure.
    pub error: Option<String>,
}

impl ClockTree {
    /// A model for the content id `cid`.
    #[must_use]
    pub fn new(cid: &str) -> Self {
        Self {
            cid: cid.to_owned(),
            build: None,
            mode: Mode::Late,
            edge: Edge::Rise,
            tree: 0,
            trees: None,
            detail: None,
            cut: None,
            cut_key: None,
            sub: None,
            sel: None,
            enables: std::collections::HashMap::new(),
            hover: None,
            expanded: BTreeSet::new(),
            collapsed: BTreeSet::new(),
            camera: Camera::default(),
            owns_props: false,
            auto_fit: true,
            fit_key: [0.0; 4],
            show_sinks: true,
            hidden: BTreeSet::new(),
            zoom: None,
            s_trees: Slot::default(),
            s_tree: Slot::default(),
            s_cut: Slot::default(),
            s_sub: Slot::default(),
            s_gate: Slot::default(),
            last_touch: f64::NEG_INFINITY,
            error: None,
        }
    }

    /// Starts over for a new content id: what was loaded belongs to the old one. The switches stay.
    pub fn sync_cid(&mut self, cid: &str) {
        if self.cid == cid {
            return;
        }
        let mut fresh = ClockTree::new(cid);
        fresh.mode = self.mode;
        fresh.edge = self.edge;
        fresh.show_sinks = self.show_sinks;
        fresh.last_touch = self.last_touch;
        *self = fresh;
    }

    /// The build of the timer the loaded data is from, and the build the timing state says is
    /// current: another one clears the data (the aggregates and arrivals belong to a timer).
    pub fn sync_build(&mut self, build: Option<u64>) {
        if self.build == build {
            return;
        }
        let was = self.build;
        self.build = build;
        // A first build keeps nothing to clear; a change of build, or its loss, does.
        if was.is_some() {
            self.trees = None;
            self.detail = None;
            self.cut = None;
            self.cut_key = None;
            self.sub = None;
            self.enables.clear();
            self.s_trees = Slot::default();
            self.s_tree = Slot::default();
            self.s_cut = Slot::default();
            self.s_sub = Slot::default();
            self.s_gate = Slot::default();
        }
    }

    /// The build the data is from.
    #[must_use]
    pub fn build(&self) -> Option<u64> {
        self.build
    }

    /// The panel was drawn at `now`.
    pub fn touch(&mut self, now: f64) {
        self.last_touch = now;
    }

    /// The panel is on screen.
    #[must_use]
    pub fn visible(&self, now: f64) -> bool {
        now - self.last_touch <= VISIBLE_SECS
    }

    /// Selects the tree `k`: the diagram, histogram and cut are those of it.
    pub fn select_tree(&mut self, k: u32) {
        if self.tree == k {
            return;
        }
        self.tree = k;
        self.detail = None;
        self.cut = None;
        self.cut_key = None;
        self.sub = None;
        self.sel = None;
        self.enables.clear();
        self.expanded.clear();
        self.collapsed.clear();
        self.camera.fit = true;
    }

    /// The node under the pointer in the diagram, as of `now` (none when it left).
    pub fn set_hover(&mut self, node: Option<u32>, now: f64) {
        match (node, self.hover) {
            (None, _) => self.hover = None,
            (Some(n), Some((h, _))) if h == n => {}
            (Some(n), _) => self.hover = Some((n, now)),
        }
    }

    /// How long the pointer rests on a node before its gate is asked for, in seconds.
    pub const DWELL_SECS: f64 = 0.12;

    /// The clock gate whose enable is shown: the one under the pointer once it rested there, else
    /// the selected one.
    #[must_use]
    pub fn gate_target(&self, now: f64) -> Option<u32> {
        let gate = |n: u32| {
            self.cut
                .as_ref()?
                .nodes
                .iter()
                .find(|x| x.node == n)
                .filter(|x| x.role == "gate")
                .map(|x| x.node)
        };
        self.hover
            .filter(|h| now - h.1 >= Self::DWELL_SECS)
            .and_then(|h| gate(h.0))
            .or_else(|| self.sel.and_then(gate))
    }

    /// The gate card shows this gate: the one under the pointer, else the selected one.
    #[must_use]
    pub fn gate_shown(&self) -> Option<&wire::CutNode> {
        let n = self.hover.map(|h| h.0).filter(|&h| {
            self.cut
                .as_ref()
                .is_some_and(|c| c.nodes.iter().any(|x| x.node == h && x.role == "gate"))
        });
        let n = n.or(self.sel)?;
        self.cut
            .as_ref()?
            .nodes
            .iter()
            .find(|x| x.node == n && x.role == "gate")
    }

    /// Selects node `n` (or none).
    pub fn select(&mut self, n: Option<u32>) {
        // Selecting a node, also the one that is selected, makes it the last selection.
        self.owns_props = n.is_some();
        if self.sel == n {
            return;
        }
        self.sel = n;
        self.sub = None;
    }

    /// Opens a collapsed node: its children are loaded.
    pub fn expand(&mut self, n: u32) {
        self.collapsed.remove(&n);
        self.expanded.insert(n);
    }

    /// Closes a node: its subtree is one slot of the diagram. What was opened below it is
    /// forgotten, or the server would keep it open as an ancestor of what was opened.
    pub fn collapse(&mut self, n: u32) {
        if let Some(cut) = &self.cut {
            for x in layout::subtree(cut, n) {
                self.expanded.remove(&x);
            }
        }
        self.expanded.remove(&n);
        self.collapsed.insert(n);
    }

    /// Opens a node that is closed and closes one that is open: the one state behind a click on
    /// a glyph or a slot of the diagram and on a chevron of the subtree rows.
    pub fn toggle(&mut self, n: u32) {
        let open = self
            .cut
            .as_ref()
            .and_then(|c| c.nodes.iter().find(|x| x.node == n))
            .is_some_and(|x| x.state == "open");
        if open {
            self.collapse(n);
        } else {
            self.expand(n);
        }
    }

    /// Asks the shell to zoom the canvas to the subtree of the selected node, once.
    pub fn zoom_to_selection(&mut self) {
        let Some(sel) = self.sel else { return };
        if let Some(n) = self
            .cut
            .as_ref()
            .and_then(|c| c.nodes.iter().find(|n| n.node == sel))
        {
            self.zoom = Some(n.agg.bbox);
        }
    }

    /// The box the canvas should zoom to, once.
    pub fn take_zoom(&mut self) -> Option<[i32; 4]> {
        self.zoom.take()
    }

    /// The selected node of the cut.
    #[must_use]
    pub fn selected(&self) -> Option<&wire::CutNode> {
        let s = self.sel?;
        self.cut.as_ref()?.nodes.iter().find(|n| n.node == s)
    }

    fn key(&self, build: u64) -> CutKey {
        CutKey {
            build,
            tree: self.tree,
            expand: self.expanded.iter().copied().collect(),
            collapse: self.collapsed.iter().copied().collect(),
        }
    }

    /// What to ask for at `now`. Call once a frame; it marks what it returns as on its way.
    /// `ready` is whether the timer of the view is ready: nothing is asked before.
    pub fn tick(&mut self, now: f64, ready: bool) -> Vec<Ask> {
        let mut asks = Vec::new();
        let (Some(build), true) = (self.build, ready) else {
            return asks;
        };
        if !self.visible(now) {
            return asks;
        }
        let cid = self.cid.clone();
        if self.trees.is_none() && self.s_trees.ready(now) {
            self.s_trees.inflight = true;
            asks.push(Ask::Trees {
                cid: cid.clone(),
                build,
            });
        }
        let Some(trees) = &self.trees else {
            return asks;
        };
        if !trees.iter().any(|t| t.tree == self.tree) {
            return asks;
        }
        if self.detail.is_none() && self.s_tree.ready(now) {
            self.s_tree.inflight = true;
            asks.push(Ask::Tree {
                cid: cid.clone(),
                build,
                tree: self.tree,
            });
        }
        let key = self.key(build);
        if self.cut_key.as_ref() != Some(&key) && self.s_cut.ready(now) {
            self.s_cut.inflight = true;
            asks.push(Ask::Cut {
                cid: cid.clone(),
                build,
                tree: self.tree,
                expand: key.expand,
                collapse: key.collapse,
            });
        }
        if let Some(sel) = self.sel
            && self.sub.as_ref().is_none_or(|s| s.0 != sel)
            && self.s_sub.ready(now)
        {
            self.s_sub.inflight = true;
            asks.push(Ask::Sub {
                cid: cid.clone(),
                build,
                tree: self.tree,
                node: sel,
            });
        }
        // The gate under the pointer (after a short dwell) or the selected one: its enable.
        if let Some(node) = self.gate_target(now)
            && !self.enables.contains_key(&node)
            && self.s_gate.ready(now)
            && let Some(at) = self
                .cut
                .as_ref()
                .and_then(|c| c.nodes.iter().find(|n| n.node == node))
                .map(|n| (n.tree, n.local))
        {
            self.s_gate.inflight = true;
            asks.push(Ask::Gate {
                cid,
                build,
                tree: self.tree,
                node,
                at,
            });
        }
        asks
    }

    /// A frame is needed soon: a request waits for its time.
    #[must_use]
    pub fn needs_wake(&self, now: f64) -> bool {
        [
            self.s_trees,
            self.s_tree,
            self.s_cut,
            self.s_sub,
            self.s_gate,
        ]
        .iter()
        .any(|s| !s.inflight && s.not_before > now)
    }

    /// Takes an answer at `now`. `active` is the content id on screen: an answer of another
    /// content id or of another build is dropped.
    pub fn apply(&mut self, now: f64, active: &str, ans: Answer) {
        let Answer { ask, reply } = ans;
        if ask.cid() != self.cid || ask.cid() != active || Some(ask.build()) != self.build {
            return;
        }
        let slot = match &ask {
            Ask::Trees { .. } => &mut self.s_trees,
            Ask::Tree { .. } => &mut self.s_tree,
            Ask::Cut { .. } => &mut self.s_cut,
            Ask::Sub { .. } => &mut self.s_sub,
            Ask::Gate { .. } => &mut self.s_gate,
        };
        match &reply {
            Reply::Busy => {
                slot.fail(now, BUSY_SECS, BUSY_SECS * 4.0);
                return;
            }
            Reply::Pending => {
                slot.inflight = false;
                slot.not_before = now + BUSY_SECS;
                return;
            }
            Reply::Down(m) | Reply::Failed(m) => {
                slot.fail(now, FAIL_SECS, FAIL_SECS * 3.0);
                self.error = Some(m.clone());
                return;
            }
            _ => slot.ok(),
        }
        self.error = None;
        match (ask, reply) {
            (Ask::Trees { .. }, Reply::Report(r)) => {
                // The first clock is the selected one at first (a clock is its network, named by
                // its root tree); its layer is on and the others start off.
                if self.trees.is_none() {
                    if !r.trees.iter().any(|t| t.tree == self.tree)
                        && let Some(t) = r.trees.first()
                    {
                        self.tree = t.tree;
                    }
                    self.hidden = r
                        .trees
                        .iter()
                        .map(|t| t.tree)
                        .filter(|&t| t != self.tree)
                        .collect();
                }
                self.trees = Some(r.trees);
            }
            (Ask::Tree { tree, .. }, Reply::Report(r)) if tree == self.tree => {
                self.detail = r.trees.into_iter().next();
            }
            (
                Ask::Cut {
                    build,
                    tree,
                    expand,
                    collapse,
                    ..
                },
                Reply::Report(r),
            ) => {
                let key = CutKey {
                    build,
                    tree,
                    expand,
                    collapse,
                };
                // The tree or the nodes changed while it was on its way: it is not the one wanted.
                if tree == self.tree && r.cut.is_some() {
                    self.cut = r.cut;
                    self.cut_key = Some(key);
                }
            }
            (Ask::Sub { tree, node, .. }, Reply::Report(r))
                if tree == self.tree && self.sel == Some(node) =>
            {
                if let Some(t) = r.trees.into_iter().next() {
                    self.sub = Some((node, t));
                }
            }
            (Ask::Gate { node, tree, .. }, Reply::Enable(e)) if tree == self.tree => {
                self.enables.insert(node, e);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
