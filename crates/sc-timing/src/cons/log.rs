//! The queries of a resolution, and the objects they found: what a topology edit is checked
//! against to tell whether the resolved constraints stay as they are.
//!
//! `Recording` wraps the object index of a source while [`resolve`](super::resolve) runs and
//! writes down every lookup (the kind and the text of its pattern) and every object a lookup
//! returned. Every query of every command ends in such a lookup, so the log holds the exact
//! names and the patterns of all commands, also those that found nothing (a bare name tries
//! several kinds in turn).
//!
//! A topology edit adds or removes instances and nets and connects pins otherwise. The
//! resolved constraints change only when
//!
//! - a name the edit adds or removes matches a lookup of its kind ([`QueryLog::names_hit`]),
//! - an object the edit removes is one a lookup returned, or
//! - a net the edit touches (a pin on it was added, removed or moved) is one a lookup returned:
//!   a net stands for its driver and its sinks in a `-through` list, and a net of
//!   `set_ideal_network` for the network behind its driver ([`QueryLog::lists`]).
//!
//! A pin a lookup returned that is connected otherwise does not change the resolution by
//! itself: a list holds its vertex, which a topology edit keeps.
//!
//! Memory: one entry per lookup of the constraint files (the text of its pattern, once) and one
//! per object the lookups returned (twelve bytes), so at most the constraint commands plus the
//! objects of the design. The log is made at a build and lives as long as the resolution it
//! belongs to.

use std::collections::BTreeSet;
use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_text::glob::Pattern;

use crate::source::{HierPin, ObjKinds, ObjRef, ObjectIndex, PinKind, QueryKind, SrcPin};

/// Glob steps one name may spend against all patterns of the log. A name that spends them is
/// taken to match, which builds the resolution again.
const NAME_STEPS: u64 = 1 << 20;

/// The lookups of a resolution and the objects they returned.
#[derive(Clone, Debug, Default)]
pub struct QueryLog {
    /// The lookups by an exact name, as `(kind, name)`.
    exact: BTreeSet<(QueryKind, String)>,
    /// The lookups by a pattern with a wildcard, as `(kind, pattern text)`, once each.
    globs: BTreeSet<(QueryKind, String)>,
    /// The patterns of `globs`, parsed, in the order of `globs`.
    parsed: Vec<(QueryKind, Pattern)>,
    /// The objects the lookups returned.
    found: BTreeSet<ObjRef>,
    /// A query read the connectivity (`-of_objects`, `-filter`): any edit of the topology can
    /// change the result.
    relational: bool,
}

impl QueryLog {
    fn record(&mut self, kind: QueryKind, pattern: &Pattern, found: &[ObjRef]) {
        match pattern.literal() {
            Some(name) => {
                self.exact.insert((kind, name));
            }
            None => {
                if self.globs.insert((kind, pattern.as_str().to_owned())) {
                    self.parsed.push((kind, Pattern::parse(pattern.as_str())));
                }
            }
        }
        self.found.extend(found.iter().copied());
    }

    /// Whether a lookup of `kind` could find an object named `name`. Counts the name in
    /// `visited`.
    #[must_use]
    pub fn names_hit(&self, kind: QueryKind, name: &str, visited: &mut u64) -> bool {
        *visited += 1;
        if self.exact.contains(&(kind, name.to_owned())) {
            return true;
        }
        let mut steps = NAME_STEPS;
        self.parsed
            .iter()
            .filter(|(k, _)| *k == kind)
            .any(|(_, p)| p.matches(name, &mut steps).unwrap_or(true))
    }

    /// Whether a query read the connectivity of the netlist.
    #[must_use]
    pub fn relational(&self) -> bool {
        self.relational
    }

    /// Whether a lookup returned `obj`.
    #[must_use]
    pub fn lists(&self, obj: ObjRef) -> bool {
        self.found.contains(&obj)
    }

    /// The flat nets the lookups returned, ascending.
    pub fn nets(&self) -> impl Iterator<Item = u32> + '_ {
        self.found.iter().filter_map(|o| match o {
            ObjRef::Net(f) => Some(*f),
            _ => None,
        })
    }

    /// Gives the flat nets the lookups returned their new indices: `map` has the new index of
    /// each old one, or `NONE` (`u32::MAX`) for a net that is gone. One pass over the objects.
    pub fn renumber_nets(&mut self, map: &[u32]) {
        self.found = std::mem::take(&mut self.found)
            .into_iter()
            .filter_map(|o| match o {
                ObjRef::Net(f) => map
                    .get(f as usize)
                    .copied()
                    .filter(|&x| x != u32::MAX)
                    .map(ObjRef::Net),
                other => Some(other),
            })
            .collect();
    }

    /// The number of lookups and of objects the log holds, for its memory bound.
    #[must_use]
    pub fn sizes(&self) -> (usize, usize) {
        (self.exact.len() + self.globs.len(), self.found.len())
    }
}

