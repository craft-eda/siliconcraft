//! Object queries: resolving the stored `ObjSpec` of a command against the clocks defined so
//! far and the names of the timing source.
//!
//! Wildcards are `*` and `?` (SDC 2.2 p12), matched by `craft_text::glob`. Without `-hierarchical` a
//! pattern is matched as text against the full flat name, so `u1*` matches `u1/u2/x`; with it,
//! the pattern is matched against the last level of the name, at any level. SDC 2.2 lists
//! `-hierarchical` (Table 4, p16 and p17) without saying how it searches, so this rule is the
//! timer's own. A net is found by the flat name of every net that joined into it and reported
//! once. Hierarchical pins and cells are not objects.
//!
//! `all_registers` with `-clock`, `-rise_clock` or `-fall_clock` keeps the registers whose clock
//! pin the clock network reaches with the clock (see `Cx::filter_registers`).

use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::constraints::{ObjSpec, Query, QueryKind as Qk, RegisterResult, SrcSpan};
use craft_db::library::{FnVar, Function, PinDirection};
use craft_text::glob::Pattern;

use super::Cx;
use super::clocks::lib_kind;
use super::fault::fault;
use super::units::span;
use crate::codes::{
    CLOCK_FILTER_DEFINES, CONNECTIVITY_REQUIRED, KIND_UNSUPPORTED, LIBS_REQUIRED,
    LOAD_OF_OUTSIDE_LOAD, LOOKUP_BUDGET, NAME_AMBIGUOUS, NAME_READ_AS_PATTERN, PIN_CONSTANT,
    PIN_LATE, PIN_NOT_KEPT, PIN_STALE, QUERY_DECLARED_MISSING, QUERY_EMPTY, QUERY_FLAG,
    REGISTER_NO_LIB_CELL, WRONG_KIND,
};
use crate::graph::ArcKind;
use crate::source::PinKind::{InOutPort, InPort, OutPort};
use crate::source::{HierPin, ObjRef, ObjectIndex, QueryKind, SrcPin};
use crate::types::{ClockId, Rf, VertexId};
use craft_db::library::ArcKind as LibArcKind;

/// A kind of object a command accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Want {
    Clock,
    Port,
    Pin,
    Cell,
    Net,
    Design,
}

impl Want {
    fn word(self) -> &'static str {
        match self {
            Want::Clock => "clock",
            Want::Port => "port",
            Want::Pin => "pin",
            Want::Cell => "cell",
            Want::Net => "net",
            Want::Design => "design",
        }
    }

    fn source_kind(self) -> Option<QueryKind> {
        match self {
            Want::Clock | Want::Design => None,
            Want::Port => Some(QueryKind::Port),
            Want::Pin => Some(QueryKind::Pin),
            Want::Cell => Some(QueryKind::Cell),
            Want::Net => Some(QueryKind::Net),
        }
    }
}

/// An object a command argument resolved to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Obj {
    Clock(ClockId),
    Design,
    Src(ObjRef),
    /// A pin of a module instance, by its place in `Cx::hiers`: it stands for the crossing of
    /// its net at the border of the instance.
    Hier(u32),
}

/// A hierarchy pin that a lookup found.
pub(super) type HierRec = HierPin;

/// What a hierarchy pin stands for in the list being resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HierUse {
    /// Its net, or the pin that drives it for a command that takes no net.
    Net,
    /// The pins across the border: the pins of its net on the other side of the border from
    /// where the net is driven (`-through`).
    Through,
    /// The sinks of its net across the border, where a clock enters (a clock definition).
    Sinks,
}

impl Obj {
    pub(super) fn want(self) -> Want {
        match self {
            Obj::Clock(_) => Want::Clock,
            Obj::Design => Want::Design,
            Obj::Src(ObjRef::Port(_)) => Want::Port,
            Obj::Src(ObjRef::Pin(_)) | Obj::Hier(_) => Want::Pin,
            Obj::Src(ObjRef::Cell(_)) => Want::Cell,
            Obj::Src(ObjRef::Net(_)) => Want::Net,
        }
    }
}

/// Backslashes before the characters of `text` that are wildcards, so that it matches itself.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '*' | '?' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The pins that a function reads.
fn fn_pins(f: &Function) -> Vec<u16> {
    let vars = match f {
        Function::TruthTable { vars, .. } => vars.as_slice(),
        Function::Aig(a) => a.vars.as_slice(),
    };
    vars.iter()
        .filter_map(|v| match v {
            FnVar::Pin(p) => Some(*p),
            FnVar::State(_) => None,
        })
        .collect()
}

/// The names of pins that the stored commands can resolve to a pin of a hierarchy instance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinPatterns {
    /// Wildcard patterns for the flat text of a pin (`path/port`, `path/port[bit]`), sorted and
    /// without repeats. A pattern may match more than the commands resolve to; it never matches
    /// less than a lookup of the same query finds (see [`pin_patterns`]).
    pub patterns: Vec<String>,
    /// How many queries or names have a shape the list cannot give: `-regexp`, `-filter` and
    /// `-of_objects` on a pin query.
    pub skipped: u32,
}

/// The pin patterns of the commands of `cons`: every pin query (`get_pins`) and every bare name
/// that has a `/`, in any command. A pattern of a `-hierarchical` query without a `/` is matched
/// against the last level of a name, so it also gives `*/pattern` (the lookup of hierarchy pins
/// matches the plain text only, so this is a wider list than it finds). The list is what a lookup of
/// a hierarchy pin ([`crate::source::ObjectIndex::hier_pins`]) can find, taken from the text of
/// the commands before any netlist exists.
#[must_use]
pub fn pin_patterns(cons: &craft_db::constraints::Constraints) -> PinPatterns {
    let mut out = PinPatterns::default();
    let mut add = |text: &str, hier: bool| {
        out.patterns.push(text.to_owned());
        if hier && !craft_core::hier_name::has_sep(text) {
            out.patterns
                .push(craft_core::hier_name::object_parts("*", text).concat());
        }
    };
    let mut skipped = 0u32;
    for c in &cons.cmds {
        c.cmd.for_each_query(&mut |q| {
            if q.kind != Qk::Pins {
                return;
            }
            if q.regexp || q.filter.is_some() || !q.of_objects.is_empty() {
                skipped += 1;
                return;
            }
            for t in &q.patterns {
                add(t, q.hierarchical);
            }
        });
        c.cmd.for_each_name(&mut |n| {
            if craft_core::hier_name::has_sep(n) {
                // A name with `*` or `?` is a pattern, as `Cx::bare` reads it.
                add(
                    &if n.contains(['*', '?']) {
                        n.to_owned()
                    } else {
                        escape(n)
                    },
                    false,
                );
            }
        });
    }
    out.patterns.sort_unstable();
    out.patterns.dedup();
    out.skipped = skipped;
    out
}

