//! The facts of a command derived from its parts.

use craft_api::fact::{FactSet, FrameFacts};

/// The facts of a sequence of parts, as one contract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Derived {
    /// Facts that must hold before the first part runs.
    pub requires: FactSet,
    /// Facts that hold after the last part.
    pub provides: FactSet,
    /// Facts that a part breaks and no later part makes again.
    pub invalidates: FactSet,
    /// Facts that a part requires after an earlier part broke them and no part made them
    /// again: no run can satisfy them.
    pub unsatisfiable: FactSet,
}

/// Walks `parts` in order. A fact a part requires that no earlier part provided is required by
/// the whole; a fact a part provides holds until a later part invalidates it; a fact a part
/// invalidates is invalidated by the whole unless a later part provides it. A fact that a part
/// requires after an earlier part broke it, with nothing between that makes it again, is
/// `unsatisfiable`.
#[must_use]
pub fn walk(parts: &[FrameFacts]) -> Derived {
    let mut held = FactSet::new();
    let mut out = Derived::default();
    for p in parts {
        for &f in p.requires {
            if out.invalidates.contains(f) {
                out.unsatisfiable.insert(f);
            } else if !held.contains(f) {
                out.requires.insert(f);
                held.insert(f);
            }
        }
        for &f in p.invalidates {
            held.remove(f);
            out.provides.remove(f);
            out.invalidates.insert(f);
        }
        for &f in p.provides {
            held.insert(f);
            out.provides.insert(f);
            out.invalidates.remove(f);
        }
    }
    out
}
