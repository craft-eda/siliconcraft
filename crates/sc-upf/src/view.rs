//! What the reader asks of the design: scopes, objects and supply pins.
//!
//! The trait is the one of the plan. It has no database type: the caller (`sc-power-intent`)
//! implements it on the design, builds its tables once and owns them (`Arc`), because the
//! interpreter context is `'static`. Names are sorted, so a lookup bisects. Scope ids are dense
//! from 0 to [`DesignView::scope_count`], so a table per scope is a vector.

use craft_core::hier_name::{self, Form, HierPath};

use crate::model::Direction;

/// A name of an object of the design.
pub type Name = Box<str>;

/// A scope of the design: an instance of a module with its own objects. The root path is the
/// top scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeId(pub u32);

/// The kinds of object a scope holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ObjectKind {
    /// An instance: a child scope or a leaf cell.
    Instance,
    /// A port of the module.
    Port,
    /// A net.
    Net,
    /// A process (behavioural block).
    Process,
}

/// A supply pin of a library cell, from its `pg_type` pin.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SupplyPin {
    /// The pin name.
    pub name: Name,
    /// The `pg_type` of the pin.
    pub pg_type: Name,
}

/// An attribute that the library of a cell implies (8.3.1, Annex F): the Liberty attribute is
/// given as the UPF attribute it stands for, as `set_design_attributes -models` (no port) or as
/// `set_port_attributes -model -ports` (a port, and its select for a part of a bus).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibAttr {
    /// The pin the attribute is on; `None` for an attribute of the cell.
    pub port: Option<Name>,
    /// The select of a bus pin, `[3]` or `[3:0]`; `None` for the whole pin.
    pub part: Option<String>,
    /// The UPF attribute name (`UPF_is_hard_macro`, `UPF_related_power_port`, ...).
    pub name: String,
    /// The value.
    pub value: String,
}

/// Walks the scopes whose names spell a start of the flat path `path`, and gives the first
/// value that `visit` gives for a scope and the part of `path` below it (the top scope first,
/// with all of `path`).
///
/// The name of an instance may have several segments (`u_core/alu`, read from an escaped
/// identifier), so at each scope the longest child name is tried first, and the walk goes back
/// to a shorter one when `visit` found nothing below: a path that the design has is reached.
/// The walk has its own stack. `design.flatten` refuses an instance name that reads as a path
/// into another scope, so in its design each start of the path names at most one scope: a path
/// of `n` segments visits at most `n + 1` scopes and costs at most `n (n + 1) / 2` bisections.
pub fn walk_scopes<'p, V: DesignView + ?Sized, T>(
    view: &V,
    path: &'p str,
    mut visit: impl FnMut(ScopeId, &'p str) -> Option<T>,
) -> Option<T> {
    let mut stack = vec![(ScopeId(0), path)];
    while let Some((at, rest)) = stack.pop() {
        if let Some(found) = visit(at, rest) {
            return Some(found);
        }
        if rest.is_empty() {
            continue;
        }
        let children = view.children(at);
        let first = stack.len();
        for (name, below) in std::iter::once((rest, "")).chain(hier_name::scopes(rest)) {
            if let Ok(i) = children.binary_search_by(|c| view.scope_name(*c).cmp(name)) {
                stack.push((children[i], below));
            }
        }
        // The longest name was pushed first, and has to be taken first.
        stack[first..].reverse();
    }
    None
}

