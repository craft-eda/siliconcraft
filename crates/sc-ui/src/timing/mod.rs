//! The timing views over a served checkpoint: the state of the timer, the summary, the table of
//! the worst paths, one path in full and the slack histogram.
//!
//! `Timing` is the model of the three panels and of the path on the canvas. It decides what to
//! ask (`tick`), takes what came back (`apply`) and holds no connection: the asks leave through
//! the session threads, so nothing here waits for the network. Everything in it is pure and
//! tested without a window; the drawing is in `view`.
//!
//! - A reply of another content id is dropped; a reply for names or a check that are not the
//!   current ones is dropped too.
//! - The state is polled while the timer runs, no faster than once a second (slower after a
//!   failed poll, never slower than five seconds). The build starts when a timing panel is shown
//!   and the state is `not_run`; a cancel stops it until the user starts it again.
//! - A `429` is asked again after a backoff of one second, doubling to four.
//! - Rows come in pages of 100: a request for more asks for the worst `n * 100` again, because
//!   the route has no cursor.

use std::fmt::Write as _;

pub mod path;
pub mod view;
pub mod wire;

use sc_craft_adapter::docking::Panel;

pub use wire::{
    Answer, Ask, Check, CheckSummary, Histogram, PathFilter, PathFull, PathRow, Reply, StateWire,
    Summary, serve,
};

use crate::kit::analysis::AnalysisState;

/// The rows of one page of the paths table.
pub const PAGE: usize = 100;
/// The most rows the route gives.
pub const MAX_ROWS: usize = 1000;
/// The shortest time between two polls of a running timer.
pub const POLL_SECS: f64 = 1.0;
/// The longest time between two polls after failures.
pub const POLL_MAX_SECS: f64 = 5.0;
/// The first wait after a `429`; it doubles to four times this.
pub const BUSY_SECS: f64 = 1.0;
/// The wait after a request that could not reach the server.
pub const DOWN_SECS: f64 = 2.0;
/// A panel that drew within this many seconds is on screen.
pub const VISIBLE_SECS: f64 = 1.5;

/// One kind of request: at most one is on its way, and the next waits for a time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Slot {
    inflight: bool,
    not_before: f64,
    /// Failures in a row, for the wait.
    streak: u32,
}

impl Slot {
    fn ready(&self, now: f64) -> bool {
        !self.inflight && now >= self.not_before
    }

    fn sent(&mut self) {
        self.inflight = true;
    }

    fn ok(&mut self, now: f64, wait: f64) {
        self.inflight = false;
        self.streak = 0;
        self.not_before = now + wait;
    }

    fn fail(&mut self, now: f64, base: f64, max: f64) {
        self.inflight = false;
        self.streak = self.streak.saturating_add(1);
        let wait = base * f64::from(1_u32 << (self.streak - 1).min(3));
        self.not_before = now + wait.min(max);
    }
}

/// The rows a table was asked for: the check and the names.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ListKey {
    check: Check,
    filter: PathFilter,
}

/// The slack range of a histogram bin, in ps, and where its endpoints lie in the worst-first
/// order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinWindow {
    /// The lower edge (included).
    pub lo: f64,
    /// The upper edge (excluded).
    pub hi: f64,
    /// The endpoints in the bin.
    pub count: u64,
    /// The endpoints with a worse slack than the bin.
    pub start: u64,
}

/// The window of `bin`, or none when the bin does not exist.
#[must_use]
pub fn bin_window(h: &Histogram, bin: usize) -> Option<BinWindow> {
    let count = *h.counts.get(bin)?;
    #[allow(clippy::cast_precision_loss, reason = "a bin number is small")]
    let lo = h.first + bin as f64 * h.width;
    Some(BinWindow {
        lo,
        hi: lo + h.width,
        count,
        start: h.counts[..bin].iter().sum(),
    })
}

/// How many rows to ask for to reach a bin: the endpoints before it and in it, in whole pages;
/// all the route gives when names narrow the list (the position in the order is not the one of
/// the histogram then).
#[must_use]
pub fn bin_rows(w: &BinWindow, names: usize) -> usize {
    if names > 0 {
        return MAX_ROWS;
    }
    let end = usize::try_from(w.start.saturating_add(w.count)).unwrap_or(MAX_ROWS);
    end.div_ceil(PAGE).max(1).saturating_mul(PAGE).min(MAX_ROWS)
}

