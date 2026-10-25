//! Name and hierarchical path interning.

use crate::id::{NameId, PathId};
use std::collections::HashMap;
use std::sync::Arc;

/// Resolves a [`NameId`] to its text.
pub trait NameLookup {
    /// The text of `id`.
    fn name(&self, id: NameId) -> &str;
}

/// Interns names. Text is stored verbatim, including escapes and bus bits.
#[derive(Default, Debug)]
pub struct NameInterner {
    names: Vec<Arc<str>>,
    ids: HashMap<Arc<str>, NameId>,
}

impl NameInterner {
    /// An empty interner.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the ID of `s`, adding it when new.
    ///
    /// # Panics
    /// Panics when more than `u32::MAX` names are interned.
    pub fn intern(&mut self, s: &str) -> NameId {
        if let Some(&id) = self.ids.get(s) {
            return id;
        }
        let Ok(raw) = u32::try_from(self.names.len()) else {
            panic!("too many names");
        };
        let id = NameId::new(raw);
        let text: Arc<str> = Arc::from(s);
        self.names.push(Arc::clone(&text));
        self.ids.insert(text, id);
        id
    }

    /// The text of `id`.
    ///
    /// # Panics
    /// Panics when `id` was not produced by this interner.
    #[must_use]
    pub fn get(&self, id: NameId) -> &str {
        &self.names[id.index()]
    }

    /// The number of interned names.
    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// True when no name is interned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

impl NameLookup for NameInterner {
    fn name(&self, id: NameId) -> &str {
        self.get(id)
    }
}

/// Interns hierarchical paths as (parent, leaf) pairs.
#[derive(Default, Debug)]
pub struct PathInterner {
    nodes: Vec<(Option<PathId>, NameId)>,
    ids: HashMap<(Option<PathId>, NameId), PathId>,
}

impl PathInterner {
    /// An empty interner.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the ID of the path `parent` + `leaf`, adding it when new.
    ///
    /// # Panics
    /// Panics when more than `u32::MAX` paths are interned.
    pub fn intern(&mut self, parent: Option<PathId>, leaf: NameId) -> PathId {
        if let Some(&id) = self.ids.get(&(parent, leaf)) {
            return id;
        }
        let Ok(raw) = u32::try_from(self.nodes.len()) else {
            panic!("too many paths");
        };
        let id = PathId::new(raw);
        self.nodes.push((parent, leaf));
        self.ids.insert((parent, leaf), id);
        id
    }

    /// Joins the names along the path with `sep`, root first.
    ///
    /// # Panics
    /// Panics when `id` was not produced by this interner.
    #[must_use]
    pub fn render(&self, id: PathId, names: &impl NameLookup, sep: char) -> String {
        let mut leaves = Vec::new();
        let mut cur = Some(id);
        while let Some(p) = cur {
            let (parent, leaf) = self.nodes[p.index()];
            leaves.push(names.name(leaf));
            cur = parent;
        }
        let mut out = String::new();
        for (i, leaf) in leaves.iter().rev().enumerate() {
            if i > 0 {
                out.push(sep);
            }
            out.push_str(leaf);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_is_idempotent() {
        let mut n = NameInterner::new();
        let a = n.intern("\\a[0] ");
        let b = n.intern("\\a[0] ");
        assert_eq!(a, b);
        assert_eq!(n.get(a), "\\a[0] ");
        assert_eq!(n.len(), 1);
        assert!(!n.is_empty());
    }

    #[test]
    fn path_render() {
        let mut n = NameInterner::new();
        let mut p = PathInterner::new();
        let top = p.intern(None, n.intern("top"));
        let u1 = p.intern(Some(top), n.intern("u1"));
        let esc = p.intern(Some(u1), n.intern("\\esc "));
        assert_eq!(p.render(esc, &n, '/'), "top/u1/\\esc ");
    }

    #[test]
    fn path_render_root_only() {
        let mut n = NameInterner::new();
        let mut p = PathInterner::new();
        let top = p.intern(None, n.intern("top"));
        assert_eq!(p.render(top, &n, '/'), "top");
    }

    #[test]
    fn path_intern_is_idempotent() {
        let mut n = NameInterner::new();
        let mut p = PathInterner::new();
        let top = n.intern("top");
        assert_eq!(p.intern(None, top), p.intern(None, top));
    }
}
