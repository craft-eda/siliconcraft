//! The queries of a resolution, and what they read: what a topology edit is checked against to
//! tell whether the resolved constraints stay as they are.
//!
//! `Recording` wraps the object index of a source while [`resolve`](super::resolve) runs, and
//! it is the only way the resolution reads the netlist: the lookups by name, and the
//! connectivity (`-of_objects`, the drivers of a hierarchy pin). It writes down
//!
//! - every lookup: the kind, the text of its pattern and its guard (below), also those that
//!   found nothing (a bare name tries several kinds in turn),
//! - every object a lookup returned,
//! - every net whose pins a query read, and
//! - every pin or cell whose net or pins a query read (an anchor of `-of_objects`).
//!
//! A topology edit adds or removes instances and nets, and connects pins otherwise. The
//! resolved constraints change only when
//!
//! - an object the edit adds or removes is found by a lookup: one of its names matches the
//!   pattern and the guard of the lookup holds on the object ([`QueryLog::names_hit`]),
//! - an object the edit removes is one a lookup returned or an anchor,
//! - a net the edit touches (a pin on it was added, removed or moved) is one a lookup
//!   returned or a query read, or
//! - a pin that moved onto or off a net, or a cell the edit added or connected otherwise, is an
//!   anchor ([`QueryLog::anchors_hit`]).
//!
//! The guard of a lookup is the `-filter` of the query the lookup belongs to, when the lookup
//! found something. Every attribute of the filter is a function of the object alone
//! ([`ObjAttrs`]), so the object an edit adds is judged by the one
//! evaluator of the resolution ([`holds`]). A lookup that found nothing
//! has no guard: a new name it matches changes the notes of the command whatever the filter
//! says. The lookups of an anchor (`-of_objects`), of a joined collection and of a bare name
//! have no guard, because the filter of the query does not apply to them.
//!
//! The register set of `is_sequential` is not a lookup of the log: the flag of a new cell is
//! read on the cell.
//!
//! Memory: one entry per lookup of the constraint files and guard (the text of its pattern,
//! once), and one per object the lookups returned or the queries read (twelve bytes), so at
//! most the constraint commands plus the objects of the design. The log is made at a build and
//! lives as long as the resolution it belongs to.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};

use craft_api::diag::Diagnostic;
use craft_core::id::LibCellId;
use craft_text::glob::Pattern;

use super::fault::fault;
use super::topo::{Filter, ObjAttrs, Topo, direction, holds, parse_filter};
use crate::source::{
    GraphInput, HierPin, ObjKinds, ObjRef, ObjectIndex, PinKind, QueryKind, SrcPin,
};

/// Glob steps one name may spend against all patterns of the log. A name that spends them is
/// taken to match, which builds the resolution again.
const NAME_STEPS: u64 = 1 << 20;

/// What a lookup is made of: the kind of object it finds, and whether it looks for the pins
/// of module instances (hierarchy pins) in place of the leaf pins.
type Look = (QueryKind, bool);

/// An object a topology edit adds or removes, as the lookups see it.
#[derive(Clone, Debug)]
pub struct EditObject {
    /// The kind of lookup that finds it.
    pub kind: QueryKind,
    /// The name is that of a pin of a module instance, which only a hierarchy pin lookup (and
    /// a lookup of pins that is not told apart) can find.
    pub hier: bool,
    /// The object, when the edit has one.
    pub obj: Option<ObjRef>,
    /// Every name a lookup finds it by (`ObjectIndex::all_names`); the first is its name.
    pub names: Vec<String>,
    /// The kind of the pin, for a pin or a port.
    pub pin: Option<PinKind>,
    /// Whether the cell of the object (itself, or the cell of the pin) is a register.
    pub register: bool,
}

impl ObjAttrs for EditObject {
    fn pin_direction(&self) -> Result<&'static str, String> {
        match (self.obj, self.pin) {
            (Some(ObjRef::Pin(_) | ObjRef::Port(_)), Some(k)) => Ok(direction(k)),
            _ => Err("`pin_direction` is an attribute of pins".to_owned()),
        }
    }

    fn is_sequential(&self) -> Result<bool, String> {
        match self.obj {
            Some(ObjRef::Cell(_) | ObjRef::Pin(_)) => Ok(self.register),
            Some(ObjRef::Port(_)) => Ok(false),
            _ => Err("`is_sequential` is an attribute of cells and pins".to_owned()),
        }
    }

    fn full_name(&self) -> Result<String, String> {
        match (self.obj, self.names.first()) {
            (Some(_), Some(n)) => Ok(n.clone()),
            _ => Err("only netlist objects have attributes".to_owned()),
        }
    }
}