/// The edges of a bin as text in ns: `-0.50 to -0.25`.
#[must_use]
pub fn bin_label(w: &BinWindow) -> String {
    let one = |ps: f64| {
        let t = format!("{:.2}", ps / 1000.0);
        if t == "-0.00" { "0.00".to_owned() } else { t }
    };
    format!("{} to {}", one(w.lo), one(w.hi))
}

/// What the table says about its rows under a filter by bin.
#[must_use]
pub fn bin_note(w: &BinWindow, shown: usize, loaded: usize) -> String {
    if usize::try_from(w.start).is_ok_and(|s| s >= MAX_ROWS) {
        return format!(
            "The bin starts after the {} worst paths the server gives",
            path::group(MAX_ROWS as u64)
        );
    }
    if (shown as u64) < w.count {
        return format!(
            "{} of {} endpoints (the worst {} paths are loaded)",
            path::group(shown as u64),
            path::group(w.count),
            path::group(loaded as u64)
        );
    }
    format!("{} endpoints", path::group(w.count))
}

/// What the table says about its rows: how many, and what a search by `from` walked.
#[must_use]
pub fn list_note(rows: usize, more: bool, scanned: Option<usize>, truncated: bool) -> String {
    let mut s = format!(
        "{} path{}{}",
        path::group(rows as u64),
        if rows == 1 { "" } else { "s" },
        if more { " so far" } else { "" }
    );
    if let Some(n) = scanned {
        let _ = write!(s, ", scanned {} paths", path::group(n as u64));
        if truncated {
            s.push_str(" (limit reached, a match may be missing)");
        }
    }
    s
}

/// The model of the timing panels.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent view switches and the state of the build"
)]
pub struct Timing {
    cid: String,
    /// The last state the server gave.
    pub state: Option<StateWire>,
    state_at: f64,
    s_state: Slot,
    s_summary: Slot,
    s_list: Slot,
    s_path: Slot,
    s_ctl: Slot,
    /// The summary of the timer.
    pub summary: Option<Summary>,
    /// The check the views show.
    pub check: Check,
    /// The names the table is filtered by.
    pub filter: PathFilter,
    /// The text of the name fields (applied on Enter).
    pub edit: PathFilter,
    /// The loaded rows, worst first.
    pub rows: Vec<PathRow>,
    rows_key: Option<ListKey>,
    rows_count: usize,
    /// The rows to ask for, from the pages the user opened.
    pages: usize,
    /// More rows exist than are loaded.
    pub more: bool,
    /// With `from`: the paths the server walked.
    pub scanned: Option<usize>,
    /// The scan limit ended the search.
    pub truncated: bool,
    /// The histogram bin the table is filtered by.
    pub bin: Option<usize>,
    /// The scale of the count axis of the histogram.
    pub scale: crate::kit::chart::Scale,
    /// The `id` of the selected row.
    pub sel_id: Option<usize>,
    /// The selected path in full.
    pub path: Option<PathFull>,
    path_key: Option<(ListKey, usize)>,
    /// The selected point of the path (index in `points`).
    pub point: Option<usize>,
    /// The path is drawn on the canvas.
    pub show: bool,
    /// A click on the canvas picks the nearest point of the path.
    pub pick: bool,
    /// Which sections of the inspector are folded and whether the middle is open.
    pub layout: path::Layout,
    /// The user cancelled: no build starts until the user asks.
    hold: bool,
    list_error: Option<(ListKey, usize, String)>,
    path_error: Option<(ListKey, usize, String)>,
    /// The last failure of the summary or of the link.
    pub error: Option<String>,
    last_touch: f64,
    raise: Option<Panel>,
}

impl Timing {
    /// A model for the content id `cid`.
    #[must_use]
    pub fn new(cid: &str) -> Self {
        Self {
            cid: cid.to_owned(),
            state: None,
            state_at: 0.0,
            s_state: Slot::default(),
            s_summary: Slot::default(),
            s_list: Slot::default(),
            s_path: Slot::default(),
            s_ctl: Slot::default(),
            summary: None,
            check: Check::Setup,
            filter: PathFilter::default(),
            edit: PathFilter::default(),
            rows: Vec::new(),
            rows_key: None,
            rows_count: 0,
            pages: 1,
            more: false,
            scanned: None,
            truncated: false,
            bin: None,
            scale: crate::kit::chart::Scale::Linear,
            sel_id: None,
            path: None,
            path_key: None,
            point: None,
            show: true,
            pick: false,
            layout: path::Layout::default(),
            hold: false,
            list_error: None,
            path_error: None,
            error: None,
            last_touch: f64::NEG_INFINITY,
            raise: None,
        }
    }

