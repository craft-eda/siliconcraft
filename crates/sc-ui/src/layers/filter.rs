//! The filter of the Layers tab: it matches layer, kind and rule names with the one fuzzy matcher
//! of names (`craft_core::fuzzy`, as `design.find` and the hierarchy filter: the characters of a term
//! in order, so `mt1` finds `metal1`). A group whose title matches in one run shows all its rows (see
//! [`Terms::title_hit`]); a row shown because only a kind matches is open with the matching kinds only.

use std::sync::{Arc, Mutex};

use craft_core::fuzzy::Fuzzy;

use super::{GroupId, Item, LayerState};

/// A row the panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub id: String,
    pub group: GroupId,
    /// The name of the row matches (or no filter): all kinds can be shown when it is open.
    pub name_match: bool,
    /// With a filter and no name match: the kinds that match.
    pub kinds: Vec<usize>,
}

impl Shown {
    /// The row is open because a kind matched.
    #[must_use]
    pub fn forced_open(&self) -> bool {
        !self.kinds.is_empty()
    }
}

/// The terms of a filter text: split at commas and spaces, empty ones dropped. A term in lower case
/// ignores case (smart case of the matcher).
#[must_use]
pub fn terms(q: &str) -> Vec<String> {
    q.split([',', ' '])
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect()
}

#[cfg(test)]
thread_local! {
    /// How many matchers the filters of this thread made, for the test that they are made once
    /// per filter text.
    pub(crate) static MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The matchers of the terms of one filter text, made once for the text (a matcher holds a
/// scratch space of about 135 kB, so it is never made per name or per frame).
pub struct Terms {
    text: String,
    matchers: Mutex<Vec<Fuzzy>>,
}

impl std::fmt::Debug for Terms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terms")
            .field("text", &self.text)
            .finish_non_exhaustive()
    }
}

impl Default for Terms {
    fn default() -> Self {
        Terms::new("")
    }
}

impl Terms {
    /// The matchers of the terms of `q`.
    #[must_use]
    pub fn new(q: &str) -> Terms {
        let matchers: Vec<Fuzzy> = terms(q).iter().filter_map(|t| Fuzzy::new(t)).collect();
        #[cfg(test)]
        MADE.with(|m| m.set(m.get() + matchers.len()));
        Terms {
            text: q.to_owned(),
            matchers: Mutex::new(matchers),
        }
    }

    fn each<R>(&self, f: impl FnOnce(&mut [Fuzzy]) -> R) -> R {
        let mut held = self
            .matchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut held)
    }

    /// No term: the filter shows everything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.each(|m| m.is_empty())
    }

    /// True when `name` holds one of the terms (the one fuzzy matcher of names).
    #[must_use]
    pub fn hit(&self, name: &str) -> bool {
        self.each(|m| m.iter_mut().any(|f| f.score(name).is_some()))
    }

    /// True when a term matches the group title `title` in one run (the positions the one matcher
    /// returns are neighbours, so `place` or `ment` on `Placement`): the whole group is then shown.
    /// A scattered match (`met` on `Placement`) shows only the rows that match themselves.
    #[must_use]
    pub fn title_hit(&self, title: &str) -> bool {
        self.each(|m| {
            m.iter_mut()
                .filter_map(|f| f.positions(title))
                .any(|(_, pos)| pos.windows(2).all(|w| w[1] == w[0] + 1))
        })
    }

    /// The byte ranges of `name` of the characters the terms matched, for the highlight;
    /// non-overlapping, ascending.
    #[must_use]
    pub fn ranges(&self, name: &str) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = self.each(|m| {
            m.iter_mut()
                .filter_map(|f| f.positions(name))
                .flat_map(|(_, pos)| craft_core::fuzzy::byte_ranges(name, &pos))
                .collect()
        });
        out.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for r in out {
            match merged.last_mut() {
                Some(l) if r.0 <= l.1 => l.1 = l.1.max(r.1),
                _ => merged.push(r),
            }
        }
        merged
    }
}

/// The matchers of the filter text of a [`LayerState`], made again only when the text changes.
/// Not part of the state: two states with the same text are equal, and a copy starts empty.
#[derive(Default)]
pub struct Matchers(Mutex<Option<Arc<Terms>>>);

impl std::fmt::Debug for Matchers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Matchers")
    }
}

impl Clone for Matchers {
    fn clone(&self) -> Self {
        Matchers::default()
    }
}

impl PartialEq for Matchers {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl LayerState {
    #[must_use]
    pub fn filtering(&self) -> bool {
        !terms(&self.q).is_empty()
    }

    /// The matchers of the filter text, made once per text.
    #[must_use]
    pub fn terms(&self) -> Arc<Terms> {
        let mut held = self
            .matchers
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match held.as_ref() {
            Some(t) if t.text == self.q => Arc::clone(t),
            _ => {
                let t = Arc::new(Terms::new(&self.q));
                *held = Some(Arc::clone(&t));
                t
            }
        }
    }

    /// The rows the panel shows now, in order.
    #[must_use]
    pub fn shown(&self) -> Vec<Shown> {
        let t = self.terms();
        let mut out = Vec::new();
        for g in &self.groups {
            if t.is_empty() {
                if g.open {
                    out.extend(g.items.iter().map(|i| Shown {
                        id: i.id.clone(),
                        group: g.id,
                        name_match: true,
                        kinds: Vec::new(),
                    }));
                }
                continue;
            }
            let group_hit = t.title_hit(g.id.title());
            for i in &g.items {
                let name_hit = group_hit || t.hit(&i.name);
                let kinds: Vec<usize> = if name_hit {
                    Vec::new()
                } else {
                    kind_hits(&t, i)
                };
                if name_hit || !kinds.is_empty() {
                    out.push(Shown {
                        id: i.id.clone(),
                        group: g.id,
                        name_match: name_hit,
                        kinds,
                    });
                }
            }
        }
        out
    }

    /// The ids of the rows the filter matches; every row without a filter. Show and Hide act on
    /// these.
    #[must_use]
    pub fn matching(&self) -> Vec<String> {
        if !self.filtering() {
            return self
                .groups
                .iter()
                .flat_map(|g| g.items.iter().map(|i| i.id.clone()))
                .collect();
        }
        self.shown().into_iter().map(|s| s.id).collect()
    }

    /// Show all (`on`) or Hide all on the matching rows.
    pub fn show_all(&mut self, on: bool) {
        self.restore();
        for id in self.matching() {
            self.set_visible(&id, on);
        }
        self.preset = None;
    }

    fn set_visible(&mut self, id: &str, on: bool) {
        if id == "pl.pins" {
            self.push_pins(Some(on), None);
            return;
        }
        if let Some(i) = self.item_mut(id) {
            i.v = on;
        }
    }
}

fn kind_hits(t: &Terms, i: &Item) -> Vec<usize> {
    i.subs
        .iter()
        .enumerate()
        .filter(|(_, s)| t.hit(&s.name))
        .map(|(n, _)| n)
        .collect()
}