/// A lookup of the log that an object of an edit matched: what the lookup asks for, for the
/// record of a hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HitLookup {
    /// The kind of object the lookup finds.
    pub kind: QueryKind,
    /// A lookup of hierarchy pins.
    pub hier: bool,
    /// The exact name or the pattern.
    pub pattern: String,
    /// The text of the filter that guards the lookup.
    pub guard: Option<String>,
}

impl std::fmt::Display for HitLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hier = if self.hier { " hier" } else { "" };
        write!(f, "{:?}{hier} `{}`", self.kind, self.pattern)?;
        if let Some(g) = &self.guard {
            write!(f, " filter `{g}`")?;
        }
        Ok(())
    }
}

/// How the object specifications of a resolution were answered, summed over its walks: a
/// measurement, not part of what a log says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpecCounts {
    /// Keyed specifications evaluated (the first of each key in a walk).
    pub keyed_evaluated: u64,
    /// Keyed specifications answered again from the memo of the walk.
    pub replayed: u64,
    /// Specifications with no key (`-of_objects`, joined collections, clocks, registers, bare
    /// names): evaluated each time.
    pub unkeyed: u64,
    /// Evaluated specifications whose result holds a hierarchy pin.
    pub hier: u64,
}

/// A lookup of the log.
#[derive(Clone, Debug)]
struct Glob {
    look: Look,
    pattern: Pattern,
    guard: Option<usize>,
}

/// The lookups of a resolution, what they returned, and what the queries read.
#[derive(Clone, Debug, Default)]
pub struct QueryLog {
    /// The guards, by the text of the filter: the key of a guard is that text.
    guards: Vec<(String, Filter)>,
    guard_ix: BTreeMap<String, usize>,
    /// The lookups by an exact name: the guards of the lookups that name it, `None` for one
    /// without a guard.
    exact: BTreeMap<(Look, String), Vec<Option<usize>>>,
    /// The lookups by a pattern with a wildcard, once each.
    globs: Vec<Glob>,
    glob_keys: BTreeSet<(Look, String, Option<usize>)>,
    /// The objects the lookups returned.
    found: BTreeSet<ObjRef>,
    /// The flat nets whose pins a query read.
    read_nets: BTreeSet<u32>,
    /// The pins whose net a query read and the cells whose pins it read, apart from `found`.
    anchors: BTreeSet<ObjRef>,
}

impl QueryLog {
    fn guard_of(&mut self, text: Option<&str>) -> Option<usize> {
        let text = text?;
        if let Some(&i) = self.guard_ix.get(text) {
            return Some(i);
        }
        // A filter the resolution refuses fails it with a diagnostic: no resolution is kept.
        let f = parse_filter(text).ok()?;
        self.guards.push((text.to_owned(), f));
        self.guard_ix.insert(text.to_owned(), self.guards.len() - 1);
        Some(self.guards.len() - 1)
    }

    /// Writes down a lookup; whether it is one the log has not got (the same pattern with the
    /// same guard is one entry, and what it found is written down once, by its first).
    fn record(&mut self, look: Look, pattern: &Pattern, guard: Option<&str>) -> bool {
        let guard = self.guard_of(guard);
        match pattern.literal() {
            Some(name) => {
                let g = self.exact.entry((look, name)).or_default();
                if g.contains(&guard) {
                    false
                } else {
                    g.push(guard);
                    true
                }
            }
            None => {
                if self
                    .glob_keys
                    .insert((look, pattern.as_str().to_owned(), guard))
                {
                    self.globs.push(Glob {
                        look,
                        pattern: Pattern::parse(pattern.as_str()),
                        guard,
                    });
                    true
                } else {
                    false
                }
            }
        }
    }

    /// The lookup by the exact name `name`, without a guard.
    fn record_exact(&mut self, look: Look, name: &str) {
        let g = self.exact.entry((look, name.to_owned())).or_default();
        if !g.contains(&None) {
            g.push(None);
        }
    }

    fn guard_holds(&self, g: Option<usize>, o: &EditObject) -> bool {
        let Some(g) = g else { return true };
        if fault!(GuardFalse) {
            return false;
        }
        let mut budget = NAME_STEPS;
        // What the evaluator cannot say (an attribute the object has not, a spent budget) is
        // a hit: a resolution of such an object has a diagnostic of its own.
        holds(&self.guards[g].1, o, &mut budget)
            .ok()
            .flatten()
            .unwrap_or(true)
    }

    /// Whether a lookup could find the object `o` the edit adds or removes: a name of the
    /// object matches the pattern and the guard of the lookup holds on the object. Counts the
    /// names in `visited`.
    #[must_use]
    pub fn names_hit(&self, o: &EditObject, visited: &mut u64) -> bool {
        self.names_hit_which(o, visited).is_some()
    }