    /// Starts over for a new content id: the timer, the rows and the path belong to the old
    /// one. The check, the names and the switches stay.
    pub fn sync_cid(&mut self, cid: &str) {
        if self.cid == cid {
            return;
        }
        let mut fresh = Timing::new(cid);
        fresh.check = self.check;
        fresh.filter = self.filter.clone();
        fresh.edit = self.edit.clone();
        fresh.show = self.show;
        fresh.pick = self.pick;
        fresh.scale = self.scale;
        fresh.last_touch = self.last_touch;
        *self = fresh;
    }

    /// A timing panel was drawn at `now`.
    pub fn touch(&mut self, now: f64) {
        self.last_touch = now;
    }

    /// A timing panel is on screen.
    #[must_use]
    pub fn visible(&self, now: f64) -> bool {
        now - self.last_touch <= VISIBLE_SECS
    }

    /// The panel the user asked to see (a click on a chip, on a row or on a bin), once.
    pub fn take_raise(&mut self) -> Option<Panel> {
        self.raise.take()
    }

    /// Asks the shell to show `panel`.
    pub fn raise(&mut self, panel: Panel) {
        self.raise = Some(panel);
    }

    /// The state of the analysis for the chip and the header.
    #[must_use]
    pub fn analysis(&self, now: f64) -> AnalysisState {
        self.state
            .as_ref()
            .map_or(AnalysisState::NotRun, |s| s.analysis(now - self.state_at))
    }

    /// The user cancelled and the timer is not started again yet.
    #[must_use]
    pub fn held(&self) -> bool {
        self.hold
    }

    /// The summary of the shown check.
    #[must_use]
    pub fn check_summary(&self) -> Option<&CheckSummary> {
        self.summary
            .as_ref()?
            .checks
            .iter()
            .find(|c| c.check == self.check.name())
    }

    /// The window of the selected bin.
    #[must_use]
    pub fn bin_window(&self) -> Option<BinWindow> {
        bin_window(&self.check_summary()?.histogram, self.bin?)
    }

    fn list_key(&self) -> ListKey {
        ListKey {
            check: self.check,
            filter: self.filter.clone(),
        }
    }

    /// The rows to ask for now.
    fn want_rows(&self) -> usize {
        match self.bin_window() {
            Some(w) => bin_rows(&w, self.filter.names()),
            None => (self.pages * PAGE).min(MAX_ROWS),
        }
    }

    /// The indices of the rows the table shows: all, or the ones in the bin.
    #[must_use]
    pub fn shown(&self) -> Vec<usize> {
        match self.bin_window() {
            Some(w) => (0..self.rows.len())
                .filter(|i| {
                    let s = self.rows[*i].slack;
                    s >= w.lo && s < w.hi
                })
                .collect(),
            None => (0..self.rows.len()).collect(),
        }
    }

    /// What to ask for at `now`. Call once a frame; it marks what it returns as on its way.
    pub fn tick(&mut self, now: f64) -> Vec<Ask> {
        let mut asks = Vec::new();
        let cid = self.cid.clone();
        let polling = self.state.as_ref().is_none_or(StateWire::is_running);
        if polling && self.s_state.ready(now) {
            self.s_state.sent();
            asks.push(Ask::State { cid: cid.clone() });
        }
        if !self.visible(now) {
            return asks;
        }
        let kind = self.state.as_ref().map(|s| s.state.as_str());
        let startable = (kind == Some("not_run") && !self.hold) || kind == Some("ready");
        if startable && self.summary.is_none() && self.s_summary.ready(now) {
            self.s_summary.sent();
            asks.push(Ask::Summary { cid: cid.clone() });
        }
        if self.summary.is_none() || kind != Some("ready") {
            return asks;
        }
        let key = self.list_key();
        let count = self.want_rows();
        let stale = self.rows_key.as_ref() != Some(&key) || self.rows_count < count;
        let failed = self
            .list_error
            .as_ref()
            .is_some_and(|(k, c, _)| *k == key && *c == count);
        if stale && !failed && self.s_list.ready(now) {
            self.s_list.sent();
            asks.push(Ask::Paths {
                cid: cid.clone(),
                check: key.check,
                filter: key.filter.clone(),
                count,
            });
        }
        if let (Some(n), Some(k)) = (self.sel_id, self.rows_key.clone()) {
            let wanted = (k.clone(), n);
            let failed = self
                .path_error
                .as_ref()
                .is_some_and(|(ek, en, _)| (ek, en) == (&wanted.0, &wanted.1));
            if self.path_key.as_ref() != Some(&wanted) && !failed && self.s_path.ready(now) {
                self.s_path.sent();
                asks.push(Ask::Path {
                    cid,
                    check: k.check,
                    filter: k.filter,
                    n,
                });
            }
        }
        asks
    }

