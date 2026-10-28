//! Object queries: resolving the stored `ObjSpec` of a command against the clocks defined so
//! far and the names of the timing source.
//!
//! Wildcards are `*` and `?` (SDC 2.2 p12), matched by `sc_io::glob`. Without `-hierarchical` a
//! pattern is matched as text against the full flat name, so `u1*` matches `u1/u2/x`; with it,
//! the pattern is matched against the last level of the name, at any level. SDC 2.2 lists
//! `-hierarchical` (Table 4, p16 and p17) without saying how it searches, so this rule is the
//! timer's own. A net is found by the flat name of every net that joined into it and reported
//! once. Hierarchical pins and cells are not objects.

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::constraints::{ObjSpec, Query, QueryKind as Qk, RegisterResult, SrcSpan};
use sc_db::library::{FnVar, Function, PinDirection};
use sc_io::glob::Pattern;

use super::Cx;
use super::units::span;
use crate::codes::{
    CMD_NOT_YET, KIND_UNSUPPORTED, LIBS_REQUIRED, LOOKUP_BUDGET, NAME_AMBIGUOUS, QUERY_EMPTY,
    QUERY_FLAG, REGISTER_NO_LIB_CELL, WRONG_KIND,
};
use crate::source::PinKind::{InOutPort, InPort, OutPort};
use crate::source::{ObjRef, QueryKind};
use crate::types::ClockId;

/// A kind of object a command accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Want {
    Clock,
    Port,
    Pin,
    Cell,
    Net,
}

impl Want {
    fn word(self) -> &'static str {
        match self {
            Want::Clock => "clock",
            Want::Port => "port",
            Want::Pin => "pin",
            Want::Cell => "cell",
            Want::Net => "net",
        }
    }

    fn source_kind(self) -> Option<QueryKind> {
        match self {
            Want::Clock => None,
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
    Src(ObjRef),
}

impl Obj {
    pub(super) fn want(self) -> Want {
        match self {
            Obj::Clock(_) => Want::Clock,
            Obj::Src(ObjRef::Port(_)) => Want::Port,
            Obj::Src(ObjRef::Pin(_)) => Want::Pin,
            Obj::Src(ObjRef::Cell(_)) => Want::Cell,
            Obj::Src(ObjRef::Net(_)) => Want::Net,
        }
    }
}

/// Backslashes before the characters of `text` that are wildcards, so that it matches itself.
fn escape(text: &str) -> String {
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

impl Cx<'_> {
    fn loc(&self, file: u32, at: SrcSpan) -> sc_api::diag::Location {
        span(self.cons, file, at)
    }

    /// Reports a spent lookup budget (`TIM0107`) for the pattern `text` at `at`.
    fn budget_spent(&mut self, text: &str, file: u32, at: SrcSpan) {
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
        let pat = Pattern::parse(text);
        match self.src.find(kind, &pat, &mut self.budget) {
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
            .map(|p| format!("{cell_name}/{}", p.name))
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
        let mut hits = self.find(kind, text, file, at)?;
        if hier {
            hits.extend(self.find(kind, &format!("*/{text}"), file, at)?);
            hits.sort_unstable();
            hits.dedup();
            // Without a `/` in the pattern it must match the last level of a name.
            if !text.contains('/') {
                let pat = Pattern::parse(text);
                let mut kept = Vec::new();
                for o in hits {
                    let mut hit = false;
                    for n in self.src.all_names(o) {
                        let last = n.rsplit('/').next().unwrap_or(&n);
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
            }
        }
        Some(hits.into_iter().map(Obj::Src).collect())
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

    fn empty(&mut self, what: &str, text: &str, file: u32, at: SrcSpan) {
        let loc = self.loc(file, at);
        self.diags.push(
            Diagnostic::new(
                QUERY_EMPTY,
                format!("{what}: `{text}` matches no object the command accepts"),
            )
            .at(loc),
        );
    }

    /// Resolves one object argument. `what` names the argument for messages, `tiers` lists the
    /// kinds the command accepts: the kinds of one tier have the same priority (a bare name
    /// that matches two of them is `TIM0204`), and a later tier is read only when the earlier
    /// ones find nothing. The result is sorted and has no duplicates.
    ///
    /// # Errors
    /// Returns `None` after a diagnostic: `TIM0201` for a pattern or name that finds nothing,
    /// `TIM0202` for `-regexp` and `-nocase`, `TIM0204`, `TIM0216` for a kind the command does
    /// not accept, `TIM0217` for a kind the source cannot answer, `TIM0107` and `TIM0203`.
    pub(super) fn objects(
        &mut self,
        spec: &ObjSpec,
        file: u32,
        what: &str,
        tiers: &[&[Want]],
    ) -> Option<Vec<Obj>> {
        match spec {
            ObjSpec::Query(q) => self.query(q, file, what, tiers),
            ObjSpec::Name { text, at } => self.bare(text, *at, file, what, tiers),
        }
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
            match self.objects(s, file, what, tiers) {
                Some(v) => out.extend(v),
                None => ok = false,
            }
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
        let lit = escape(text);
        for tier in tiers {
            let mut found: Vec<(Want, Vec<Obj>)> = Vec::new();
            for &w in *tier {
                if let Some(k) = w.source_kind()
                    && !self.src.kinds().contains(k)
                {
                    continue;
                }
                let hits = self.lookup(w, &lit, false, file, at)?;
                if !hits.is_empty() {
                    found.push((w, hits));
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
        self.empty(what, text, file, at);
        None
    }

    fn query(&mut self, q: &Query, file: u32, what: &str, tiers: &[&[Want]]) -> Option<Vec<Obj>> {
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
        let want = match q.kind {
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
        let out = match q.kind {
            Qk::AllInputs | Qk::AllOutputs => self.all_ports(q, file)?,
            Qk::AllRegisters => self.registers(q, file, what)?,
            _ => self.patterns(q, want, file, what)?,
        };
        if out.is_empty() {
            self.empty(what, &describe(q), file, q.at);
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
        for p in pats {
            let hits = self.lookup(want, p, q.hierarchical, file, q.at)?;
            if hits.is_empty() {
                self.empty(what, p, file, q.at);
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
        if !q.reg_clocks.is_empty() {
            let loc = self.loc(file, q.at);
            self.diags.push(
                Diagnostic::new(
                    CMD_NOT_YET,
                    format!(
                        "{what}: `all_registers` with a clock filter needs the clock network, \
                         which issue #201 adds"
                    ),
                )
                .at(loc),
            );
            return None;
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
        let cells = self.find(QueryKind::Register, "*", file, q.at)?;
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
                let name = format!("{cell_name}/{pin}");
                let hits = self.find(QueryKind::Pin, &escape(&name), file, q.at)?;
                out.extend(hits.into_iter().map(Obj::Src));
            }
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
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
    };
    if q.patterns.is_empty() {
        name.to_owned()
    } else {
        format!("{name} {}", q.patterns.join(" "))
    }
}