/// The result of an object specification and what evaluating it costs: replayed for an equal
/// specification of the same walk.
struct SpecDone {
    found: Vec<Obj>,
    /// The steps of the lookup budget an evaluation spends once the memo of the lookups has
    /// its lookups ([`super::log::Recording::warm_cost`]): the cost of the next evaluation.
    cost: u64,
}

/// The specifications of this process that were replayed, for the tests.
#[cfg(test)]
pub(super) static REPLAYED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The specifications a walk evaluated, by [`spec_key`].
///
/// A specification is replayed only when it was evaluated clean: no diagnostic, note, flow row,
/// dropped list or constant pin came with it, so nothing but its objects and its steps is left
/// to replay. Its lookups are in the log already (the log is a set, and an equal lookup of an
/// equal query writes nothing new), its hierarchy pins are interned in this walk (`Obj::Hier`
/// numbers stay), and the source does not change during a resolution. Memory: the objects of
/// the results, at most [`SpecMemo::MAX_OBJECTS`] (12 bytes each); a result past it is
/// evaluated each time. The keys hold the pattern lists and filters of the specifications, so
/// they are bounded by the size of the constraint file (one key per distinct specification),
/// not by the design, and are not counted in the object bound.
#[derive(Default)]
pub(super) struct SpecMemo {
    map: std::collections::BTreeMap<String, SpecDone>,
    stored: usize,
}

impl SpecMemo {
    const MAX_OBJECTS: usize = 1 << 22;
}

/// The key of a specification whose result depends on the specification, the kinds of the
/// command and what a hierarchy pin stands for, and on nothing else of the walk: a query for
/// pins, cells, nets or ports by pattern and filter. Not the place in the file (it is in
/// diagnostics only, and a replay has none), not `-of_objects` and joined collections (their
/// objects are specifications of their own, found by the same evaluation), not clocks,
/// registers or bare names (they read the clocks, the clock network and the design name of the
/// walk).
fn spec_key(spec: &ObjSpec, tiers: &[&[Want]], hier_use: HierUse) -> Option<String> {
    let ObjSpec::Query(q) = spec else { return None };
    // Every field is named, so that a new one makes this fail to compile.
    let Query {
        kind,
        patterns,
        regexp,
        nocase,
        hierarchical,
        reg_clocks,
        reg_rise_clocks,
        reg_fall_clocks,
        reg_result,
        filter,
        leaf,
        segments,
        of_objects,
        objects,
        at: _,
    } = q;
    if !matches!(kind, Qk::Pins | Qk::Cells | Qk::Nets | Qk::Ports)
        || *regexp
        || *nocase
        || !of_objects.is_empty()
        || !objects.is_empty()
    {
        return None;
    }
    Some(format!(
        "{kind:?}|{patterns:?}|{hierarchical}|{reg_clocks:?}|{reg_rise_clocks:?}|\
         {reg_fall_clocks:?}|{reg_result:?}|{filter:?}|{leaf}|{segments}|{tiers:?}|{hier_use:?}"
    ))
}

