//! The filter of the Layers tab: it matches layer, kind and rule names. A group whose title
//! matches shows all its rows; a row shown because only a kind matches is open with the matching
//! kinds only.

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

/// The terms of a filter text: split at commas and spaces, lower case, empty ones dropped.
#[must_use]
pub fn terms(q: &str) -> Vec<String> {
    q.split([',', ' '])
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect()
}

/// True when `name` contains one of `terms`.
#[must_use]
pub fn hit(terms: &[String], name: &str) -> bool {
    let n = name.to_lowercase();
    terms.iter().any(|t| n.contains(t.as_str()))
}

/// The byte ranges of `name` that match a term, for the highlight; non-overlapping, ascending.
#[must_use]
pub fn ranges(terms: &[String], name: &str) -> Vec<(usize, usize)> {
    let low = name.to_lowercase();
    if low.len() != name.len() {
        return Vec::new();
    }
    let mut out: Vec<(usize, usize)> = Vec::new();
    for t in terms {
        let mut at = 0;
        while let Some(p) = low[at..].find(t.as_str()) {
            out.push((at + p, at + p + t.len()));
            at += p + t.len();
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
            let group_hit = hit(&t, g.id.title());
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