    /// [`QueryLog::names_hit`], and the first lookup that matched (exact names before
    /// patterns, in the order of the names of the object).
    #[must_use]
    pub fn names_hit_which(&self, o: &EditObject, visited: &mut u64) -> Option<HitLookup> {
        // A pin of a module instance is found by a hierarchy pin lookup, and by a lookup of
        // pins that the log does not tell apart; a leaf pin by a lookup of leaf pins only.
        let looks: &[bool] = if o.hier { &[false, true] } else { &[false] };
        let names: &[String] = if fault!(FirstNameOnly) {
            &o.names[..o.names.len().min(1)]
        } else {
            &o.names
        };
        let guard_text = |g: Option<usize>| g.map(|g| self.guards[g].0.clone());
        for name in names {
            *visited += 1;
            for &h in looks {
                if let Some(gs) = self.exact.get(&((o.kind, h), name.clone()))
                    && let Some(&g) = gs.iter().find(|&&g| self.guard_holds(g, o))
                {
                    return Some(HitLookup {
                        kind: o.kind,
                        hier: h,
                        pattern: name.clone(),
                        guard: guard_text(g),
                    });
                }
            }
            let mut steps = NAME_STEPS;
            for g in &self.globs {
                if g.look.0 != o.kind || !looks.contains(&g.look.1) {
                    continue;
                }
                let m = g.pattern.matches(name, &mut steps);
                if m.unwrap_or(true) && self.guard_holds(g.guard, o) {
                    return Some(HitLookup {
                        kind: o.kind,
                        hier: g.look.1,
                        pattern: g.pattern.as_str().to_owned(),
                        guard: guard_text(g.guard),
                    });
                }
            }
        }
        None
    }

    /// Whether a lookup returned `obj`, or `obj` is an anchor of a query.
    #[must_use]
    pub fn lists(&self, obj: ObjRef) -> bool {
        self.found.contains(&obj) || self.anchors.contains(&obj)
    }

    /// Whether a lookup returned the flat net `n`, or a query read its pins.
    #[must_use]
    pub fn touches_net(&self, n: u32) -> bool {
        self.found.contains(&ObjRef::Net(n)) || self.read_nets.contains(&n)
    }

    /// Why the flat net `n` is in the log: a lookup returned it (`Some(true)`), only a query
    /// read its pins (`Some(false)`), or neither (`None`).
    #[must_use]
    pub fn net_source(&self, n: u32) -> Option<bool> {
        if self.found.contains(&ObjRef::Net(n)) {
            Some(true)
        } else {
            self.read_nets.contains(&n).then_some(false)
        }
    }

    /// Whether an object of `shifted` (pins that moved onto or off a net) or of `touched` (the
    /// cells of the instances the edit added or connected otherwise, and the pins of those it
    /// added) is an anchor.
    #[must_use]
    pub fn anchors_hit(&self, shifted: &[ObjRef], touched: &[ObjRef]) -> bool {
        (!fault!(ShiftedDropped) && shifted.iter().any(|o| self.anchors.contains(o)))
            || (!fault!(TouchedDropped) && touched.iter().any(|o| self.anchors.contains(o)))
    }