impl Cx<'_> {
    pub(super) fn loc(&self, file: u32, at: SrcSpan) -> craft_api::diag::Location {
        span(self.cons, file, at)
    }

    /// Reports a spent lookup budget (`TIM0107`) for the pattern `text` at `at`.
    pub(super) fn budget_spent(&mut self, text: &str, file: u32, at: SrcSpan) {
        let loc = self.loc(file, at);
        self.diags.push(
            Diagnostic::new(
                LOOKUP_BUDGET,
                format!(
                    "matching the pattern `{text}` took more steps than the budget of the \
                     lookup allows"
                ),
            )
            .at(loc),
        );
    }

    /// `find` on the source, with a spent budget reported as `TIM0107` at `at`. Any other
    /// error of the source is kept as it is.
    fn find(&mut self, kind: QueryKind, text: &str, file: u32, at: SrcSpan) -> Option<Vec<ObjRef>> {
        self.find_with(kind, &Pattern::parse(text), file, at)
    }

    /// [`Cx::find`] for a pattern that is parsed already.
    fn find_with(
        &mut self,
        kind: QueryKind,
        pat: &Pattern,
        file: u32,
        at: SrcSpan,
    ) -> Option<Vec<ObjRef>> {
        let text = pat.as_str();
        match self.src.find(kind, pat, &mut self.budget) {
            Ok(found) => Some(found),
            Err(e) if e.code().as_str() == LOOKUP_BUDGET.as_str() => {
                self.budget_spent(text, file, at);
                None
            }
            Err(e) => {
                self.diags.push(e);
                None
            }
        }
    }

    /// The pins of cell `cell` (an index of the source cells) by the pin names of its library
    /// cell, in index order; none for a cell without a library cell. `None` after `TIM0107`.
    pub(super) fn cell_pins(&mut self, cell: u32, file: u32, at: SrcSpan) -> Option<Vec<ObjRef>> {
        let Some(id) = self.src.lib_cell(cell) else {
            return Some(Vec::new());
        };
        let cell_name = self.src.name(ObjRef::Cell(cell));
        let names: Vec<String> = self
            .lib
            .pins_of(id)
            .iter()
            .map(|p| crate::source::join_pin(&cell_name, &p.name))
            .collect();
        let mut out = Vec::new();
        for name in names {
            out.extend(self.find(QueryKind::Pin, &escape(&name), file, at)?);
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    /// The objects of `want` whose name matches the pattern `text`.
    fn lookup(
        &mut self,
        want: Want,
        text: &str,
        hier: bool,
        file: u32,
        at: SrcSpan,
    ) -> Option<Vec<Obj>> {
        let Some(kind) = want.source_kind() else {
            return self.lookup_clock(text, file, at);
        };
        // The pattern is parsed once for every use below.
        let pat = Pattern::parse(text);
        let mut hits = self.find_with(kind, &pat, file, at)?;
        let mut hier_hits: Vec<HierPin> = Vec::new();
        if kind == QueryKind::Pin {
            // A hierarchy pin of the constraints is a pin of a module instance, which the flat
            // netlist has no vertex for: it stands for the crossing of its net.
            match self.src.hier_pins(&pat, &mut self.budget) {
                Ok(found) => hier_hits = found,
                Err(d) => {
                    self.diags.push(d);
                    return None;
                }
            }
        }
        if hier {
            let below = craft_core::hier_name::object_parts("*", text).concat();
            hits.extend(self.find(kind, &below, file, at)?);
            hits.sort_unstable();
            hits.dedup();
            // Without a `/` in the pattern it must match the last level of a name.
            if !craft_core::hier_name::has_sep(text) {
                let mut kept = Vec::new();
                for o in hits {
                    let mut hit = false;
                    for n in self.src.all_names(o) {
                        let last = craft_core::hier_name::split_leaf(&n).1;
                        match pat.matches(last, &mut self.budget) {
                            Some(true) => {
                                hit = true;
                                break;
                            }
                            Some(false) => {}
                            None => {
                                self.budget_spent(text, file, at);
                                return None;
                            }
                        }
                    }
                    if hit {
                        kept.push(o);
                    }
                }
                hits = kept;
                let mut kept = Vec::new();
                for h in hier_hits {
                    let last = craft_core::hier_name::split_leaf(&h.name).1;
                    match pat.matches(last, &mut self.budget) {
                        Some(true) => kept.push(h),
                        Some(false) => {}
                        None => {
                            self.budget_spent(text, file, at);
                            return None;
                        }
                    }
                }
                hier_hits = kept;
            }
        }
        let (hits, constant_left) = if kind == QueryKind::Pin {
            self.without_constant_pins(hits, file, at)
        } else {
            (hits, false)
        };
        let mut out: Vec<Obj> = hits.into_iter().map(Obj::Src).collect();
        out.extend(hier_hits.into_iter().map(|h| self.hier_obj(h)));
        if out.is_empty() && constant_left {
            self.const_left.push(text.to_owned());
        }
        Some(out)
    }

    /// The pins of `hits` without the kept hierarchy pins that a constant drives, each with the
    /// warning `TIM0242`: a constraint on a constant has no edge, no path and no delay to apply.
    /// Also says whether it left a pin out.
    fn without_constant_pins(
        &mut self,
        hits: Vec<ObjRef>,
        file: u32,
        at: SrcSpan,
    ) -> (Vec<ObjRef>, bool) {
        let mut kept = Vec::with_capacity(hits.len());
        let mut left = false;
        for o in hits {
            if let ObjRef::Pin(p) = o
                && self.buffer_input_is_constant(p)
            {
                let loc = self.loc(file, at);
                // The name of the user (`scope/port[bit]`, the last of the names), then the cell pin.
                let name = self.src.name(o);
                let user = self.src.all_names(o).pop().unwrap_or_else(|| name.clone());
                self.diags.push(
                    Diagnostic::new(
                        PIN_CONSTANT,
                        format!(
                            "`{user}` (the pin `{name}`) is a kept hierarchy pin driven by a \
                             constant, so the constraint on it is dropped; a constant has no \
                             edge and no path"
                        ),
                    )
                    .at(loc),
                );
                left = true;
            } else {
                kept.push(o);
            }
        }
        (kept, left)
    }

    /// Whether `out` is the output pin of a boundary buffer whose input net is tied to a constant
    /// or driven by a tie cell (the nets the graph builds with a value).
    fn buffer_input_is_constant(&self, out: SrcPin) -> bool {
        self.src
            .boundary_input_net(out)
            .flatten()
            .is_some_and(|n| self.nets.tie(n))
    }

    /// The object of a hierarchy pin that a lookup found.
    fn hier_obj(&mut self, h: HierPin) -> Obj {
        // One lookup in an ordered index: a pattern can find every hierarchy pin of the design.
        let at = *self
            .hier_ix
            .entry((h.name.clone(), h.net))
            .or_insert_with(|| {
                self.hiers.push(h);
                u32::try_from(self.hiers.len() - 1).unwrap_or(u32::MAX)
            });
        Obj::Hier(at)
    }

    /// The object as the flat netlist has it, so that a hierarchy pin and the net it is on
    /// are one object.
    fn same_object(&self, o: Obj) -> Obj {
        match o {
            Obj::Hier(i) => self
                .hiers
                .get(i as usize)
                .map_or(o, |h| Obj::Src(ObjRef::Net(h.net))),
            // The output pin of a boundary buffer is the pin the hierarchy pin was, so it is one
            // object with the net it drives.
            Obj::Src(ObjRef::Pin(p)) => self
                .src
                .boundary_output_net(p)
                .map_or(o, |n| Obj::Src(ObjRef::Net(n))),
            other => other,
        }
    }

    /// The sinks that the hierarchy pin `h` stands for: those of its flat net that the hierarchy
    /// reaches on the far side of its border ([`crate::source::ObjectIndex::hier_far`]).
    ///
    /// # Errors
    /// The reason when the pin is stale: the record lists a sink that is no longer there.
    pub(super) fn far_side(&self, h: &HierPin) -> Result<Vec<SrcPin>, String> {
        if !self.nets.has_net(h.net) {
            return Ok(Vec::new());
        }
        let mut out: Vec<SrcPin> = self
            .src
            .hier_far(h)?
            .pins
            .into_iter()
            .filter(|&p| self.nets.has_sink(h.net, p))
            .collect();
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// `TIM0245`: the record of a pin lists a sink that is gone.
    pub(super) fn stale_pin(
        &mut self,
        h: &HierPin,
        why: &str,
        what: &str,
        loc: craft_api::diag::Location,
    ) {
        self.diags.push(
            Diagnostic::new(
                PIN_STALE,
                format!(
                    "{what}: the hierarchy pin `{}` is stale: {why}; the record lists the sinks \
                     that were behind it, and a pass changed them; constrain a pin of a cell \
                     or the net instead",
                    h.name
                ),
            )
            .at(loc),
        );
    }

    /// What the hierarchy pins of `found` stand for in this list ([`HierUse`]). `None` after
    /// a diagnostic.
    fn cross_hier(
        &mut self,
        found: Vec<Obj>,
        file: u32,
        what: &str,
        at: SrcSpan,
    ) -> Option<Vec<Obj>> {
        if self.hier_use == HierUse::Through || !found.iter().any(|o| matches!(o, Obj::Hier(_))) {
            return Some(found);
        }
        let mut out = Vec::with_capacity(found.len());
        for o in found {
            let Obj::Hier(i) = o else {
                out.push(o);
                continue;
            };
            let h = self.hiers[i as usize].clone();
            if self.hier_use == HierUse::Net {
                out.push(Obj::Src(ObjRef::Net(h.net)));
                continue;
            }
            let pins = match self.far_side(&h) {
                Ok(pins) => pins,
                Err(why) => {
                    let loc = self.loc(file, at);
                    self.stale_pin(&h, &why, what, loc);
                    return None;
                }
            };
            if pins.is_empty() {
                let text = h.name.clone();
                self.empty(
                    false,
                    &format!("{what} (the hierarchy pin has no pin across its border)"),
                    &text,
                    file,
                    at,
                );
                return None;
            }
            if self.defs.is_some() {
                self.hier_seen.push(super::sources::HierSource {
                    pin: h.clone(),
                    sinks: pins.clone(),
                });
            }
            for p in pins {
                out.push(Obj::Src(if self.src.port_kind(p).is_some() {
                    ObjRef::Port(p)
                } else {
                    ObjRef::Pin(p)
                }));
            }
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    fn lookup_clock(&mut self, text: &str, file: u32, at: SrcSpan) -> Option<Vec<Obj>> {
        let pat = Pattern::parse(text);
        let mut out = Vec::new();
        for i in 0..self.clocks.len() {
            match pat.matches(&self.clocks[i].name, &mut self.budget) {
                Some(true) => out.push(Obj::Clock(ClockId(u32::try_from(i).ok()?))),
                Some(false) => {}
                None => {
                    self.budget_spent(text, file, at);
                    return None;
                }
            }
        }
        Some(out)
    }

    /// `TIM0201` for an object that is not there, or the note `TIM0228` when a row of the flow
    /// declares objects of that name missing. Returns whether a row did.
    fn empty(&mut self, pin: bool, what: &str, text: &str, file: u32, at: SrcSpan) -> bool {
        // Every match was a kept pin that a constant drives: `TIM0242` said so, and the
        // pattern is left out of its list like an object the flow declares missing.
        if let Some(i) = self.const_left.iter().position(|t| t == text) {
            self.const_left.swap_remove(i);
            self.declared = true;
            return true;
        }
        let loc = self.loc(file, at);
        let mut budget = u64::MAX;
        if let Some((row, reason)) = self
            .known
            .iter()
            .find(|(p, _)| p.matches(text, &mut budget) == Some(true))
            .map(|(p, r)| (p.as_str().to_owned(), r.clone()))
        {
            self.hit_rows.push((text.to_owned(), row.clone()));
            self.diags.push(
                Diagnostic::new(
                    QUERY_DECLARED_MISSING,
                    format!(
                        "{what}: `{text}` matches no object; the row `{row}` of the flow \
                         declares it missing: {reason}"
                    ),
                )
                .at(loc),
            );
            self.declared = true;
            return true;
        }
        if pin && let Some(scope) = self.src.dissolved_pin_scope(&Pattern::parse(text)) {
            let diag = if self.src.pins_chosen_before(file) {
                let name = self
                    .cons
                    .files
                    .get(file as usize)
                    .cloned()
                    .unwrap_or_default();
                Diagnostic::new(
                    PIN_LATE,
                    format!(
                        "{what}: `{text}` is under scope `{scope}`, which synthesis dissolved, \
                         and the constraint file `{name}` was stored after the stage `lower` \
                         chose the pins to keep; read the file before `lower` and synthesise \
                         again, or constrain a pin of a cell inside the scope or the net it is \
                         on instead"
                    ),
                )
            } else {
                Diagnostic::new(
                    PIN_NOT_KEPT,
                    format!(
                        "{what}: `{text}` is under scope `{scope}`, which synthesis dissolved: \
                         the scope has no border and the pin was not kept; constrain a pin of \
                         a cell inside the scope or the net it is on instead"
                    ),
                )
            };
            self.issue_src.push((
                self.diags.len(),
                Some(text.to_owned()),
                Some(QueryKind::Pin),
            ));
            self.diags.push(diag.at(loc));
            return false;
        }
        self.issue_src.push((
            self.diags.len(),
            Some(text.to_owned()),
            pin.then_some(QueryKind::Pin),
        ));
        self.diags.push(
            Diagnostic::new(
                QUERY_EMPTY,
                format!("{what}: `{text}` matches no object the command accepts"),
            )
            .at(loc),
        );
        false
    }

    /// Resolves one object argument. `what` names the argument for messages, `tiers` lists the
    /// kinds the command accepts: the kinds of one tier have the same priority (a bare name
    /// that matches two of them is `TIM0204`), and a later tier is read only when the earlier
    /// ones find nothing. The result is sorted and has no duplicates.
    ///
    /// # Errors
    /// Returns `None` after a diagnostic: `TIM0201` for a pattern or name that finds nothing,
    /// `TIM0202` for `-regexp` and `-nocase`, `TIM0204`, `TIM0216` for a kind the command does
    /// not accept, `TIM0217` for a kind the source cannot answer, `TIM0107` and `TIM0283`.
    pub(super) fn objects(
        &mut self,
        spec: &ObjSpec,
        file: u32,
        what: &str,
        tiers: &[&[Want]],
    ) -> Option<Vec<Obj>> {
        // A replay would skip the crossing of a hierarchy pin that the recording of a clock
        // definition keeps.
        let key = if fault!(NoSpecMemo) || self.defs.is_some() {
            None
        } else {
            spec_key(spec, tiers, self.hier_use)
        };
        if let Some(key) = &key
            && let Some(done) = self.specs.map.get(key)
        {
            let cost = done.cost;
            // With less budget than the evaluation costs it is made again, and spends it as
            // it does without a memo.
            if self.budget >= cost || fault!(ReplayUnpaid) {
                // A fresh evaluation of a filtered query opens its first scope with the
                // groups an earlier query left pending written down in full
                // ([`Recording::begin_guard`]); the replay does the same, so the log is the one
                // an evaluation leaves. The groups of this query are in the log already.
                if matches!(spec, ObjSpec::Query(q) if q.filter.is_some())
                    && !fault!(ReplayNoSettle)
                {
                    self.src.settle(None);
                }
                self.budget = self.budget.saturating_sub(cost);
                self.declared = false;
                self.const_left.clear();
                #[cfg(test)]
                REPLAYED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.src.count_spec(|c| c.replayed += 1);
                return Some(done.found.clone());
            }
        }
        let mark = self.src.cold_mark();
        let steps = self.budget;
        let quiet = (self.diags.len(), self.hit_rows.len(), self.dropped.clone());
        let found = self.objects_evaluated(spec, file, what, tiers);
        let hier = found
            .as_ref()
            .is_some_and(|f| f.iter().any(|o| matches!(o, Obj::Hier(_))));
        self.src.count_spec(|c| {
            if key.is_some() {
                c.keyed_evaluated += 1;
            } else {
                c.unkeyed += 1;
            }
            c.hier += u64::from(hier);
        });
        if let (Some(key), Some(found)) = (key, &found)
            && (fault!(ReplayNoisy)
                || (quiet == (self.diags.len(), self.hit_rows.len(), self.dropped.clone())
                    && !self.declared
                    && self.const_left.is_empty()
                    && !self.restart))
            && self.specs.stored + found.len() <= SpecMemo::MAX_OBJECTS
        {
            let spent = steps.saturating_sub(self.budget);
            let cost = if fault!(ReplayColdCost) {
                Some(spent)
            } else {
                self.src.warm_cost(mark, spent)
            };
            if let Some(cost) = cost {
                self.specs.stored += found.len();
                self.specs.map.insert(
                    key,
                    SpecDone {
                        found: found.clone(),
                        cost,
                    },
                );
            }
        }
        found
    }

    fn objects_evaluated(
        &mut self,
        spec: &ObjSpec,
        file: u32,
        what: &str,
        tiers: &[&[Want]],
    ) -> Option<Vec<Obj>> {
        let (found, at) = match spec {
            ObjSpec::Query(q) => (self.query(q, file, what, tiers), q.at),
            ObjSpec::Name { text, at } => (self.bare(text, *at, file, what, tiers), *at),
        };
        let found = found?;
        let found = self.cross_hier(found, file, what, at)?;
        // A hierarchy pin gives a net. A command that takes no net takes the pin that drives it.
        if tiers.iter().any(|t| t.contains(&Want::Net))
            || !found.iter().any(|o| o.want() == Want::Net)
        {
            return Some(found);
        }
        let wants_pin = tiers
            .iter()
            .any(|t| t.contains(&Want::Pin) || t.contains(&Want::Port));
        if !wants_pin {
            return Some(found);
        }
        self.drivers_of(found, file, what, at)
    }

    /// The pins that drive the nets of `objs`, in place of them; the other objects stay. A net
    /// without a driver is given by its sinks. `None` after `TIM0227` without the connectivity.
    fn drivers_of(
        &mut self,
        objs: Vec<Obj>,
        file: u32,
        what: &str,
        at: SrcSpan,
    ) -> Option<Vec<Obj>> {
        if !self.src.has_topo() {
            let loc = self.loc(file, at);
            self.diags.push(
                Diagnostic::new(
                    CONNECTIVITY_REQUIRED,
                    format!(
                        "{what}: a hierarchy pin needs the connectivity of the netlist, which \
                         this resolution has not got"
                    ),
                )
                .at(loc),
            );
            return None;
        }
        let src = self.src;
        let mut out = Vec::with_capacity(objs.len());
        for o in objs {
            let Obj::Src(ObjRef::Net(n)) = o else {
                out.push(o);
                continue;
            };
            // The driver of the net, or its sinks without one: the net is read.
            let Some((driver, sinks)) = src.net_ends(n) else {
                continue;
            };
            let pins: Vec<crate::source::SrcPin> = match driver {
                Some(d) => vec![d],
                None => sinks,
            };
            for p in pins {
                out.push(Obj::Src(if src.cell_of(p).is_none() {
                    ObjRef::Port(p)
                } else {
                    ObjRef::Pin(p)
                }));
            }
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    /// Resolves every spec of a list, in order, and merges the results sorted without
    /// duplicates. All specs are tried so one run reports every problem.
    pub(super) fn object_list(
        &mut self,
        specs: &[ObjSpec],
        file: u32,
        what: &str,
        tiers: &[&[Want]],
    ) -> Option<Vec<Obj>> {
        let mut out = Vec::new();
        let mut ok = true;
        for s in specs {
            let errors = self.error_count();
            self.declared = false;
            self.const_left.clear();
            match self.objects(s, file, what, tiers) {
                Some(v) => out.extend(v),
                // A spec that the flow declares missing is left out; the others stay.
                None if self.error_count() == errors && self.declared => {}
                None => ok = false,
            }
        }
        if out.is_empty() && ok && !specs.is_empty() {
            // Every spec was declared missing: the command has nothing to apply to.
            self.dropped = Some(what.to_owned());
            return None;
        }
        if !ok {
            return None;
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    fn bare(
        &mut self,
        text: &str,
        at: SrcSpan,
        file: u32,
        what: &str,
        tiers: &[&[Want]],
    ) -> Option<Vec<Obj>> {
        // A name with `*` or `?` is a pattern, as the commands of a file read it; a name
        // without is read as it is written.
        let wild = text.contains(['*', '?']);
        let lit = if wild { text.to_owned() } else { escape(text) };
        if wild {
            let loc = self.loc(file, at);
            self.diags.push(
                Diagnostic::new(
                    NAME_READ_AS_PATTERN,
                    format!("{what}: `{text}` has wildcards and is read as a pattern"),
                )
                .at(loc),
            );
        }
        for tier in tiers {
            let mut found: Vec<(Want, Vec<Obj>)> = Vec::new();
            for &w in *tier {
                if w == Want::Design {
                    if self.design.as_deref() == Some(text) {
                        found.push((w, vec![Obj::Design]));
                    }
                    continue;
                }
                if let Some(k) = w.source_kind()
                    && !self.src.kinds().contains(k)
                {
                    continue;
                }
                let hits = self.lookup(w, &lit, false, file, at)?;
                if !wild && hits.is_empty() && !self.const_left.is_empty() {
                    // The name is a kept pin that a constant drives (`TIM0242`): it names that
                    // pin, so no later kind answers for it.
                    self.const_left.clear();
                    self.declared = true;
                    return None;
                }
                if !hits.is_empty() {
                    found.push((w, hits));
                }
            }
            if wild && !found.is_empty() {
                // A pattern names every object that matches, whatever the kind.
                let mut all: Vec<Obj> = found.into_iter().flat_map(|(_, h)| h).collect();
                all.sort_unstable();
                all.dedup();
                return Some(all);
            }
            // The same objects found as two kinds (a hierarchy pin and a net of one name) are
            // not two objects.
            if found.len() > 1 {
                let norm = |cx: &Self, h: &[Obj]| -> Vec<Obj> {
                    h.iter().map(|&o| cx.same_object(o)).collect()
                };
                let first = norm(self, &found[0].1);
                if found.iter().all(|(_, h)| norm(self, h) == first) {
                    found.truncate(1);
                }
            }
            if found.len() > 1 {
                let loc = self.loc(file, at);
                self.diags.push(
                    Diagnostic::new(
                        NAME_AMBIGUOUS,
                        format!(
                            "{what}: `{text}` is both a {} and a {}; write `get_{}s` or \
                             `get_{}s` to say which",
                            found[0].0.word(),
                            found[1].0.word(),
                            found[0].0.word(),
                            found[1].0.word()
                        ),
                    )
                    .at(loc),
                );
                return None;
            }
            if let Some((_, hits)) = found.pop() {
                return Some(hits);
            }
        }
        let pin = tiers.iter().any(|t| t.contains(&Want::Pin));
        self.empty(pin, what, text, file, at);
        None
    }

    /// One query. A query that ends in failure after its lookups made groups of objects to wait
    /// for its filter (a later part of it failed, or a pattern did) has no filter to say which
    /// of them it keeps: they are written down in full, as the next scope of a filter would.
    fn query(&mut self, q: &Query, file: u32, what: &str, tiers: &[&[Want]]) -> Option<Vec<Obj>> {
        let out = self.query_evaluated(q, file, what, tiers);
        if out.is_none() && !fault!(PendingLeftOnReturn) {
            self.src.settle(None);
        }
        out
    }

    #[allow(clippy::too_many_lines, reason = "one step for each part of a query")]
    fn query_evaluated(
        &mut self,
        q: &Query,
        file: u32,
        what: &str,
        tiers: &[&[Want]],
    ) -> Option<Vec<Obj>> {
        self.declared = false;
        self.const_left.clear();
        if q.regexp || q.nocase {
            let flag = match (q.regexp, q.nocase) {
                (true, true) => "-regexp and -nocase",
                (true, false) => "-regexp",
                _ => "-nocase",
            };
            let loc = self.loc(file, q.at);
            self.diags.push(
                Diagnostic::new(
                    QUERY_FLAG,
                    format!("{what}: the query uses {flag}; use the wildcards `*` and `?`"),
                )
                .at(loc),
            );
            return None;
        }
        if q.kind == Qk::LibPin {
            let loc = self.loc(file, q.at);
            self.diags.push(
                Diagnostic::new(
                    LOAD_OF_OUTSIDE_LOAD,
                    format!("{what}: a library pin (`load_of`) is a value of `set_load` only"),
                )
                .at(loc),
            );
            return None;
        }
        let want = match q.kind {
            Qk::LibPin | Qk::Design => Want::Design,
            Qk::Ports | Qk::AllInputs | Qk::AllOutputs => Want::Port,
            Qk::Pins => Want::Pin,
            Qk::Cells => Want::Cell,
            Qk::Nets => Want::Net,
            Qk::Clocks => Want::Clock,
            Qk::AllRegisters => {
                if matches!(q.reg_result, None | Some(RegisterResult::Cells)) {
                    Want::Cell
                } else {
                    Want::Pin
                }
            }
        };
        if !tiers.iter().any(|t| t.contains(&want)) {
            let loc = self.loc(file, q.at);
            self.issue_src
                .push((self.diags.len(), None, want.source_kind()));
            self.diags.push(
                Diagnostic::new(
                    WRONG_KIND,
                    format!(
                        "{what}: the query gives {}s, which the command does not take",
                        want.word()
                    ),
                )
                .at(loc),
            );
            return None;
        }
        let src_kind = if q.kind == Qk::AllRegisters {
            Some(QueryKind::Register)
        } else {
            want.source_kind()
        };
        if let Some(k) = src_kind
            && !self.src.kinds().contains(k)
        {
            let loc = self.loc(file, q.at);
            self.diags.push(
                Diagnostic::new(
                    KIND_UNSUPPORTED,
                    format!("{what}: the timing source names no {}s", want.word()),
                )
                .at(loc),
            );
            return None;
        }
        let mut out = match q.kind {
            Qk::Design => vec![Obj::Design],
            Qk::AllInputs | Qk::AllOutputs => self.all_ports(q, file)?,
            Qk::AllRegisters => self.registers(q, file, what)?,
            _ if !q.of_objects.is_empty() => self.of_objects(q, want, file, what)?,
            // Only a collection joined with names: its objects are the whole result.
            _ if q.patterns.is_empty() && !q.objects.is_empty() => Vec::new(),
            _ => self.patterns(q, want, file, what)?,
        };
        if !q.objects.is_empty() {
            out.extend(self.joined_objects(&q.objects, file, what, tiers)?);
            out.sort_unstable();
            out.dedup();
        }
        if let Some(f) = &q.filter {
            // A hierarchy pin (a net here) has no direction and no cell: the filter reads the
            // leaf pins.
            out.retain(|o| {
                !matches!(o, Obj::Hier(_)) && (o.want() != Want::Net || q.kind == Qk::Nets)
            });
            let kept = self.filter_objects(out, f, file, what, q.at);
            // The objects the lookups of this query found are those the filter kept.
            let refs: Option<Vec<ObjRef>> = kept.as_ref().map(|k| {
                k.iter()
                    .filter_map(|o| match o {
                        Obj::Src(r) => Some(*r),
                        _ => None,
                    })
                    .collect()
            });
            self.src.settle(refs.as_deref());
            out = kept?;
        }
        if out.is_empty() {
            // Every pattern was declared missing: its notes are given, the query is empty.
            if !self.declared {
                self.empty(false, what, &describe(q), file, q.at);
            }
            return None;
        }
        Some(out)
    }

    fn patterns(&mut self, q: &Query, want: Want, file: u32, what: &str) -> Option<Vec<Obj>> {
        // No pattern is the pattern `*` (SDC 2.2 p12).
        let star = ["*".to_owned()];
        let pats: &[String] = if q.patterns.is_empty() {
            &star
        } else {
            &q.patterns
        };
        let mut out = Vec::new();
        let mut ok = true;
        let src = self.src;
        for p in pats {
            // The filter of the query applies to what these lookups find, and to nothing a
            // nested query or a bare name finds: only here the lookups carry it as their guard.
            // A lookup that found nothing is logged without it (`Recording::end_guard`).
            if let Some(f) = &q.filter {
                src.begin_guard(f);
            }
            let hits = self.lookup(want, p, q.hierarchical, file, q.at);
            if q.filter.is_some() {
                src.end_guard(hits.as_ref().is_none_or(Vec::is_empty));
            }
            let hits = hits?;
            if hits.is_empty() && !self.empty(want == Want::Pin, what, p, file, q.at) {
                ok = false;
            }
            out.extend(hits);
        }
        if !ok {
            return None;
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    fn all_ports(&mut self, q: &Query, file: u32) -> Option<Vec<Obj>> {
        let input = q.kind == Qk::AllInputs;
        let ports = self.lookup(Want::Port, "*", false, file, q.at)?;
        let mut out = Vec::new();
        for o in ports {
            let Obj::Src(ObjRef::Port(p)) = o else {
                continue;
            };
            let Some(k) = self.src.port_kind(p) else {
                continue;
            };
            if matches!(
                (input, k),
                (true, InPort | InOutPort) | (false, OutPort | InOutPort)
            ) {
                out.push(o);
            }
        }
        Some(out)
    }

    fn registers(&mut self, q: &Query, file: u32, what: &str) -> Option<Vec<Obj>> {
        let filtered = !(q.reg_clocks.is_empty()
            && q.reg_rise_clocks.is_empty()
            && q.reg_fall_clocks.is_empty());
        if filtered {
            if let Some(cmd) = self.defining {
                let loc = self.loc(file, q.at);
                self.diags.push(
                    Diagnostic::new(
                        CLOCK_FILTER_DEFINES,
                        format!(
                            "{what}: `{}` selects registers by a clock, and `{cmd}` defines a \
                             clock the selection would depend on; name the pins directly",
                            describe(q)
                        ),
                    )
                    .at(loc),
                );
                return None;
            }
            if self.net.is_none() {
                // The registers of a clock come from the clock network of the whole file.
                self.restart = true;
                return None;
            }
        }
        let result = q.reg_result.unwrap_or(RegisterResult::Cells);
        let libs = if result == RegisterResult::Cells {
            None
        } else if let Some(libs) = self.libs {
            Some(libs)
        } else {
            let loc = self.loc(file, q.at);
            self.diags.push(
                Diagnostic::new(
                    LIBS_REQUIRED,
                    format!(
                        "{what}: `{}` reads the pins of the library cells and no library set \
                         was given",
                        describe(q)
                    ),
                )
                .at(loc),
            );
            return None;
        };
        let mut cells = self.find(QueryKind::Register, "*", file, q.at)?;
        if filtered {
            cells = self.filter_registers(cells, q, file, what)?;
        }
        let Some(libs) = libs else {
            return Some(cells.into_iter().map(Obj::Src).collect());
        };
        let mut out = Vec::new();
        for c in cells {
            let ObjRef::Cell(idx) = c else { continue };
            let cell_name = self.src.name(c);
            let Some(id) = self.src.lib_cell(idx) else {
                let loc = self.loc(file, q.at);
                self.diags.push(
                    Diagnostic::new(
                        REGISTER_NO_LIB_CELL,
                        format!("{what}: cell `{cell_name}` has no library cell for its pins"),
                    )
                    .at(loc),
                );
                return None;
            };
            for pin in register_pins(libs, id, result) {
                let name = crate::source::join_pin(&cell_name, &pin);
                let hits = self.find(QueryKind::Pin, &escape(&name), file, q.at)?;
                out.extend(hits.into_iter().map(Obj::Src));
            }
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    /// The clocks of the option `opt` of a register query: those that `names` match, as
    /// patterns. `None` after `TIM0201` for a name that matches no clock.
    fn filter_clocks(
        &mut self,
        names: &[String],
        opt: &str,
        file: u32,
        q: &Query,
        what: &str,
    ) -> Option<Vec<ClockId>> {
        let mut out = Vec::new();
        let mut ok = true;
        for n in names {
            let hits = self.lookup_clock(n, file, q.at)?;
            if hits.is_empty() {
                let loc = self.loc(file, q.at);
                self.diags.push(
                    Diagnostic::new(
                        QUERY_EMPTY,
                        format!("{what}: `{n}` of `{opt}` matches no clock"),
                    )
                    .at(loc),
                );
                ok = false;
            }
            out.extend(hits.into_iter().filter_map(|o| match o {
                Obj::Clock(c) => Some(c),
                Obj::Src(_) | Obj::Hier(_) | Obj::Design => None,
            }));
        }
        ok.then_some(out)
    }

    /// The registers of `cells` that the clock filters of `q` keep, in the order of `cells`.
    ///
    /// A register is reached by a clock when the clock network has the clock at a clock pin of
    /// the register (`ClockNet::pins`). The three options all have to hold, each by some clock
    /// of its list, so the options are a conjunction and the clocks of one option a union:
    ///
    /// - `-clock`: the register is reached by the clock;
    /// - `-rise_clock`: the rising edge of the clock triggers the register, or opens it if it
    ///   is a latch: the edge at the clock pin of its clock-to-output arc, in the polarity the
    ///   clock has at the pin (an inverted clock flips it);
    /// - `-fall_clock`: the same for the falling edge.
    ///
    /// A register with no clock-to-output arc has no known edge, so it is in neither of the
    /// last two. A generated clock reaches the registers behind its pins and its master does
    /// not (the network of the master stops at the pins of the generated clock). `None` after a
    /// diagnostic.
    fn filter_registers(
        &mut self,
        cells: Vec<ObjRef>,
        q: &Query,
        file: u32,
        what: &str,
    ) -> Option<Vec<ObjRef>> {
        let any = self.filter_clocks(&q.reg_clocks, "-clock", file, q, what);
        let rise = self.filter_clocks(&q.reg_rise_clocks, "-rise_clock", file, q, what);
        let fall = self.filter_clocks(&q.reg_fall_clocks, "-fall_clock", file, q, what);
        let (any, rise, fall) = (any?, rise?, fall?);
        let net = self.net?;
        let mut out = Vec::new();
        for c in cells {
            let ObjRef::Cell(idx) = c else { continue };
            if self.src.lib_cell(idx).is_none() {
                let cell_name = self.src.name(c);
                let loc = self.loc(file, q.at);
                self.diags.push(
                    Diagnostic::new(
                        REGISTER_NO_LIB_CELL,
                        format!("{what}: cell `{cell_name}` has no library cell for its pins"),
                    )
                    .at(loc),
                );
                return None;
            }
            let mut reached = Vec::new();
            for pin in self.cell_pins(idx, file, q.at)? {
                let ObjRef::Pin(p) = pin else { continue };
                let Some(v) = self.g().vertex(p) else {
                    continue;
                };
                let v = VertexId(v);
                let edges = self.trigger_edges(v);
                for &(_, clock, pol) in net.pins_at(v) {
                    // The edge of the clock at its source that triggers the pin.
                    let at_source = |e: Rf| if pol == Rf::Rise { e } else { e.flip() };
                    reached.push((
                        clock,
                        edges.iter().map(|&e| at_source(e)).collect::<Vec<_>>(),
                    ));
                }
            }
            let by = |list: &[ClockId], edge: Option<Rf>| {
                list.is_empty()
                    || reached.iter().any(|(clock, edges)| {
                        list.contains(clock) && edge.is_none_or(|e| edges.contains(&e))
                    })
            };
            if by(&any, None) && by(&rise, Some(Rf::Rise)) && by(&fall, Some(Rf::Fall)) {
                out.push(c);
            }
        }
        Some(out)
    }

    /// The edges of the clock pin `v` that start the clock-to-output arcs of its register: the
    /// rising edge for a rising-edge flop or a latch that opens when its enable rises, and so
    /// on.
    fn trigger_edges(&self, v: VertexId) -> Vec<Rf> {
        let mut out = Vec::new();
        for &a in self.g().fanout.row(v.0 as usize) {
            let ArcKind::Cell(m) = self.g().arcs.kind[a.0 as usize] else {
                continue;
            };
            let e = match lib_kind(self.g(), self.lib, m) {
                Some((LibArcKind::RisingEdge, ..)) => Rf::Rise,
                Some((LibArcKind::FallingEdge, ..)) => Rf::Fall,
                _ => continue,
            };
            if !out.contains(&e) {
                out.push(e);
            }
        }
        out
    }
}

/// The names of the pins of `id` that `result` asks for, from the `Sequential` record.
fn register_pins(libs: &LibSet, id: LibCellId, result: RegisterResult) -> Vec<String> {
    let m = libs.master(id);
    let idx: Vec<u16> = match result {
        RegisterResult::Cells => Vec::new(),
        RegisterResult::ClockPins => m
            .seq
            .as_ref()
            .and_then(|s| s.clocked_on.as_ref())
            .map(fn_pins)
            .unwrap_or_default(),
        RegisterResult::DataPins => m
            .seq
            .as_ref()
            .and_then(|s| s.next_state.as_ref())
            .map(fn_pins)
            .unwrap_or_default(),
        RegisterResult::OutputPins => (0..m.pins.len())
            .filter(|&i| m.pins[i].direction == PinDirection::Output)
            .filter_map(|i| u16::try_from(i).ok())
            .collect(),
    };
    idx.into_iter()
        .filter_map(|i| m.pins.get(usize::from(i)).map(|p| p.name.clone()))
        .collect()
}

/// The query as it reads in a message.
fn describe(q: &Query) -> String {
    let name = match q.kind {
        Qk::Ports => "get_ports",
        Qk::Pins => "get_pins",
        Qk::Cells => "get_cells",
        Qk::Nets => "get_nets",
        Qk::Clocks => "get_clocks",
        Qk::AllInputs => "all_inputs",
        Qk::AllOutputs => "all_outputs",
        Qk::AllRegisters => "all_registers",
        Qk::Design => "current_design",
        Qk::LibPin => "load_of",
    };
    let mut out = name.to_owned();
    if !q.patterns.is_empty() {
        out.push(' ');
        out.push_str(&q.patterns.join(" "));
    }
    if let Some(f) = &q.filter {
        let _ = write!(out, " -filter {{{f}}}");
    }
    for (flag, list) in [
        ("-clock", &q.reg_clocks),
        ("-rise_clock", &q.reg_rise_clocks),
        ("-fall_clock", &q.reg_fall_clocks),
    ] {
        if !list.is_empty() {
            let _ = write!(out, " {flag} {}", list.join(" "));
        }
    }
    out.push_str(match q.reg_result {
        None | Some(RegisterResult::Cells) => "",
        Some(RegisterResult::DataPins) => " -data_pins",
        Some(RegisterResult::ClockPins) => " -clock_pins",
        Some(RegisterResult::OutputPins) => " -output_pins",
    });
    out
}
