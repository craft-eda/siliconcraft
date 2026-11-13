//! The DRC panel: the model of a rule check of the served view, its list of markers with the
//! filters, the picked marker, and the marker layer on the canvas.
//!
//! `Drc` is the model. It decides what to ask (`tick`), takes what came back (`apply`) and holds
//! no connection: asks leave through the session threads. Everything in it is pure and tested
//! without a window; the drawing is in `view` and `tilelayer`.
//!
//! - On open the panel asks the state of the job of every scope and shows one with a job: the
//!   scope the user picked last if its job is ready or running, else the first ready scope in the
//!   order of the control (Routed, Wiring, All), else the first running one, else Routed. The
//!   pick is kept while the app runs, for every content id.
//! - A check is the job `drc:<scope>` of the view: `route.check` starts it, its state is polled
//!   while it runs, and once it is ready the counts, the pages and the markers are asked for under
//!   its build. An answer of another content id, scope or build is dropped, and a new build
//!   clears what was loaded.
//! - The list is pages of [`wire::PAGE`] rows; Previous goes back through the cursors of the
//!   pages seen. A filter (rule, layer, owner, a bin) starts the list over.
//! - One request of a kind is on its way at a time; a busy server (`429`) is asked again after a
//!   backoff, a failure after a pause.

use std::collections::BTreeSet;
use std::fmt::Write as _;

pub mod tilelayer;
pub mod view;
pub mod wire;

pub use wire::{Answer, Ask, Reply};

use crate::kit::analysis::AnalysisState;
use crate::slot::Slot;
use crate::timing::wire::StateWire;
use wire::{CheckOut, Filter, Hit, Marker, Row, Scope};

/// The shortest time between two polls of a running check.
pub const POLL_SECS: f64 = 1.0;
/// The wait after a busy answer, doubling to four times this.
pub const BUSY_SECS: f64 = 1.0;
/// The wait after a failure.
pub const FAIL_SECS: f64 = 3.0;

/// The picked marker.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pick {
    /// The marker number.
    pub id: u32,
    /// Its place in the list (1 for the first), once known.
    pub index: Option<u64>,
    /// The marker in full, once it came.
    pub marker: Option<Marker>,
    /// What the canvas or the list knew of it at once: the rule, the layer and the rectangle.
    pub row: Option<Row>,
}

/// What the markers in view were asked for and what came back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InView {
    /// The box asked for.
    pub within: [i32; 4],
    /// The rule kinds it was asked for (none: all).
    pub rules: Vec<String>,
    /// The markers in it.
    pub count: u64,
    /// A page of them, in the order of a box (by bin, then by marker).
    pub ids: Vec<u32>,
    /// The cursors of the pages from the first to the one held (`None` for the first).
    pub cursors: Vec<Option<u32>>,
    /// Another page follows.
    pub more: bool,
    /// A step waits for its page: pick the first (`1`) or the last (`-1`) marker of it.
    pub pending: Option<i32>,
}

/// The model of the DRC panel.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of the panel and the layer"
)]
pub struct Drc {
    cid: String,
    /// The scope the panel shows.
    pub scope: Scope,
    /// The scope the user picked last.
    picked: Option<Scope>,
    /// The scope to show is chosen (see [`Drc::settle`]).
    settled: bool,
    states: [Option<(StateWire, f64)>; 3],
    /// The counts of the check of the scope, with the build they are of.
    pub check: Option<(u64, CheckOut)>,
    /// The filters of the list.
    pub filter: Filter,
    /// The text of the owner filter field.
    pub owner_text: String,
    /// The name of the owner of the filter.
    pub owner_name: Option<String>,
    /// The owners offered for the text, and the text they are for.
    pub hits: (String, Vec<Hit>),
    /// The page on screen: its rows and the cursor of the next.
    pub page: Option<(Vec<Row>, Option<String>)>,
    page_key: Option<(u64, Filter, Option<String>)>,
    /// The cursors of the pages from the first to the one on screen (`None` for the first).
    pub cursors: Vec<Option<String>>,
    /// The number of markers of the filter.
    pub count: Option<u64>,
    count_key: Option<(u64, Filter)>,
    /// The picked marker.
    pub pick: Option<Pick>,
    /// The number of the selection of the marker (`crate::slot::next_selection`), 0 for none.
    pub selected_at: u64,
    /// The box of the canvas while the markers are drawn one by one; none at far zoom.
    pub view: Option<[i32; 4]>,
    /// The markers in view.
    pub in_view: Option<InView>,
    /// The rule kinds (short names) whose markers are off on the canvas.
    pub hidden: BTreeSet<String>,
    /// The marker layer is on.
    pub layer_on: bool,
    /// The bin whose card is shown: its box in DBU and its counts.
    pub card: Option<([i32; 4], sc_tiles::drc::Bin)>,
    /// The pointer is on the card of the bin.
    pub card_hovered: bool,
    zoom: Option<[i32; 4]>,
    raise: bool,
    want_run: bool,
    want_cancel: bool,
    s_state: Slot,
    s_check: Slot,
    s_page: Slot,
    s_count: Slot,
    s_pick: Slot,
    s_index: Slot,
    s_view: Slot,
    s_hits: Slot,
    s_run: Slot,
    s_probe: [Slot; 3],
    last_touch: f64,
    /// The last failure.
    pub error: Option<String>,
}