    /// The flat nets the lookups returned or the queries read, ascending.
    pub fn nets(&self) -> impl Iterator<Item = u32> + '_ {
        let found = self.found.iter().filter_map(|o| match o {
            ObjRef::Net(f) => Some(*f),
            _ => None,
        });
        let all: BTreeSet<u32> = found.chain(self.read_nets.iter().copied()).collect();
        all.into_iter()
    }

    /// Gives the flat nets the lookups returned or the queries read their new indices: `map`
    /// has the new index of each old one, or `NONE` (`u32::MAX`) for a net that is gone. One
    /// pass over the objects.
    pub fn renumber_nets(&mut self, map: &[u32]) {
        let new = |f: u32| map.get(f as usize).copied().filter(|&x| x != u32::MAX);
        self.found = std::mem::take(&mut self.found)
            .into_iter()
            .filter_map(|o| match o {
                ObjRef::Net(f) => new(f).map(ObjRef::Net),
                other => Some(other),
            })
            .collect();
        self.read_nets = std::mem::take(&mut self.read_nets)
            .into_iter()
            .filter_map(new)
            .collect();
    }

    /// Gives the ports the lookups returned or the queries anchored on their new numbers: the
    /// source numbers a port as the number of pin rows plus its index, and an edit moved the
    /// first port from `old_base` to `new_base`. One pass over the objects.
    pub fn renumber_ports(&mut self, old_base: u32, new_base: u32) {
        if old_base == new_base || fault!(PortsNotRenumbered) {
            return;
        }
        let new = |o: ObjRef| match o {
            ObjRef::Port(p) if p.0 >= old_base => {
                ObjRef::Port(crate::source::SrcPin(p.0 - old_base + new_base))
            }
            other => other,
        };
        self.found = std::mem::take(&mut self.found)
            .into_iter()
            .map(new)
            .collect();
        self.anchors = std::mem::take(&mut self.anchors)
            .into_iter()
            .map(new)
            .collect();
    }

    /// The numbers of the ports the log holds (as found or as anchors), ascending: for the
    /// comparison of the log of a patched timer with that of a fresh one.
    pub(crate) fn port_numbers(&self) -> Vec<u32> {
        let all: BTreeSet<u32> = self
            .found
            .iter()
            .chain(&self.anchors)
            .filter_map(|o| match o {
                ObjRef::Port(p) => Some(p.0),
                _ => None,
            })
            .collect();
        all.into_iter().collect()
    }

    /// The number of lookups and of objects the log holds, for its memory bound.
    #[must_use]
    pub fn sizes(&self) -> (usize, usize) {
        (
            self.exact.values().map(Vec::len).sum::<usize>() + self.globs.len(),
            self.found.len() + self.read_nets.len() + self.anchors.len(),
        )
    }

    /// The number of distinct guards, for the tests.
    #[must_use]
    pub fn guards(&self) -> usize {
        self.guards.len()
    }
}

/// The lookups of a scope that waits for the answer to say whether they found anything, and
/// what they found.
struct Scope {
    guard: String,
    lookups: Vec<(Look, String)>,
    found: Vec<ObjRef>,
}

/// An object index that writes down the lookups made through it and the connectivity read
/// through it, and gives the answer of a lookup it has made already without matching again:
/// the walks over the commands, and the commands themselves, repeat the same queries.
///
/// It is the only view of the netlist the resolution has: every read of a name or of the
/// connectivity is a method of it, and each method writes down what it read. The two reads that
/// are no lookup are named for what they are: the attributes of one object (`pin_kind`,
/// `cell_of`, `name`), which are fixed for the object, and the set of registers
/// (`register_cells`), which an edit reads on the object it adds.
pub(super) struct Recording<'a> {
    inner: &'a dyn ObjectIndex,
    log: Mutex<QueryLog>,
    /// The connectivity of the flat source, when the caller has it.
    input: Option<&'a GraphInput>,
    topo: OnceLock<Topo<'a>>,
    /// The scopes of the filtered queries that look up their patterns, innermost last.
    scopes: Mutex<Vec<Scope>>,
    /// The objects of the guarded lookups of the query being resolved, one group for each
    /// lookup, until its filter has said which of them it keeps ([`Recording::settle`]).
    pending: Mutex<Vec<Vec<ObjRef>>>,
    /// The answers by kind and pattern text; a hierarchy pin lookup has its own.
    answers: Mutex<std::collections::HashMap<(QueryKind, String, bool), Vec<ObjRef>>>,
    /// The answers of the hierarchy pin lookups by pattern text.
    hier_answers: Mutex<std::collections::HashMap<String, Vec<HierPin>>>,
    /// What the lookups made so far cost more (negative: less) than they would have if every
    /// one had been answered from the memo (one step each): for each lookup the source
    /// answered, one step less than it spent. [`Recording::warm_cost`] turns the steps a
    /// stretch of work spent into the steps it spends when the memo has its lookups.
    cold_excess: std::sync::atomic::AtomicI64,
    /// How the specifications were answered.
    specs: Mutex<SpecCounts>,
}

impl<'a> Recording<'a> {
    pub(super) fn new(inner: &'a dyn ObjectIndex, input: Option<&'a GraphInput>) -> Self {
        Recording {
            inner,
            log: Mutex::new(QueryLog::default()),
            input,
            topo: OnceLock::new(),
            scopes: Mutex::new(Vec::new()),
            pending: Mutex::new(Vec::new()),
            answers: Mutex::new(std::collections::HashMap::new()),
            hier_answers: Mutex::new(std::collections::HashMap::new()),
            cold_excess: std::sync::atomic::AtomicI64::new(0),
            specs: Mutex::new(SpecCounts::default()),
        }
    }

