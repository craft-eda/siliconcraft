//! The scopes of a flat body in the netlist: the path of each scope, the name of a cell made in
//! a scope and the scope tree of a region read back from the netlist.
//!
//! The inline of `hier.mode = flat` keeps the instance tree as the scope tree of the body.
//! Every name here is built and split through [`sc_core::hier_name`]: a path is a [`HierPath`],
//! the name of an object of a scope is [`HierPath::object`], and the scope of a flat name is the
//! scope part of [`hier_name::split_leaf`], so no code splits a name at a separator by hand.

use std::collections::{BTreeMap, BTreeSet};

use sc_bit::{BModuleId, BitIr};
use sc_core::hier_name::{self, Form, HierPath};

/// The instance path of each scope of module `m`, from its scope tree: the root is scope 0.
/// Empty when the module has no tree or a name of it is no path segment.
#[must_use]
pub(super) fn scope_paths(ir: &BitIr, m: BModuleId) -> Vec<HierPath> {
    let Some((parents, names)) = ir.scope_tree(m) else {
        return Vec::new();
    };
    let mut paths: Vec<HierPath> = Vec::with_capacity(parents.len());
    for (k, (&p, &n)) in parents.iter().zip(&names).enumerate() {
        if k == 0 {
            paths.push(HierPath::root());
            continue;
        }
        let Ok(seg) = hier_name::seg(ir.str(n)) else {
            return Vec::new();
        };
        let Some(parent) = paths.get(p as usize) else {
            return Vec::new();
        };
        let path = parent.join(seg);
        paths.push(path);
    }
    paths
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

/// The scope of the flat name `name`: its path without the last segment, the root when the
/// name has no scope or the scope is no path.
#[must_use]
pub(super) fn scope_of_name(name: &str) -> HierPath {
    hier_name::split_leaf(name)
        .0
        .and_then(|s| HierPath::parse(Form::Flat, s).ok())
        .unwrap_or_default()
}

/// The scopes that some names lie in, as a scope tree: scope 0 is the root, a scope comes
/// after its parent, and the scopes are in the order of their paths.
#[derive(Default)]
pub(super) struct ScopeSet {
    /// The path of each scope.
    paths: Vec<HierPath>,
    /// The parent scope of each scope, `u32::MAX` for scope 0.
    pub parents: Vec<u32>,
    /// The instance name of each scope in its parent.
    pub names: Vec<String>,
}

impl ScopeSet {
    /// The scopes of the instance names `names`, with every ancestor of each. Only the root
    /// when no name has a scope.
    pub fn of_names<'a>(names: impl Iterator<Item = &'a str>) -> ScopeSet {
        let mut all: BTreeSet<HierPath> = BTreeSet::from([HierPath::root()]);
        for n in names {
            let mut p = scope_of_name(n);
            while !p.is_root() && all.insert(p.clone()) {
                match p.split_leaf() {
                    Some((up, _)) => p = up,
                    None => break,
                }
            }
        }
        let paths: Vec<HierPath> = all.into_iter().collect();
        let at: BTreeMap<&HierPath, u32> = paths
            .iter()
            .enumerate()
            .map(|(k, p)| (p, u32::try_from(k).unwrap_or(u32::MAX)))
            .collect();
        let mut parents = Vec::with_capacity(paths.len());
        let mut names = Vec::with_capacity(paths.len());
        for p in &paths {
            if let Some((up, leaf)) = p.split_leaf() {
                parents.push(at.get(&up).copied().unwrap_or(0));
                names.push(leaf.to_owned());
            } else {
                parents.push(u32::MAX);
                names.push(String::new());
            }
        }
        ScopeSet {
            paths,
            parents,
            names,
        }
    }

    /// Whether some name lies in a scope below the root.
    pub fn is_scoped(&self) -> bool {
        self.paths.len() > 1
    }

    /// The scope of `name`: its index, 0 for a name with no scope of the set.
    pub fn index_of(&self, name: &str) -> u32 {
        let p = scope_of_name(name);
        self.paths
            .binary_search(&p)
            .map_or(0, |k| u32::try_from(k).unwrap_or(0))
    }
}