impl Drc {
    /// A model for the content id `cid`.
    #[must_use]
    pub fn new(cid: &str) -> Self {
        Self {
            cid: cid.to_owned(),
            scope: Scope::Routed,
            picked: None,
            settled: false,
            states: [None, None, None],
            check: None,
            filter: Filter::default(),
            owner_text: String::new(),
            owner_name: None,
            hits: (String::new(), Vec::new()),
            page: None,
            page_key: None,
            cursors: vec![None],
            count: None,
            count_key: None,
            pick: None,
            selected_at: 0,
            view: None,
            in_view: None,
            hidden: BTreeSet::new(),
            layer_on: true,
            card: None,
            card_hovered: false,
            zoom: None,
            raise: false,
            want_run: false,
            want_cancel: false,
            s_state: Slot::default(),
            s_check: Slot::default(),
            s_page: Slot::default(),
            s_count: Slot::default(),
            s_pick: Slot::default(),
            s_index: Slot::default(),
            s_view: Slot::default(),
            s_hits: Slot::default(),
            s_run: Slot::default(),
            s_probe: [Slot::default(); 3],
            last_touch: f64::NEG_INFINITY,
            error: None,
        }
    }

    /// Starts over for a new content id: what was loaded belongs to the old one. The scope the
    /// user picked and the switches stay; the scope to show is chosen again.
    pub fn sync_cid(&mut self, cid: &str) {
        if self.cid == cid {
            return;
        }
        let mut fresh = Drc::new(cid);
        fresh.scope = self.scope;
        fresh.picked = self.picked;
        fresh.hidden = std::mem::take(&mut self.hidden);
        fresh.layer_on = self.layer_on;
        fresh.last_touch = self.last_touch;
        *self = fresh;
    }

    /// The panel was drawn at `now`.
    pub fn touch(&mut self, now: f64) {
        self.last_touch = now;
    }

    /// The state of the job of the scope on screen.
    #[must_use]
    pub fn state(&self) -> Option<&StateWire> {
        self.states[self.scope.index()].as_ref().map(|s| &s.0)
    }

    /// The build of a ready check of the scope on screen.
    #[must_use]
    pub fn build(&self) -> Option<u64> {
        self.state()
            .filter(|s| s.state == "ready")
            .and_then(|s| s.build)
    }

    /// Sets the state of the job of `scope` as of `now` (the answer of a poll; tests).
    #[cfg(test)]
    pub fn set_state(&mut self, scope: Scope, s: StateWire, now: f64) {
        self.states[scope.index()] = Some((s, now));
    }

    /// The state for the chips.
    #[must_use]
    pub fn analysis(&self, now: f64) -> AnalysisState {
        self.states[self.scope.index()]
            .as_ref()
            .map_or(AnalysisState::NotRun, |(s, at)| s.analysis(now - at))
    }

    /// The text of the header after the chip: `scope all · 1 284 markers · 41.8 s`.
    #[must_use]
    pub fn info(&self) -> Option<String> {
        let s = self.state().filter(|s| s.state == "ready")?;
        let n = self.check.as_ref().map(|c| c.1.violations).or(s.markers)?;
        let secs = s
            .build_secs
            .map_or_else(String::new, |t| format!(" · {t:.1} s"));
        Some(format!(
            "scope {} · {} markers{secs}",
            self.scope.name(),
            crate::kit::axis::group(n)
        ))
    }