    /// A frame is needed soon: the timer runs or a request waits for its time.
    #[must_use]
    pub fn needs_wake(&self, now: f64) -> bool {
        let waiting = |s: &Slot| !s.inflight && s.not_before > now;
        self.state.as_ref().is_some_and(StateWire::is_running)
            || (self.state.is_none() && waiting(&self.s_state))
            || [self.s_summary, self.s_list, self.s_path, self.s_ctl]
                .iter()
                .any(waiting)
    }

    /// Takes an answer at `now`. `active` is the content id on screen: an answer of any other
    /// content id is dropped, and so is one for names or a check that are not current.
    pub fn apply(&mut self, now: f64, active: &str, ans: Answer) {
        let Answer { ask, reply } = ans;
        if ask.cid() != self.cid || ask.cid() != active {
            return;
        }
        match ask {
            Ask::State { .. } => self.on_state(now, reply),
            Ask::Summary { .. } => self.on_summary(now, reply),
            Ask::Paths {
                check,
                filter,
                count,
                ..
            } => self.on_paths(now, ListKey { check, filter }, count, reply),
            Ask::Path {
                check, filter, n, ..
            } => self.on_path(now, ListKey { check, filter }, n, reply),
            Ask::Cancel { .. } | Ask::Rerun { .. } => self.on_control(now, &ask, reply),
        }
    }

    fn set_state(&mut self, now: f64, s: StateWire) {
        self.state = Some(s);
        self.state_at = now;
    }

    /// Common answers: the timer is not ready, the server is busy, gone or refused.
    /// Returns the reply when it is a result for the caller.
    fn common(&mut self, now: f64, which: u8, reply: Reply) -> Option<Reply> {
        let slot = match which {
            0 => &mut self.s_state,
            1 => &mut self.s_summary,
            2 => &mut self.s_list,
            3 => &mut self.s_path,
            _ => &mut self.s_ctl,
        };
        match reply {
            Reply::Pending(s) => {
                slot.ok(now, POLL_SECS);
                self.set_state(now, s);
                None
            }
            Reply::Busy => {
                slot.fail(now, BUSY_SECS, BUSY_SECS * 4.0);
                None
            }
            Reply::Down(m) => {
                slot.fail(now, DOWN_SECS, POLL_MAX_SECS);
                self.error = Some(m);
                None
            }
            Reply::Missing if which != 3 => {
                slot.ok(now, f64::INFINITY);
                self.set_state(now, StateWire::not_served());
                None
            }
            other => Some(other),
        }
    }

    fn on_state(&mut self, now: f64, reply: Reply) {
        match self.common(now, 0, reply) {
            Some(Reply::State(s)) => {
                self.error = None;
                self.s_state.ok(now, POLL_SECS);
                self.set_state(now, s);
            }
            Some(Reply::Failed(m)) => {
                self.s_state.fail(now, POLL_SECS, POLL_MAX_SECS);
                self.error = Some(m);
            }
            _ => {}
        }
    }

    fn on_summary(&mut self, now: f64, reply: Reply) {
        match self.common(now, 1, reply) {
            Some(Reply::Summary(s)) => {
                self.error = None;
                self.s_summary.ok(now, 0.0);
                self.summary = Some(s);
            }
            Some(Reply::Failed(m)) => {
                self.s_summary.ok(now, 30.0);
                self.error = Some(m);
            }
            _ => {}
        }
    }