/// The design as the reader sees it. The slices are sorted by name.
pub trait DesignView: Send + Sync {
    /// The module at the top of the design.
    fn top_module(&self) -> &str;
    /// The number of scopes; their ids are `0..scope_count()`, the top scope included.
    fn scope_count(&self) -> usize;
    /// The name of the instance of scope `s` in its parent; empty for the top scope.
    fn scope_name(&self, s: ScopeId) -> &str;
    /// The scope at `path`, from the top of the design; the root path is the top scope. `None`
    /// if there is no such scope (a leaf cell instance is no scope). The name of one scope may
    /// take several segments of the path ([`walk_scopes`]).
    fn scope(&self, path: &HierPath) -> Option<ScopeId> {
        walk_scopes(self, path.as_flat(), |s, rest| rest.is_empty().then_some(s))
    }
    /// The scope that holds the object at `path`, and the name of the object in it; `None` for
    /// the top. The name of a scope is all the segments of its instance name, so the parent of
    /// the scope `u_core/alu` may be the top. The name of any other object is the last segment.
    fn split_name<'p>(&self, path: &'p HierPath) -> Option<(HierPath, &'p str)> {
        let (parent, leaf) = path.split_leaf()?;
        let Some(s) = self.scope(path) else {
            return Some((parent, leaf));
        };
        let flat = path.as_flat();
        let (above, name) = flat.split_at(flat.len().saturating_sub(self.scope_name(s).len()));
        let above = above.strip_suffix(hier_name::SEP).unwrap_or(above);
        match HierPath::parse(Form::Flat, above) {
            Ok(p) => Some((p, name)),
            Err(_) => Some((parent, leaf)),
        }
    }
    /// Whether `path` is `root` or below it in the design. `design.flatten` refuses a name
    /// that reads as a path into a scope, so a scope holds every path that starts with its
    /// own. A leaf cell holds its pins, and no scope: `u_core/VDD` is below the leaf cell
    /// `u_core`, the scope `u_core/alu` and what is in it are not.
    fn at_or_below(&self, path: &HierPath, root: &HierPath) -> bool {
        if path == root {
            return true;
        }
        let (flat, root_flat) = (path.as_flat(), root.as_flat());
        if hier_name::below(root_flat, flat).is_none() {
            return false;
        }
        // The length of the longest start of the path that is a scope.
        let mut scope_len = 0;
        walk_scopes(self, flat, |_, rest| {
            let above = flat.len() - rest.len();
            scope_len = scope_len.max(above - usize::from(above > 0 && !rest.is_empty()));
            None::<()>
        });
        scope_len <= root_flat.len() || self.scope(root).is_some()
    }
    /// The module of the instance of scope `s`.
    fn module_of(&self, s: ScopeId) -> &str;
    /// The child scopes of `s`, sorted by [`DesignView::scope_name`].
    fn children(&self, s: ScopeId) -> &[ScopeId];
    /// The objects of `kind` in `s`, by name.
    fn objects(&self, s: ScopeId, kind: ObjectKind) -> &[Name];
    /// The module (or library cell) of each instance of `objects(s, Instance)`, in that order.
    fn instance_modules(&self, s: ScopeId) -> &[Name];
    /// The direction of each port of `objects(s, Port)`, in that order; `None` if the design
    /// does not give it.
    fn port_directions(&self, s: ScopeId) -> &[Option<Direction>];
    /// The supply pins of the library cell `cell`.
    fn supply_pins(&self, cell: &Name) -> &[SupplyPin];
    /// The attributes of the object `obj` of `s`, by name.
    fn attributes(&self, s: ScopeId, obj: &Name) -> &[(String, String)];
    /// The attributes of the library cell `cell` other than its supply pins (`pg_type` pins
    /// are [`DesignView::supply_pins`]): the Liberty attributes of Annex F as UPF attributes
    /// (`is_macro_cell` as `UPF_is_hard_macro`, `related_power_pin` as
    /// `UPF_related_power_port`, and so on). Sorted by pin, then name. A cell without any gives
    /// the empty slice.
    fn cell_attributes(&self, _cell: &Name) -> &[LibAttr] {
        &[]
    }
}

/// A design with a top module and nothing else.
#[derive(Clone, Debug)]
pub struct EmptyView {
    top: String,
}

impl EmptyView {
    /// A design whose top module is `top`.
    #[must_use]
    pub fn new(top: &str) -> Self {
        EmptyView {
            top: top.to_owned(),
        }
    }
}

impl DesignView for EmptyView {
    fn top_module(&self) -> &str {
        &self.top
    }
    fn module_of(&self, _: ScopeId) -> &str {
        &self.top
    }
    fn scope_count(&self) -> usize {
        1
    }
    fn scope_name(&self, _: ScopeId) -> &'static str {
        ""
    }
    fn instance_modules(&self, _: ScopeId) -> &[Name] {
        &[]
    }
    fn port_directions(&self, _: ScopeId) -> &[Option<Direction>] {
        &[]
    }
    fn children(&self, _: ScopeId) -> &[ScopeId] {
        &[]
    }
    fn objects(&self, _: ScopeId, _: ObjectKind) -> &[Name] {
        &[]
    }
    fn supply_pins(&self, _: &Name) -> &[SupplyPin] {
        &[]
    }
    fn attributes(&self, _: ScopeId, _: &Name) -> &[(String, String)] {
        &[]
    }
}