    /// Counts one object specification: how it was answered.
    pub(super) fn count_spec(&self, f: impl FnOnce(&mut SpecCounts)) {
        f(&mut self
            .specs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner));
    }

    /// How the specifications were answered so far.
    pub(super) fn take_specs(&self) -> SpecCounts {
        *self
            .specs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The mark of the lookups the source has answered so far, for [`Recording::warm_cost`].
    pub(super) fn cold_mark(&self) -> i64 {
        self.cold_excess.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The steps a stretch of work that spent `spent` steps since `mark` spends when it is made
    /// again: every lookup it made is in the memo then and costs one step, however many the
    /// source spent on it the first time. `None` when a stretch cannot be made again (a negative
    /// count: no stretch costs less than nothing).
    pub(super) fn warm_cost(&self, mark: i64, spent: u64) -> Option<u64> {
        let excess = self.cold_mark() - mark;
        u64::try_from(i64::try_from(spent).ok()? + excess).ok()
    }

    fn charged_cold(&self, before: u64, after: u64) {
        // One step is what the same lookup costs from the memo.
        let spent = i64::try_from(before.saturating_sub(after)).unwrap_or(i64::MAX);
        self.cold_excess
            .fetch_add(1 - spent, std::sync::atomic::Ordering::Relaxed);
    }

    fn log(&self) -> std::sync::MutexGuard<'_, QueryLog> {
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn topo_ref(&self) -> Option<&Topo<'a>> {
        let input = self.input?;
        Some(self.topo.get_or_init(|| Topo::new(input)))
    }

    /// Whether the resolution has the connectivity of the flat source.
    pub(super) fn has_topo(&self) -> bool {
        self.input.is_some()
    }

    /// The cells that are registers. It is no lookup of the log: the flag of a cell is read on
    /// the cell an edit adds ([`EditObject`]), so a new register no pattern names is no hit.
    pub(super) fn register_cells(&self) -> std::collections::BTreeSet<u32> {
        let mut budget = u64::MAX;
        let pattern = Pattern::parse("*");
        let found = if fault!(SeqSetLogged) {
            self.find(QueryKind::Register, &pattern, &mut budget)
        } else {
            self.inner.find(QueryKind::Register, &pattern, &mut budget)
        };
        found
            .unwrap_or_default()
            .into_iter()
            .filter_map(|o| match o {
                ObjRef::Cell(c) => Some(c),
                _ => None,
            })
            .collect()
    }

    /// Makes the lookups that follow (until [`Recording::end_guard`]) the lookups of a query
    /// with the filter `filter`.
    pub(super) fn begin_guard(&self, filter: &str) {
        let outermost = {
            let mut scopes = self
                .scopes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let outermost = scopes.is_empty();
            scopes.push(Scope {
                guard: filter.to_owned(),
                lookups: Vec::new(),
                found: Vec::new(),
            });
            outermost
        };
        if outermost {
            // A query that ended before its filter (an error) left its groups behind.
            self.settle(None);
        }
    }

    /// Ends the scope of [`Recording::begin_guard`]: its lookups are logged with the guard of
    /// the filter, or without it when they found nothing (`empty`). What they found waits for
    /// [`Recording::settle`].
    pub(super) fn end_guard(&self, empty: bool) {
        let Some(scope) = self
            .scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop()
        else {
            return;
        };
        let guarded = !empty || fault!(EmptyGuarded);
        let mut log = self.log();
        for (look, text) in scope.lookups {
            log.record(
                look,
                &Pattern::parse(&text),
                guarded.then_some(&*scope.guard),
            );
        }
        if empty {
            log.found.extend(scope.found);
        } else {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(scope.found);
        }
    }

    /// The filter of the query has run: `kept` are the objects it kept (`None` when it did not
    /// run). Of the objects of each guarded lookup the log holds the ones that were kept: an
    /// object the filter dropped changes nothing when an edit removes it, as long as the
    /// lookup keeps an object that the filter kept. A lookup that kept none holds all of them:
    /// its emptiness before the filter is what its notes say.
    pub(super) fn settle(&self, kept: Option<&[ObjRef]>) {
        let groups = std::mem::take(
            &mut *self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        // One pass over the kept objects, and one over each group.
        let kept: Option<std::collections::HashSet<ObjRef>> =
            kept.map(|k| k.iter().copied().collect());
        let mut log = self.log();
        for group in groups {
            let keep: Vec<ObjRef> = match &kept {
                Some(k) => group.iter().copied().filter(|o| k.contains(o)).collect(),
                None => Vec::new(),
            };
            if !keep.is_empty() {
                log.found.extend(keep);
            } else if !fault!(FilteredAllDropped) {
                log.found.extend(group);
            }
        }
    }

    fn lookup_made(&self, look: Look, pattern: &Pattern, found: &[ObjRef]) {
        let mut scopes = self
            .scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(s) = scopes.last_mut() {
            s.lookups.push((look, pattern.as_str().to_owned()));
            s.found.extend(found.iter().copied());
        } else {
            drop(scopes);
            // An answer that the log has written down, for the same lookup, is not written again:
            // the walks and the commands repeat the lookups of big sets (`*`).
            let mut log = self.log();
            if log.record(look, pattern, None) {
                log.found.extend(found.iter().copied());
            }
        }
    }

    fn out_of_steps(pattern: &str) -> Diagnostic {
        Diagnostic::new(
            crate::codes::LOOKUP_BUDGET,
            format!(
                "matching the pattern `{pattern}` took more steps than the budget of the lookup \
                 allows"
            ),
        )
    }

    /// The answer of an earlier lookup, which costs one step.
    fn answered(
        &self,
        key: &(QueryKind, String, bool),
        budget: &mut u64,
    ) -> Result<Option<Vec<ObjRef>>, Diagnostic> {
        let answers = self
            .answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(found) = answers.get(key) else {
            return Ok(None);
        };
        *budget = budget
            .checked_sub(1)
            .ok_or_else(|| Self::out_of_steps(&key.1))?;
        Ok(Some(found.clone()))
    }

    fn remember(&self, key: (QueryKind, String, bool), found: &[ObjRef]) {
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, found.to_vec());
    }

    /// The log of the lookups so far, which the view then starts anew.
    pub(super) fn take_log(&self) -> QueryLog {
        // What no filter has settled is in the log in full.
        if !fault!(PendingLeftAtEnd) {
            self.settle(None);
        }
        std::mem::take(&mut *self.log())
    }

    // The connectivity the queries read. Each read writes down exactly what it read: the net
    // whose pins were listed, the pin whose net was asked, the cell whose pins were listed.

    /// The net of `p`. The pin is an anchor, and so is the net it is on.
    pub(super) fn net_of(&self, p: SrcPin) -> Option<u32> {
        let net = self.topo_ref()?.net_of(p);
        let port = self.topo_ref()?.cell_of(p).is_none();
        let mut log = self.log();
        if !fault!(AnchorsDropped) {
            log.anchors.insert(if port {
                ObjRef::Port(p)
            } else {
                ObjRef::Pin(p)
            });
        }
        if let Some(n) = net
            && !fault!(NetReadsUnlogged)
        {
            log.read_nets.insert(n);
        }
        net
    }

    /// The net of a pin of an anchor cell: the cell is the anchor, the net is read.
    pub(super) fn net_of_cell_pin(&self, p: SrcPin) -> Option<u32> {
        let net = self.topo_ref()?.net_of(p);
        if let Some(n) = net
            && !fault!(NetReadsUnlogged)
        {
            self.log().read_nets.insert(n);
        }
        net
    }

    /// The pins on net `n`, the driver first. The net is read.
    pub(super) fn pins_of_net(&self, n: u32) -> Vec<SrcPin> {
        if !fault!(NetReadsUnlogged) {
            self.log().read_nets.insert(n);
        }
        self.topo_ref()
            .map(|t| t.pins_of_net(n))
            .unwrap_or_default()
    }

    /// The driver of net `n` and its sinks. The net is read.
    pub(super) fn net_ends(&self, n: u32) -> Option<(Option<SrcPin>, Vec<SrcPin>)> {
        let net = self.input?.nets.get(n as usize)?;
        if !fault!(NetReadsUnlogged) {
            self.log().read_nets.insert(n);
        }
        Some((net.driver, net.sinks.clone()))
    }

    /// The pins of cell `c`, in pin ID order. The cell is an anchor.
    pub(super) fn pins_of_cell(&self, c: u32) -> Vec<SrcPin> {
        if !fault!(AnchorsDropped) {
            self.log().anchors.insert(ObjRef::Cell(c));
        }
        self.topo_ref()
            .map(|t| t.pins_of_cell(c))
            .unwrap_or_default()
    }

    /// The kind of a pin: fixed for the pin, so no read.
    pub(super) fn pin_kind(&self, p: SrcPin) -> Option<PinKind> {
        self.topo_ref()?.kind(p)
    }

    /// The cell of a pin (none for a port): fixed for the pin, so no read.
    pub(super) fn cell_of(&self, p: SrcPin) -> Option<u32> {
        self.topo_ref()?.cell_of(p)
    }
}