    fn on_paths(&mut self, now: f64, key: ListKey, count: usize, reply: Reply) {
        let Some(reply) = self.common(now, 2, reply) else {
            return;
        };
        match reply {
            Reply::Paths(r) => {
                self.s_list.ok(now, 0.0);
                // Not the names or the check of the table now: nothing to show from it.
                if key != self.list_key() {
                    return;
                }
                self.more = r.paths.len() >= count && count < MAX_ROWS;
                self.rows = r.paths;
                self.rows_key = Some(key);
                self.rows_count = count;
                self.scanned = r.scanned;
                self.truncated = r.truncated;
                self.list_error = None;
            }
            Reply::Failed(m) => {
                self.s_list.ok(now, 0.0);
                self.list_error = Some((key, count, m));
            }
            _ => self.s_list.ok(now, 0.0),
        }
    }

    fn on_path(&mut self, now: f64, key: ListKey, n: usize, reply: Reply) {
        let Some(reply) = self.common(now, 3, reply) else {
            return;
        };
        self.s_path.ok(now, 0.0);
        let current = self.rows_key.as_ref() == Some(&key) && self.sel_id == Some(n);
        match reply {
            Reply::Path(p) if current => {
                if self.path.as_ref().is_none_or(|old| old.id != p.id) {
                    self.point = None;
                }
                self.path = Some(*p);
                self.path_key = Some((key, n));
                self.path_error = None;
            }
            Reply::Failed(m) => self.path_error = Some((key, n, m)),
            Reply::Missing => {
                self.path_error = Some((key, n, "there is no such path".to_owned()));
            }
            _ => {}
        }
    }

    fn on_control(&mut self, now: f64, ask: &Ask, reply: Reply) {
        let Some(reply) = self.common(now, 4, reply) else {
            return;
        };
        match reply {
            Reply::State(s) => {
                self.s_ctl.ok(now, 0.0);
                self.set_state(now, s);
                self.s_state.not_before = now + POLL_SECS;
                if matches!(ask, Ask::Rerun { .. }) {
                    self.clear_results();
                }
            }
            Reply::Failed(m) => {
                self.s_ctl.ok(now, 0.0);
                self.error = Some(m);
            }
            _ => self.s_ctl.ok(now, 0.0),
        }
    }

    fn clear_results(&mut self) {
        self.summary = None;
        self.rows.clear();
        self.rows_key = None;
        self.rows_count = 0;
        self.path = None;
        self.path_key = None;
        self.point = None;
        self.list_error = None;
        self.path_error = None;
        self.s_summary = Slot::default();
        self.s_list = Slot::default();
        self.s_path = Slot::default();
    }

    /// The request for a cancel, when one makes sense and none is on its way.
    pub fn cancel(&mut self) -> Option<Ask> {
        if self.s_ctl.inflight || !self.analysis(0.0).cancellable() {
            return None;
        }
        self.s_ctl.sent();
        self.hold = true;
        Some(Ask::Cancel {
            cid: self.cid.clone(),
        })
    }

    /// The request to start the timer again (after a failure or a cancel).
    pub fn rerun(&mut self) -> Option<Ask> {
        if self.s_ctl.inflight {
            return None;
        }
        self.s_ctl.sent();
        self.hold = false;
        Some(Ask::Rerun {
            cid: self.cid.clone(),
        })
    }

    /// Shows `check`; the rows, the selection and the bin belong to the old one.
    pub fn set_check(&mut self, check: Check) {
        if self.check != check {
            self.check = check;
            self.reset_list();
            self.bin = None;
        }
    }

    /// Takes the text of the name fields as the filter (empty names are not sent).
    pub fn apply_edit(&mut self) {
        let clean = |s: &str| s.trim().to_owned();
        let next = PathFilter {
            from: clean(&self.edit.from),
            through: clean(&self.edit.through),
            to: clean(&self.edit.to),
            clock: clean(&self.edit.clock),
        };
        if next != self.filter {
            self.filter = next;
            self.reset_list();
        }
    }

    /// Clears the names.
    pub fn clear_filter(&mut self) {
        self.edit = PathFilter::default();
        self.bin = None;
        self.apply_edit();
    }

    /// Filters by the capture clock `name`, or lifts it when it is the one set.
    pub fn toggle_clock(&mut self, name: &str) {
        self.edit.clock = if self.edit.clock == name {
            String::new()
        } else {
            name.to_owned()
        };
        self.apply_edit();
    }