    /// Shows the check of `scope`, the user's pick.
    pub fn set_scope(&mut self, scope: Scope) {
        self.picked = Some(scope);
        self.settled = true;
        if self.scope == scope {
            return;
        }
        self.scope = scope;
        self.clear_check();
        self.s_state = Slot::default();
    }

    /// The Run DRC button: starts the check of the scope, or a new run of it.
    pub fn run(&mut self) {
        self.want_run = true;
    }

    /// Cancels a running check.
    pub fn cancel(&mut self) {
        self.want_cancel = true;
    }

    /// The check is running.
    #[must_use]
    pub fn running(&self) -> bool {
        self.state().is_some_and(|s| s.state == "running")
    }

    fn clear_check(&mut self) {
        self.check = None;
        self.page = None;
        self.page_key = None;
        self.cursors = vec![None];
        self.count = None;
        self.count_key = None;
        self.pick = None;
        self.in_view = None;
        self.s_check = Slot::default();
        self.s_page = Slot::default();
        self.s_count = Slot::default();
        self.s_pick = Slot::default();
        self.s_index = Slot::default();
        self.s_view = Slot::default();
    }

    /// Sets the filters of the list; the list starts over at its first page.
    pub fn set_filter(&mut self, filter: Filter) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.cursors = vec![None];
        self.page = None;
        self.count = None;
        if let Some(p) = &mut self.pick {
            p.index = None;
        }
    }

    /// The rule filter: a click on a row of By rule; the same row again, or `None`, takes it off.
    pub fn filter_rule(&mut self, rule: Option<&str>) {
        let mut f = self.filter.clone();
        f.rule = rule
            .filter(|r| f.rule.as_deref() != Some(*r))
            .map(str::to_owned);
        self.set_filter(f);
    }

    /// The layer filter, likewise.
    pub fn filter_layer(&mut self, layer: Option<&str>) {
        let mut f = self.filter.clone();
        f.layer = layer
            .filter(|l| f.layer.as_deref() != Some(*l))
            .map(str::to_owned);
        self.set_filter(f);
    }

    /// The owner filter: a net or an instance picked from the offers.
    pub fn filter_owner(&mut self, hit: Option<&Hit>) {
        let mut f = self.filter.clone();
        f.owner = hit.map(|h| h.reference.clone());
        self.owner_name = hit.map(|h| h.name.clone());
        if hit.is_some() {
            self.owner_text.clear();
            self.hits = (String::new(), Vec::new());
        }
        self.set_filter(f);
    }

    /// The box filter: the markers of a bin.
    pub fn filter_within(&mut self, within: Option<[i32; 4]>) {
        let mut f = self.filter.clone();
        f.within = within;
        self.set_filter(f);
    }

    /// The next page.
    pub fn next_page(&mut self) {
        if let Some((_, Some(next))) = &self.page {
            self.cursors.push(Some(next.clone()));
        }
    }

    /// The page before.
    pub fn prev_page(&mut self) {
        if self.cursors.len() > 1 {
            self.cursors.pop();
        }
    }

    /// The place in the list of the first row of the page on screen, from 1.
    #[must_use]
    pub fn first_index(&self) -> u64 {
        (self.cursors.len() as u64 - 1) * u64::from(wire::PAGE) + 1
    }

    /// Picks marker `id` (from the list, the canvas or the HUD); `row` is what is known of it.
    pub fn pick(&mut self, id: u32, row: Option<Row>, index: Option<u64>) {
        self.selected_at = crate::slot::next_selection();
        if self.pick.as_ref().is_some_and(|p| p.id == id) {
            if let Some(p) = &mut self.pick {
                p.index = p.index.or(index);
                p.row = p.row.take().or(row);
            }
            return;
        }
        self.pick = Some(Pick {
            id,
            index,
            marker: None,
            row,
        });
        self.s_pick = Slot::default();
        self.s_index = Slot::default();
    }

    /// Picks nothing.
    pub fn unpick(&mut self) {
        self.pick = None;
        self.selected_at = 0;
    }

    /// Steps to the next (`+1`) or the previous (`-1`) marker in view.
    ///
    /// The markers in view are paged in a stable order (by bin, then by marker); a step past the
    /// end of a page asks for the next page (Next after the last marker goes back to the first),
    /// and a step before the first asks for the page before (Previous at the very first marker
    /// stays). The step is done when the page arrives.
    pub fn step(&mut self, by: i32) {
        let pick = self.pick.as_ref().map(|p| p.id);
        let Some(v) = &mut self.in_view else { return };
        if v.ids.is_empty() || v.pending.is_some() {
            return;
        }
        let at = pick.and_then(|p| v.ids.iter().position(|i| *i == p));
        let n = v.ids.len();
        let id = match (at, by >= 0) {
            (None, true) => Some(v.ids[0]),
            (None, false) => Some(v.ids[n - 1]),
            (Some(i), true) if i + 1 < n => Some(v.ids[i + 1]),
            (Some(i), false) if i > 0 => Some(v.ids[i - 1]),
            (Some(_), true) => {
                if v.more {
                    v.cursors.push(v.ids.last().copied());
                } else {
                    v.cursors = vec![None];
                }
                v.pending = Some(1);
                None
            }
            (Some(_), false) => {
                if v.cursors.len() > 1 {
                    v.cursors.pop();
                    v.pending = Some(-1);
                }
                None
            }
        };
        if let Some(id) = id {
            self.pick(id, None, None);
        }
    }

    /// The rule kinds the canvas draws, by short name; empty when all of them are on.
    #[must_use]
    pub fn shown_rules(&self) -> Vec<String> {
        if self.hidden.is_empty() {
            return Vec::new();
        }
        self.check.as_ref().map_or_else(Vec::new, |c| {
            c.1.rules
                .iter()
                .filter(|r| !self.hidden.contains(&r.rule))
                .map(|r| r.rule.clone())
                .collect()
        })
    }

    /// Whether a marker is in the list of the filters on screen: its place in the list is then
    /// asked for, and the Properties say "k of N".
    #[must_use]
    pub fn in_filter(&self, m: &Marker) -> bool {
        let f = &self.filter;
        f.rule.as_ref().is_none_or(|r| *r == m.rule)
            && f.layer.as_ref().is_none_or(|l| *l == m.layer)
            && f.owner
                .as_ref()
                .is_none_or(|o| m.owners.iter().any(|x| x.reference.as_ref() == Some(o)))
            && f.within.is_none_or(|b| {
                let cx = (i64::from(m.rect[0]) + i64::from(m.rect[2])).div_euclid(2);
                let cy = (i64::from(m.rect[1]) + i64::from(m.rect[3])).div_euclid(2);
                cx >= i64::from(b[0])
                    && cx < i64::from(b[2])
                    && cy >= i64::from(b[1])
                    && cy < i64::from(b[3])
            })
    }

    /// The number of markers in view, once it is known for the box on screen and the rule kinds
    /// shown (none while the answer for them is on its way).
    #[must_use]
    pub fn in_view_count(&self) -> Option<u64> {
        let v = self.in_view.as_ref()?;
        (Some(v.within) == self.view && v.rules == self.shown_rules()).then_some(v.count)
    }

    /// The box on screen (or the rule kinds shown) changed since the markers in view were asked.
    fn view_unasked(&self) -> bool {
        self.layer_on
            && self.build().is_some()
            && self.view.is_some_and(|b| {
                self.in_view
                    .as_ref()
                    .is_none_or(|v| v.within != b || v.rules != self.shown_rules())
            })
    }

    /// Asks the shell to zoom the canvas to the picked marker, once.
    pub fn zoom_to_pick(&mut self) {
        let r = self.pick.as_ref().and_then(|p| {
            p.marker
                .as_ref()
                .map(|m| m.rect)
                .or_else(|| p.row.as_ref().map(|r| r.rect))
        });
        if let Some(r) = r {
            self.zoom = Some(r);
        }
    }

    /// Asks the shell to zoom to a box, once.
    pub fn zoom_to(&mut self, r: [i32; 4]) {
        self.zoom = Some(r);
    }

    /// The box the canvas should zoom to, once.
    pub fn take_zoom(&mut self) -> Option<[i32; 4]> {
        self.zoom.take()
    }

    /// Asks the shell to show the panel (a bin was clicked on the canvas), once.
    pub fn want_raise(&mut self) {
        self.raise = true;
    }

    /// Whether the shell should show the panel, once.
    pub fn take_raise(&mut self) -> bool {
        std::mem::take(&mut self.raise)
    }

    /// Chooses the scope to show once the states it depends on are known: the user's pick if its
    /// job is ready or running, else the first ready scope in the order of the control, else the
    /// first running one, else Routed.
    fn settle(&mut self) {
        let kind = |s: Scope| self.states[s.index()].as_ref().map(|x| x.0.state.as_str());
        let has_job = |s: Scope| matches!(kind(s), Some("ready" | "running"));
        let choice = if let Some(p) = self.picked.filter(|p| has_job(*p)) {
            p
        } else if Scope::ALL.iter().any(|s| kind(*s).is_none()) {
            return;
        } else {
            let first = |k: &str| Scope::ALL.into_iter().find(|s| kind(*s) == Some(k));
            first("ready")
                .or_else(|| first("running"))
                .unwrap_or(Scope::Routed)
        };
        self.settled = true;
        if choice != self.scope {
            self.scope = choice;
            self.clear_check();
            self.s_state = Slot::default();
        }
    }

    /// A frame is needed soon: a request waits for its time.
    #[must_use]
    pub fn needs_wake(&self, now: f64) -> bool {
        self.running()
            || !self.settled
            || (self.view_unasked() && !self.s_view.inflight)
            || [
                self.s_state,
                self.s_check,
                self.s_page,
                self.s_count,
                self.s_pick,
                self.s_index,
                self.s_view,
                self.s_hits,
            ]
            .iter()
            .any(|s| s.waiting(now))
    }

    /// What to ask for at `now`. Call once a frame; it marks what it returns as on its way.
    #[allow(
        clippy::too_many_lines,
        reason = "one block per kind of request, in order"
    )]
    pub fn tick(&mut self, now: f64) -> Vec<Ask> {
        let mut asks = Vec::new();
        let cid = self.cid.clone();
        // On open: the state of every scope, then the scope to show.
        if !self.settled {
            for s in Scope::ALL {
                let slot = &mut self.s_probe[s.index()];
                if self.states[s.index()].is_none() && slot.ready(now) {
                    slot.inflight = true;
                    asks.push(Ask::State {
                        cid: cid.clone(),
                        scope: s,
                    });
                }
            }
            self.settle();
        }
        let settled = self.settled;
        let scope = self.scope;
        if settled && self.want_run && self.s_run.ready(now) {
            self.want_run = false;
            self.s_run.inflight = true;
            // A check that has not run starts with the command, a failed or cancelled one runs
            // again; a ready one is the answer of the view and shows (its counts are asked below).
            match self.state().map(|s| s.state.as_str()) {
                None | Some("not_run") => asks.push(Ask::Check {
                    cid: cid.clone(),
                    scope,
                }),
                Some("failed") => asks.push(Ask::Rerun {
                    cid: cid.clone(),
                    scope,
                }),
                _ => self.s_run.inflight = false,
            }
        }
        if settled && self.want_cancel {
            self.want_cancel = false;
            asks.push(Ask::Cancel {
                cid: cid.clone(),
                scope,
            });
        }
        // The state: once, and then while it runs.
        let poll = match self.state() {
            None => true,
            Some(s) => s.state == "running",
        };
        if settled && poll && self.s_state.ready(now) {
            self.s_state.inflight = true;
            asks.push(Ask::State {
                cid: cid.clone(),
                scope,
            });
        }
        let text = self.owner_text.trim().to_owned();
        if !text.is_empty() && self.hits.0 != text && self.s_hits.ready(now) {
            self.s_hits.inflight = true;
            asks.push(Ask::Suggest {
                cid: cid.clone(),
                text,
            });
        }
        let Some(build) = self.build().filter(|_| settled) else {
            return asks;
        };
        if self.check.as_ref().is_none_or(|c| c.0 != build) && self.s_check.ready(now) {
            self.s_check.inflight = true;
            asks.push(Ask::Check {
                cid: cid.clone(),
                scope,
            });
        }
        let cursor = self.cursors.last().cloned().flatten();
        let key = (build, self.filter.clone(), cursor.clone());
        if self.page_key.as_ref() != Some(&key) && self.s_page.ready(now) {
            self.s_page.inflight = true;
            asks.push(Ask::Page {
                cid: cid.clone(),
                scope,
                build,
                filter: self.filter.clone(),
                after: cursor,
            });
        }
        let ckey = (build, self.filter.clone());
        if self.count_key.as_ref() != Some(&ckey) && self.s_count.ready(now) {
            self.s_count.inflight = true;
            asks.push(Ask::Count {
                cid: cid.clone(),
                scope,
                build,
                filter: self.filter.clone(),
                after: None,
            });
        }
        if let Some(p) = &self.pick {
            if p.marker.is_none() && self.s_pick.ready(now) {
                self.s_pick.inflight = true;
                asks.push(Ask::Object {
                    cid: cid.clone(),
                    scope,
                    build,
                    id: p.id,
                });
            }
            // The place only of a marker of the list on screen.
            if p.index.is_none()
                && self.count.is_some()
                && p.marker.as_ref().is_some_and(|m| self.in_filter(m))
                && self.s_index.ready(now)
            {
                self.s_index.inflight = true;
                asks.push(Ask::Count {
                    cid: cid.clone(),
                    scope,
                    build,
                    filter: self.filter.clone(),
                    after: Some(format!("marker:{}/{}", scope.name(), p.id)),
                });
            }
        }
        let rules = self.shown_rules();
        if let Some(v) = self.view
            && self.layer_on
            && self.s_view.ready(now)
        {
            let fresh = self
                .in_view
                .as_ref()
                .is_none_or(|i| i.within != v || i.rules != rules);
            let pending = self
                .in_view
                .as_ref()
                .and_then(|i| i.pending.map(|_| i.cursors.last().copied().flatten()));
            if fresh || pending.is_some() {
                self.s_view.inflight = true;
                asks.push(Ask::InView {
                    cid,
                    scope,
                    build,
                    within: v,
                    rules,
                    after: if fresh { None } else { pending.flatten() },
                });
            }
        }
        asks
    }

    /// Takes an answer at `now`. `active` is the content id on screen: an answer of another
    /// content id, scope or build is dropped.
    #[allow(clippy::too_many_lines, reason = "one arm per kind of answer")]
    pub fn apply(&mut self, now: f64, active: &str, ans: Answer) {
        let Answer { ask, reply } = ans;
        if ask.cid() != self.cid || ask.cid() != active {
            return;
        }
        let slot = match &ask {
            Ask::State { scope, .. } if self.s_probe[scope.index()].inflight => {
                &mut self.s_probe[scope.index()]
            }
            Ask::State { .. } | Ask::Cancel { .. } => &mut self.s_state,
            Ask::Rerun { .. } => &mut self.s_run,
            Ask::Check { .. } => {
                // The button's request is the command too: either slot is done.
                self.s_run.ok();
                &mut self.s_check
            }
            Ask::Page { .. } => &mut self.s_page,
            Ask::Count { after: Some(_), .. } => &mut self.s_index,
            Ask::Count { .. } => &mut self.s_count,
            Ask::InView { .. } => &mut self.s_view,
            Ask::Object { .. } => &mut self.s_pick,
            Ask::Suggest { .. } => &mut self.s_hits,
        };
        match &reply {
            Reply::Busy => {
                slot.fail(now, BUSY_SECS, BUSY_SECS * 4.0);
                return;
            }
            Reply::Down(m) | Reply::Failed(m) => {
                slot.fail(now, FAIL_SECS, FAIL_SECS * 3.0);
                self.error = Some(m.clone());
                return;
            }
            Reply::Pending(_) => slot.later(now, POLL_SECS),
            Reply::State(_) => {
                // A running check is polled again after a while; any other state is final.
                slot.later(now, POLL_SECS);
            }
            _ => slot.ok(),
        }
        let scope_of = |a: &Ask| match a {
            Ask::State { scope, .. }
            | Ask::Check { scope, .. }
            | Ask::Rerun { scope, .. }
            | Ask::Cancel { scope, .. }
            | Ask::Page { scope, .. }
            | Ask::Count { scope, .. }
            | Ask::InView { scope, .. }
            | Ask::Object { scope, .. } => Some(*scope),
            Ask::Suggest { .. } => None,
        };
        // A state is kept for its scope, whichever is on screen.
        match (&ask, &reply) {
            (_, Reply::State(s) | Reply::Pending(s)) if !s.state.is_empty() => {
                if let Some(sc) = scope_of(&ask) {
                    let was = self.states[sc.index()].as_ref().and_then(|x| x.0.build);
                    self.states[sc.index()] = Some((s.clone(), now));
                    if sc == self.scope && s.build != was && s.build.is_some() {
                        self.clear_check();
                    }
                }
                return;
            }
            _ => {}
        }
        if scope_of(&ask).is_some_and(|s| s != self.scope) {
            return;
        }
        let build = self.build();
        let of_build = |b: u64| Some(b) == build;
        self.error = None;
        match (ask, reply) {
            (Ask::Check { .. }, Reply::Check(c)) => {
                if let Some(b) = build {
                    self.check = Some((b, c));
                }
            }
            (
                Ask::Page {
                    build: b,
                    filter,
                    after,
                    ..
                },
                Reply::Page(rows, next),
            ) if of_build(b) => {
                if filter == self.filter && after == self.cursors.last().cloned().flatten() {
                    self.page = Some((rows, next));
                    self.page_key = Some((b, filter, after));
                }
            }
            (
                Ask::Count {
                    build: b,
                    filter,
                    after: None,
                    ..
                },
                Reply::Count(n),
            ) if of_build(b) => {
                if filter == self.filter {
                    self.count = Some(n);
                    self.count_key = Some((b, filter));
                }
            }
            (
                Ask::Count {
                    build: b,
                    filter,
                    after: Some(a),
                    ..
                },
                Reply::Count(n),
            ) if of_build(b) => {
                // The place of the marker: those of the filter less those after it.
                if let (Some(total), Some(p)) = (self.count, &mut self.pick)
                    && filter == self.filter
                    && a.ends_with(&format!("/{}", p.id))
                {
                    p.index = Some(total.saturating_sub(n));
                }
            }
            (
                Ask::InView {
                    build: b,
                    within,
                    rules,
                    after,
                    ..
                },
                Reply::InView(count, ids, more),
            ) if of_build(b) => {
                let step = match (&mut self.in_view, count) {
                    // A first page: the count and the page start over; a step that wrapped to
                    // the first page is done on it.
                    (old, Some(n)) => {
                        let wrapped = old
                            .as_ref()
                            .filter(|v| v.within == within && v.rules == rules)
                            .and_then(|v| v.pending);
                        *old = Some(InView {
                            within,
                            rules,
                            count: n,
                            ids,
                            cursors: vec![None],
                            more,
                            pending: None,
                        });
                        wrapped
                    }
                    (Some(v), None) if v.within == within && v.rules == rules => {
                        v.ids = ids;
                        v.more = more;
                        let _ = after;
                        v.pending.take()
                    }
                    _ => None,
                };
                let pick = self.in_view.as_ref().and_then(|v| match step {
                    Some(1) => v.ids.first().copied(),
                    Some(_) => v.ids.last().copied(),
                    None => None,
                });
                if let Some(id) = pick {
                    self.pick(id, None, None);
                }
            }
            (Ask::Object { build: b, id, .. }, Reply::Object(m)) if of_build(b) => {
                if let Some(p) = self.pick.as_mut().filter(|p| p.id == id) {
                    p.marker = Some(*m);
                }
            }
            (Ask::Suggest { text, .. }, Reply::Hits(h)) => {
                self.hits = (text, h);
            }
            _ => {}
        }
    }

    /// The marker of the picked one as the canvas label says it: `MetalSpacing · met2 · 0.118 <
    /// 0.140`, the values in µm (µm² for an area) at `dbu` per µm.
    #[must_use]
    pub fn label(&self, dbu: f64) -> Option<String> {
        let m = self.pick.as_ref()?.marker.as_ref()?;
        let mut t = format!("{} · {}", m.title, m.layer);
        if let Some((v, r)) = measured(m, dbu) {
            let _ = write!(t, " · {v} < {r}");
        }
        Some(t)
    }
}

/// The measured and the required value of a marker in µm (µm² for an area) with three decimals,
/// or none for a rule kind that compares no number.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "DBU to µm for display")]
pub fn measured(m: &Marker, dbu: f64) -> Option<(String, String)> {
    let dbu = dbu.max(1.0);
    let req = m.required? as f64;
    let (v, r) = match m.measure.as_deref()? {
        "area" => (m.value? as f64 / (dbu * dbu), req / (dbu * dbu)),
        "diagonal" => {
            let (dx, dy) = m.dxy?;
            ((dx as f64).hypot(dy as f64) / dbu, req / dbu)
        }
        _ => (m.value? as f64 / dbu, req / dbu),
    };
    Some((format!("{v:.3}"), format!("{r:.3}")))
}

/// The word of a measure for the Properties row: `Spacing`, `Width` or `Area`.
#[must_use]
pub fn measure_word(m: &Marker) -> Option<&'static str> {
    Some(match m.measure.as_deref()? {
        "width" => "Width",
        "area" => "Area",
        _ => "Spacing",
    })
}

#[cfg(test)]
mod tests;
