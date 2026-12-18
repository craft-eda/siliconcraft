//! The scopes of a flat body in the netlist: the path of each scope, the name of a cell made in
//! a scope and the scope tree of a region read back from the netlist.
//!
//! The inline of `hier.mode = flat` keeps the instance tree as the scope tree of the body.
//! Every name here is built and split through [`sc_core::hier_name`]: a path is a [`HierPath`],
//! the name of an object of a scope is [`HierPath::object`], and the scope of a flat name is the
//! scope part of [`sc_core::hier_name::split_leaf`], so no code splits a name at a separator by hand.

use std::collections::BTreeSet;

use sc_bit::{BModuleId, BitIr};
use sc_core::hier_name::HierPath;
use sc_core::id::ScopeId;
use sc_core::names::NameLookup;
use sc_db::Design;

/// The instance path of each scope of module `m`, from its scope tree: the root is scope 0.
/// Empty when the module has no tree or a name of it is no path segment.
#[must_use]
pub(super) fn scope_paths(ir: &BitIr, m: BModuleId) -> Vec<HierPath> {
    ir.scope_table(m)
        .map_or_else(Vec::new, |t| t.paths().to_vec())
}

/// The flat name of the instance `local` made in scope `scope` of `paths` (the bare name when
/// the module has no scope tree or the scope is the root).
#[must_use]
pub(super) fn name_in(paths: &[HierPath], scope: u32, local: &str) -> String {
    match paths.get(scope as usize) {
        Some(path) => path.object(local),
        None => local.to_owned(),
    }
}

/// The scopes that some gates lie in, as a scope tree: scope 0 is the root, a scope comes after
/// its parent, and the scopes are in the order of their numbers in the scope table.
#[derive(Default)]
pub(super) struct ScopeSet {
    /// The scope table row of each scope, [`ScopeId::ROOT`] for scope 0.
    pub ids: Vec<ScopeId>,
    /// The parent scope of each scope, `u32::MAX` for scope 0.
    pub parents: Vec<u32>,
    /// The instance name of each scope in its parent.
    pub names: Vec<String>,
}

impl ScopeSet {
    /// The scopes of the table `d` that `lying` names, with every ancestor of each. Only the
    /// root when no gate has a scope.
    pub fn of_scopes(d: &Design, lying: impl Iterator<Item = ScopeId>) -> ScopeSet {
        let mut all: BTreeSet<ScopeId> = BTreeSet::from([ScopeId::ROOT]);
        for mut s in lying {
            while !s.is_root() && all.insert(s) {
                s = d.scopes.parent_of(s).unwrap_or(ScopeId::ROOT);
            }
        }
        let ids: Vec<ScopeId> = all.into_iter().collect();
        let at = |id: ScopeId| {
            ids.binary_search(&id)
                .map_or(0, |k| u32::try_from(k).unwrap_or(0))
        };
        let parents = ids
            .iter()
            .map(|&s| d.scopes.parent_of(s).map_or(u32::MAX, at))
            .collect();
        let names = ids
            .iter()
            .map(|&s| {
                d.scopes
                    .name_of(s)
                    .map_or(String::new(), |n| d.name(n).to_owned())
            })
            .collect();
        ScopeSet {
            ids,
            parents,
            names,
        }
    }

    /// Whether some gate lies in a scope below the root.
    pub fn is_scoped(&self) -> bool {
        self.ids.len() > 1
    }

    /// The index of scope `id` in the set, 0 for the root and for a scope of none.
    pub fn index_of(&self, id: ScopeId) -> u32 {
        self.ids
            .binary_search(&id)
            .map_or(0, |k| u32::try_from(k).unwrap_or(0))
    }
}
