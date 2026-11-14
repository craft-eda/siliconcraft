//! The filter of the Layers tab: it matches layer, kind and rule names with the one fuzzy matcher
//! of names (`sc_core::fuzzy`, as `design.find` and the hierarchy filter: the characters of a term
//! in order, so `mt1` finds `metal1`). A group whose title matches in one run shows all its rows (see
//! [`title_hit`]); a row shown because only a kind matches is open with the matching kinds only.

use sc_core::fuzzy::Fuzzy;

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

/// True when `name` holds one of `terms` (the one fuzzy matcher of names).
#[must_use]
pub fn hit(terms: &[String], name: &str) -> bool {
    terms
        .iter()
        .filter_map(|t| Fuzzy::new(t))
        .any(|mut f| f.score(name).is_some())
}

/// True when a term matches the group title `title` in one run (the positions the one matcher
/// returns are neighbours, so `place` or `ment` on `Placement`): the whole group is then shown. A
/// scattered match (`met` on `Placement`) shows only the rows that match themselves.
#[must_use]
pub fn title_hit(terms: &[String], title: &str) -> bool {
    terms
        .iter()
        .filter_map(|t| Fuzzy::new(t).and_then(|mut f| f.positions(title)))
        .any(|(_, pos)| pos.windows(2).all(|w| w[1] == w[0] + 1))
}

/// The byte ranges of `name` of the characters the terms matched, for the highlight;
/// non-overlapping, ascending.
#[must_use]
pub fn ranges(terms: &[String], name: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for t in terms {
        if let Some((_, pos)) = Fuzzy::new(t).and_then(|mut f| f.positions(name)) {
            out.extend(sc_core::fuzzy::byte_ranges(name, &pos));
        }
    }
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

impl LayerState {
    #[must_use]
    pub fn filtering(&self) -> bool {
        !terms(&self.q).is_empty()
    }

    /// The rows the panel shows now, in order.
    #[must_use]
    pub fn shown(&self) -> Vec<Shown> {
        let t = terms(&self.q);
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
            let group_hit = title_hit(&t, g.id.title());
            for i in &g.items {
                let name_hit = group_hit || hit(&t, &i.name);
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

fn kind_hits(t: &[String], i: &Item) -> Vec<usize> {
    i.subs
        .iter()
        .enumerate()
        .filter(|(_, s)| hit(t, &s.name))
        .map(|(n, _)| n)
        .collect()
}