impl ObjectIndex for Recording<'_> {
    fn kinds(&self) -> ObjKinds {
        self.inner.kinds()
    }

    fn find(
        &self,
        kind: QueryKind,
        pattern: &Pattern,
        budget: &mut u64,
    ) -> Result<Vec<ObjRef>, Diagnostic> {
        let key = (kind, pattern.as_str().to_owned(), false);
        let found = if let Some(found) = self.answered(&key, budget)? {
            found
        } else {
            let before = *budget;
            let found = self.inner.find(kind, pattern, budget)?;
            self.charged_cold(before, *budget);
            self.remember(key, &found);
            found
        };
        self.lookup_made((kind, false), pattern, &found);
        Ok(found)
    }

    fn hier_pins(&self, pattern: &Pattern, budget: &mut u64) -> Result<Vec<HierPin>, Diagnostic> {
        let key = pattern.as_str().to_owned();
        let known = self
            .hier_answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .cloned();
        let found = if let Some(found) = known {
            *budget = budget
                .checked_sub(1)
                .ok_or_else(|| Self::out_of_steps(&key))?;
            found
        } else {
            let before = *budget;
            let found = self.inner.hier_pins(pattern, budget)?;
            self.charged_cold(before, *budget);
            self.hier_answers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(key, found.clone());
            found
        };
        // A hierarchy pin is a pin of the constraints: the lookup is a lookup of hierarchy
        // pins, and the log holds the net each one stands for.
        let nets: Vec<ObjRef> = found.iter().map(|h| ObjRef::Net(h.net)).collect();
        self.lookup_made((QueryKind::Pin, true), pattern, &nets);
        Ok(found)
    }

    fn hier_far(&self, pin: &HierPin) -> Result<crate::source::Far, String> {
        let far = self.inner.hier_far(pin)?;
        // The answer reads the nets between a listed sink and the net of the pin, and the
        // names of the sinks the record lists: an edit of one of the nets, or an object it
        // adds or removes by one of the names, builds the resolution again.
        let mut log = self.log();
        log.found.extend(far.nets.iter().map(|&n| ObjRef::Net(n)));
        if !fault!(FarNamesUnlogged) {
            for (kind, hier, name) in &far.names {
                log.record_exact((*kind, *hier), name);
            }
        }
        drop(log);
        Ok(far)
    }

    fn dissolved_pin_scope(&self, pattern: &Pattern) -> Option<String> {
        self.inner.dissolved_pin_scope(pattern)
    }

    fn boundary_output_net(&self, out: SrcPin) -> Option<u32> {
        let net = self.inner.boundary_output_net(out);
        // The answer is the net of the pin: an edit that moves the pin, or touches the net,
        // changes it (the pin may be on no net now).
        let mut log = self.log();
        log.anchors.insert(ObjRef::Pin(out));
        if let Some(n) = net {
            log.found.insert(ObjRef::Net(n));
        }
        drop(log);
        net
    }

    fn pins_chosen_before(&self, file: u32) -> bool {
        self.inner.pins_chosen_before(file)
    }

    fn boundary_input_net(&self, out: SrcPin) -> Option<Option<u32>> {
        let net = self.inner.boundary_input_net(out)?;
        // The resolution read the net on the input of the buffer (a constant on it drops the
        // pin, `TIM0242`): an edit that touches the net builds the resolution again, and so
        // does one that connects the pins of the buffer (the pin is an anchor).
        let mut log = self.log();
        if !fault!(BoundaryInputAnchorDropped) {
            log.anchors.insert(ObjRef::Pin(out));
        }
        if let Some(n) = net {
            log.found.insert(ObjRef::Net(n));
        }
        Some(net)
    }

    fn name(&self, obj: ObjRef) -> String {
        self.inner.name(obj)
    }

    fn all_names(&self, obj: ObjRef) -> Vec<String> {
        self.inner.all_names(obj)
    }

    fn port_kind(&self, pin: SrcPin) -> Option<PinKind> {
        self.inner.port_kind(pin)
    }

    fn lib_cell(&self, cell: u32) -> Option<LibCellId> {
        self.inner.lib_cell(cell)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// An index that finds one object for every pattern, costs ten steps and counts its calls.
    struct Counting(AtomicU32);

    impl ObjectIndex for Counting {
        fn kinds(&self) -> ObjKinds {
            ObjKinds::none().with(QueryKind::Pin)
        }
        fn find(
            &self,
            _: QueryKind,
            _: &Pattern,
            budget: &mut u64,
        ) -> Result<Vec<ObjRef>, Diagnostic> {
            self.0.fetch_add(1, Ordering::SeqCst);
            *budget -= 10;
            Ok(vec![ObjRef::Pin(SrcPin(7))])
        }
        fn name(&self, _: ObjRef) -> String {
            String::new()
        }
        fn all_names(&self, _: ObjRef) -> Vec<String> {
            Vec::new()
        }
        fn port_kind(&self, _: SrcPin) -> Option<PinKind> {
            None
        }
        fn lib_cell(&self, _: u32) -> Option<LibCellId> {
            None
        }
    }

    #[test]
    fn a_lookup_made_again_is_answered_from_the_first_and_costs_one_step() {
        let inner = Counting(AtomicU32::new(0));
        let rec = Recording::new(&inner, None);
        let mut budget = 100;
        let p = Pattern::parse("a*");
        let first = rec.find(QueryKind::Pin, &p, &mut budget).unwrap();
        assert_eq!(budget, 90);
        let again = rec.find(QueryKind::Pin, &p, &mut budget).unwrap();
        assert_eq!((again, budget), (first, 89));
        assert_eq!(inner.0.load(Ordering::SeqCst), 1);
        // Another pattern and another kind are other lookups.
        rec.find(QueryKind::Pin, &Pattern::parse("b*"), &mut budget)
            .unwrap();
        rec.find(QueryKind::Net, &p, &mut budget).unwrap();
        assert_eq!(inner.0.load(Ordering::SeqCst), 3);
        // The log has each pattern once.
        let log = rec.take_log();
        assert_eq!(log.sizes().0, 3);
        // A repeat with no step left is the error of the budget.
        let rec = Recording::new(&inner, None);
        let mut budget = 10;
        rec.find(QueryKind::Pin, &p, &mut budget).unwrap();
        let e = rec.find(QueryKind::Pin, &p, &mut budget).unwrap_err();
        assert_eq!(e.code().as_str(), crate::codes::LOOKUP_BUDGET.as_str());
    }

    /// An index that finds `n` cells for every pattern.
    struct Many(u32);

    impl ObjectIndex for Many {
        fn kinds(&self) -> ObjKinds {
            ObjKinds::none().with(QueryKind::Cell)
        }
        fn find(&self, _: QueryKind, _: &Pattern, _: &mut u64) -> Result<Vec<ObjRef>, Diagnostic> {
            Ok((0..self.0).map(ObjRef::Cell).collect())
        }
        fn name(&self, _: ObjRef) -> String {
            String::new()
        }
        fn all_names(&self, _: ObjRef) -> Vec<String> {
            Vec::new()
        }
        fn port_kind(&self, _: SrcPin) -> Option<PinKind> {
            None
        }
        fn lib_cell(&self, _: u32) -> Option<LibCellId> {
            None
        }
    }

    /// The lookup of a big set is written down once however often the commands repeat it, and
    /// a guarded lookup holds the objects its filter kept: the work of the log is the work of
    /// the lookups, not their number times the size of the design.
    #[test]
    fn a_lookup_of_a_big_set_is_written_down_once_and_a_guarded_one_holds_what_was_kept() {
        let inner = Many(100_000);
        let rec = Recording::new(&inner, None);
        let mut budget = u64::MAX;
        let p = Pattern::parse("*");
        for _ in 0..50 {
            rec.find(QueryKind::Cell, &p, &mut budget).unwrap();
        }
        assert_eq!(rec.take_log().sizes().1, 100_000);
        for _ in 0..50 {
            rec.begin_guard("full_name =~ a*");
            let hits = rec.find(QueryKind::Cell, &p, &mut budget).unwrap();
            rec.end_guard(hits.is_empty());
            rec.settle(Some(&[ObjRef::Cell(7), ObjRef::Cell(9)]));
        }
        let log = rec.take_log();
        assert_eq!(log.sizes().1, 2);
        assert_eq!(log.guards(), 1);
    }

    /// The objects of a lookup that waits for the filter of its query when the walk ends (no
    /// filter ran after it) are in the log taken at the end, in full.
    #[test]
    fn the_log_taken_at_the_end_holds_the_groups_no_filter_settled() {
        let inner = Many(10);
        let rec = Recording::new(&inner, None);
        let mut budget = u64::MAX;
        rec.begin_guard("full_name =~ a*");
        let hits = rec
            .find(QueryKind::Cell, &Pattern::parse("*"), &mut budget)
            .unwrap();
        rec.end_guard(hits.is_empty());
        let log = rec.take_log();
        assert!(log.lists(ObjRef::Cell(3)));
        assert_eq!(log.sizes().1, 10);
        let rec = Recording::new(&inner, None);
        rec.begin_guard("full_name =~ a*");
        let hits = rec
            .find(QueryKind::Cell, &Pattern::parse("*"), &mut budget)
            .unwrap();
        rec.end_guard(hits.is_empty());
        let _on = crate::cons::fault::set(crate::cons::fault::Fault::PendingLeftAtEnd);
        assert_eq!(rec.take_log().sizes().1, 0);
    }
}