    fn reset_list(&mut self) {
        self.pages = 1;
        self.rows.clear();
        self.rows_key = None;
        self.rows_count = 0;
        self.more = false;
        self.scanned = None;
        self.truncated = false;
        self.sel_id = None;
        self.path = None;
        self.path_key = None;
        self.point = None;
        self.list_error = None;
        self.path_error = None;
    }

    /// Filters the table by histogram bin `bin` (or lifts the filter).
    pub fn set_bin(&mut self, bin: Option<usize>) {
        self.bin = bin;
    }

    /// Opens the next page of rows, if there is one and none is loading.
    pub fn load_more(&mut self) {
        if self.more && !self.s_list.inflight && self.rows_count >= self.pages * PAGE {
            self.pages = (self.rows_count / PAGE + 1).min(MAX_ROWS / PAGE);
        }
    }

    /// Selects the row with `id`: its path is asked for.
    pub fn select(&mut self, id: usize) {
        if self.sel_id != Some(id) {
            self.sel_id = Some(id);
            self.point = None;
        }
    }

    /// The place of the selected row among the shown ones, from 0.
    #[must_use]
    pub fn position(&self) -> Option<usize> {
        let id = self.sel_id?;
        self.shown().iter().position(|i| self.rows[*i].id == id)
    }

    /// Moves the selection by `delta` rows among the shown ones; at the end it opens the next
    /// page.
    pub fn step(&mut self, delta: isize) {
        let shown = self.shown();
        if shown.is_empty() {
            return;
        }
        let at = self
            .position()
            .map_or(0, |p| p.saturating_add_signed(delta).min(shown.len() - 1));
        if delta > 0 && at + 1 >= shown.len() {
            self.load_more();
        }
        self.select(self.rows[shown[at]].id);
    }

    /// The failure to show for the table, if the last request for it failed.
    #[must_use]
    pub fn list_failure(&self) -> Option<&str> {
        let key = self.list_key();
        self.list_error
            .as_ref()
            .filter(|(k, _, _)| *k == key)
            .map(|(_, _, m)| m.as_str())
    }

    /// The failure to show for the path.
    #[must_use]
    pub fn path_failure(&self) -> Option<&str> {
        let key = self.rows_key.as_ref()?;
        self.path_error
            .as_ref()
            .filter(|(k, n, _)| k == key && Some(*n) == self.sel_id)
            .map(|(_, _, m)| m.as_str())
    }

    /// The failing and the timed endpoints of the shown check, from the summary.
    #[must_use]
    pub fn totals(&self) -> Option<(u64, u64)> {
        let s = self.check_summary()?;
        Some((u64::from(s.total.failing), s.timed))
    }

    /// The number of paths the views count: the endpoints of the bin, the rows that match the
    /// names (more may follow, the second value says so), or all timed endpoints.
    #[must_use]
    pub fn path_total(&self) -> Option<(u64, bool)> {
        if let Some(w) = self.bin_window() {
            return Some((w.count, false));
        }
        if self.filter.names() > 0 {
            return Some((self.rows.len() as u64, self.more));
        }
        self.totals().map(|(_, timed)| (timed, false))
    }

    /// What the table says about its rows: the failing and the timed endpoints of the design
    /// for the whole table, what matches for names, the bin for a bin.
    #[must_use]
    pub fn note(&self) -> String {
        if let Some(w) = self.bin_window() {
            return bin_note(&w, self.shown().len(), self.rows.len());
        }
        if self.rows.is_empty() && self.loading_rows() {
            return "Loading...".to_owned();
        }
        let totals = self.totals();
        if self.filter.names() == 0
            && let Some((failing, timed)) = totals
        {
            return format!(
                "{} failing of {} endpoints",
                path::group(failing),
                path::group(timed)
            );
        }
        let mut s = list_note(self.rows.len(), self.more, self.scanned, self.truncated);
        if let Some((failing, _)) = totals {
            let _ = write!(s, " · {} failing in the design", path::group(failing));
        }
        s
    }

    /// A request for the table is on its way.
    #[must_use]
    pub fn loading_rows(&self) -> bool {
        self.s_list.inflight
    }
}

#[cfg(test)]
mod tests;
