//! The scope tree: the one type of the logical instance tree of a design.
//!
//! A scope is one instance of the tree of a design, the top included (scope 0). The Bit IR
//! of an inlined body, the mapper and `design.flatten` all describe the tree with it, and the
//! hierarchy record of the database is built from it, so no producer has a private shape.
//!
//! Each scope has a [`ScopeState`] that says what the record holds of its border:
//! [`ScopeState::Dissolved`] has none (the objects of the scope live in the body that holds it
//! and nothing is left of the boundary), [`ScopeState::Kept`] has its border listed (every
//! port, pin and net), so the scope can be written back as a module. The top is always kept.

use std::fmt;

use crate::hier_name::{self, HierPath, SegError};

/// Marks "no parent" in the stored rows (the parent of scope 0).
pub const NO_PARENT: u32 = u32::MAX;

/// What the record holds of the border of a scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ScopeState {
    /// No border: the scope was inlined, and no port, pin or net of it is listed.
    Dissolved,
    /// The border is listed: every port, pin and net of the scope.
    Kept,
}

/// One scope of a [`ScopeTree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeRow {
    /// The scope of the parent instance, [`NO_PARENT`] for scope 0.
    pub parent: u32,
    /// The instance name in the parent (any text for scope 0, which has no instance name).
    pub name: String,
    /// The module the scope is an instance of (empty when the producer does not say).
    pub module: String,
    /// What the record holds of its border.
    pub state: ScopeState,
}

/// Why a list of rows is no scope tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeError {
    /// There are no rows.
    Empty,
    /// Scope 0 has a parent, is dissolved, or a later scope has no smaller scope as parent.
    Parent {
        /// The scope.
        scope: usize,
    },
    /// The instance name of a scope is no path segment.
    Name {
        /// The scope.
        scope: usize,
        /// Why.
        why: SegError,
    },
}

impl fmt::Display for ScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("a scope tree needs the top scope"),
            Self::Parent { scope } => write!(
                f,
                "scope {scope} has no valid parent (scope 0 is the kept top, a later scope has a smaller scope as parent)"
            ),
            Self::Name { scope, why } => write!(f, "scope {scope}: {why}"),
        }
    }
}

impl std::error::Error for ScopeError {}

/// The scopes of a design in depth-first order, parents first. Scope 0 is the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeTree {
    rows: Vec<ScopeRow>,
    paths: Vec<HierPath>,
}

impl ScopeTree {
    /// The tree of `rows`, with the path of each scope.
    ///
    /// # Errors
    /// [`ScopeError`] for no rows, a bad parent or state, or a name that is no segment.
    pub fn new(rows: Vec<ScopeRow>) -> Result<ScopeTree, ScopeError> {
        if rows.is_empty() {
            return Err(ScopeError::Empty);
        }
        let mut paths: Vec<HierPath> = Vec::with_capacity(rows.len());
        for (k, r) in rows.iter().enumerate() {
            if k == 0 {
                if r.parent != NO_PARENT || r.state != ScopeState::Kept {
                    return Err(ScopeError::Parent { scope: 0 });
                }
                paths.push(HierPath::root());
                continue;
            }
            let Some(parent) = paths.get(r.parent as usize) else {
                return Err(ScopeError::Parent { scope: k });
            };
            let seg = hier_name::seg(&r.name).map_err(|why| ScopeError::Name { scope: k, why })?;
            let path = parent.join(seg);
            paths.push(path);
        }
        Ok(ScopeTree { rows, paths })
    }

    /// The scopes, scope 0 first.
    #[must_use]
    pub fn rows(&self) -> &[ScopeRow] {
        &self.rows
    }

    /// The instance path of each scope, the root for scope 0.
    #[must_use]
    pub fn paths(&self) -> &[HierPath] {
        &self.paths
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(parent: u32, name: &str, state: ScopeState) -> ScopeRow {
        ScopeRow {
            parent,
            name: name.to_owned(),
            module: "m".to_owned(),
            state,
        }
    }

    #[test]
    fn a_tree_has_the_path_of_each_scope() {
        let t = ScopeTree::new(vec![
            row(NO_PARENT, "", ScopeState::Kept),
            row(0, "u1", ScopeState::Dissolved),
            row(1, "g[0].v", ScopeState::Kept),
        ])
        .unwrap();
        let paths: Vec<&str> = t.paths().iter().map(hier_name::HierPath::as_flat).collect();
        assert_eq!(paths, ["", "u1", "u1/g[0].v"]);
        assert_eq!(t.rows()[1].state, ScopeState::Dissolved);
    }

    #[test]
    fn a_bad_tree_is_refused_with_its_scope() {
        assert_eq!(ScopeTree::new(Vec::new()), Err(ScopeError::Empty));
        // The top is kept and has no parent.
        let e = ScopeTree::new(vec![row(NO_PARENT, "", ScopeState::Dissolved)]);
        assert_eq!(e, Err(ScopeError::Parent { scope: 0 }));
        // A parent must come first.
        let e = ScopeTree::new(vec![
            row(NO_PARENT, "", ScopeState::Kept),
            row(2, "a", ScopeState::Kept),
        ]);
        assert_eq!(e, Err(ScopeError::Parent { scope: 1 }));
        // A name is one segment.
        let e = ScopeTree::new(vec![
            row(NO_PARENT, "", ScopeState::Kept),
            row(0, "a/b", ScopeState::Kept),
        ]);
        assert_eq!(
            e,
            Err(ScopeError::Name {
                scope: 1,
                why: SegError::Separator {
                    seg: "a/b".to_owned()
                }
            })
        );
        assert!(e.unwrap_err().to_string().starts_with("scope 1: "));
    }
}
