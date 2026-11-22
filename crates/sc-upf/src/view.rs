//! What the reader asks of the design: scopes, objects and supply pins.
//!
//! The trait is the one of the plan. It has no database type: the caller (`sc-power-intent`)
//! implements it on the design, builds its tables once and owns them (`Arc`), because the
//! interpreter context is `'static`. Names are sorted, so a lookup bisects. Scope ids are dense
//! from 0 to [`DesignView::scope_count`], so a table per scope is a vector.

use sc_core::hier_name::HierPath;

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

/// The design as the reader sees it. The slices are sorted by name.
pub trait DesignView: Send + Sync {
    /// The module at the top of the design.
    fn top_module(&self) -> &str;
    /// The number of scopes; their ids are `0..scope_count()`, the top scope included.
    fn scope_count(&self) -> usize;
    /// The name of the instance of scope `s` in its parent; empty for the top scope.
    fn scope_name(&self, s: ScopeId) -> &str;
    /// The scope at `path`, from the top of the design; the root path is the top scope. `None`
    /// if there is no such scope (a leaf cell instance is no scope).
    fn scope(&self, path: &HierPath) -> Option<ScopeId>;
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
    fn scope(&self, path: &HierPath) -> Option<ScopeId> {
        path.is_root().then_some(ScopeId(0))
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