/// An object index that writes down the lookups made through it, and gives the answer of a
/// lookup it has made already without matching again: the walks over the commands, and the
/// commands themselves, repeat the same queries.
pub(super) struct Recording<'a> {
    inner: &'a dyn ObjectIndex,
    log: Mutex<QueryLog>,
    /// The answers by kind and pattern text; a hierarchy pin lookup has its own.
    answers: Mutex<std::collections::HashMap<(QueryKind, String, bool), Vec<ObjRef>>>,
    /// The answers of the hierarchy pin lookups by pattern text.
    hier_answers: Mutex<std::collections::HashMap<String, Vec<HierPin>>>,
}

impl<'a> Recording<'a> {
    pub(super) fn new(inner: &'a dyn ObjectIndex) -> Self {
        Recording {
            inner,
            log: Mutex::new(QueryLog::default()),
            answers: Mutex::new(std::collections::HashMap::new()),
            hier_answers: Mutex::new(std::collections::HashMap::new()),
        }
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
        *budget = budget.checked_sub(1).ok_or_else(|| {
            Diagnostic::new(
                crate::codes::LOOKUP_BUDGET,
                format!(
                    "matching the pattern `{}` took more steps than the budget of the lookup \
                     allows",
                    key.1
                ),
            )
        })?;
        Ok(Some(found.clone()))
    }

    fn remember(&self, key: (QueryKind, String, bool), found: &[ObjRef]) {
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, found.to_vec());
    }

    pub(super) fn mark_relational(&self) {
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .relational = true;
    }

    pub(super) fn into_log(self) -> QueryLog {
        self.log
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        if let Some(found) = self.answered(&key, budget)? {
            return Ok(found);
        }
        let found = self.inner.find(kind, pattern, budget)?;
        self.remember(key, &found);
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(kind, pattern, &found);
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
        if let Some(found) = known {
            *budget = budget.checked_sub(1).ok_or_else(|| {
                Diagnostic::new(
                    crate::codes::LOOKUP_BUDGET,
                    format!(
                        "matching the pattern `{key}` took more steps than the budget of the \
                         lookup allows"
                    ),
                )
            })?;
            return Ok(found);
        }
        let found = self.inner.hier_pins(pattern, budget)?;
        self.hier_answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, found.clone());
        // A hierarchy pin is a pin of the constraints: the lookup is logged as a pin lookup,
        // and the log holds the net each one stands for.
        let nets: Vec<ObjRef> = found.iter().map(|h| ObjRef::Net(h.net)).collect();
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(QueryKind::Pin, pattern, &nets);
        Ok(found)
    }

    fn hier_far(&self, pin: &HierPin) -> Result<crate::source::Far, String> {
        let far = self.inner.hier_far(pin)?;
        // The answer reads the nets between a listed sink and the net of the pin: an edit of
        // one of them builds the resolution again.
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .found
            .extend(far.nets.iter().map(|&n| ObjRef::Net(n)));
        Ok(far)
    }

    fn dissolved_pin_scope(&self, pattern: &Pattern) -> Option<String> {
        self.inner.dissolved_pin_scope(pattern)
    }

    fn boundary_output_net(&self, out: SrcPin) -> Option<u32> {
        self.inner.boundary_output_net(out)
    }

    fn pins_chosen_before(&self, file: u32) -> bool {
        self.inner.pins_chosen_before(file)
    }

    fn boundary_input_net(&self, out: SrcPin) -> Option<Option<u32>> {
        let net = self.inner.boundary_input_net(out)?;
        // The resolution read the net on the input of the buffer (a constant on it drops the
        // pin, `TIM0242`): an edit that touches the net builds the resolution again.
        if let Some(n) = net {
            self.log
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .found
                .insert(ObjRef::Net(n));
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
        let rec = Recording::new(&inner);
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
        let log = rec.into_log();
        assert_eq!(log.sizes().0, 3);
        // A repeat with no step left is the error of the budget.
        let rec = Recording::new(&inner);
        let mut budget = 10;
        rec.find(QueryKind::Pin, &p, &mut budget).unwrap();
        let e = rec.find(QueryKind::Pin, &p, &mut budget).unwrap_err();
        assert_eq!(e.code().as_str(), crate::codes::LOOKUP_BUDGET.as_str());
    }
}
