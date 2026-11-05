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
use sc_io::glob::Pattern;

use crate::source::{ObjKinds, ObjRef, ObjectIndex, PinKind, QueryKind, SrcPin};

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

/// An object index that writes down the lookups made through it.
pub(super) struct Recording<'a> {
    inner: &'a dyn ObjectIndex,
    log: Mutex<QueryLog>,
}

impl<'a> Recording<'a> {
    pub(super) fn new(inner: &'a dyn ObjectIndex) -> Self {
        Recording {
            inner,
            log: Mutex::new(QueryLog::default()),
        }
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
        let found = self.inner.find(kind, pattern, budget)?;
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(kind, pattern, &found);
        Ok(found)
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
