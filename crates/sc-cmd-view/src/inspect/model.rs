//! The object model of the design queries: the kinds of object, their fields, and how an object is
//! named and referenced. `design.find` and `design.object` both read it, and the field reference
//! of the documentation is generated from it, so a field is written down once.
//!
//! A name is the flat name the netlist gives: an instance and a net by their name, a pin as
//! `instance/pin`, a port by its name, a module by its name. A reference is a name with the kind
//! in front, `inst:i_ibex/u_core/g0`, `net:clk`, `pin:u0/A`, `port:d[3]`, `module:top`; a reference
//! can also be a kind and a row (`kind` and `id`). In a design that keeps its hierarchy the full
//! name is the path of instance names from the top module and then the local name (see
//! `names.rs`), so two modules with the same local name are told apart by their paths.

use sc_core::id::{NetId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_ctree::Obj;
use sc_ctree::netlist::{net_name, obj_name};
use sc_db::Design;

use super::{Error, Kind, instance_live, invalid, module_live, net_live};

/// The type of a field, for the reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldType {
    /// Text.
    Text,
    /// A whole number in DBU.
    Dbu,
    /// `true` or `false`.
    Bool,
    /// A whole number.
    Int,
}

impl FieldType {
    /// The name in the reference.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FieldType::Text => "text",
            FieldType::Dbu => "dbu",
            FieldType::Bool => "bool",
            FieldType::Int => "int",
        }
    }
}

/// One field of a kind: what `design.object` lists under `fields`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldDef {
    /// The kind that has it.
    pub kind: Kind,
    /// The name in the output.
    pub name: &'static str,
    /// Its type.
    pub ty: FieldType,
    /// What it is, and when it is absent.
    pub doc: &'static str,
}

const fn f(kind: Kind, name: &'static str, ty: FieldType, doc: &'static str) -> FieldDef {
    FieldDef {
        kind,
        name,
        ty,
        doc,
    }
}

/// The fields of every kind, in the order `design.object` lists them.
pub const FIELDS: &[FieldDef] = &[
    f(
        Kind::Module,
        "top",
        FieldType::Bool,
        "Whether it is the top module of the design.",
    ),
    f(
        Kind::Instance,
        "module",
        FieldType::Text,
        "The module that contains the instance.",
    ),
    f(
        Kind::Instance,
        "master_kind",
        FieldType::Text,
        "`module` for an instance of a module, `library_cell` for an instance of a cell.",
    ),
    f(
        Kind::Instance,
        "master",
        FieldType::Text,
        "The name of the module or the library cell; absent when the master is deleted or not in the library.",
    ),
    f(
        Kind::Instance,
        "status",
        FieldType::Text,
        "`unplaced`, `placed` or `fixed`.",
    ),
    f(
        Kind::Instance,
        "orientation",
        FieldType::Text,
        "`N`, `S`, `E`, `W`, `FN`, `FS`, `FE` or `FW`; absent when unplaced.",
    ),
    f(
        Kind::Instance,
        "x",
        FieldType::Dbu,
        "The x of the origin; absent when unplaced.",
    ),
    f(
        Kind::Instance,
        "y",
        FieldType::Dbu,
        "The y of the origin; absent when unplaced.",
    ),
    f(
        Kind::Net,
        "module",
        FieldType::Text,
        "The module that contains the net.",
    ),
    f(
        Kind::Net,
        "constant",
        FieldType::Text,
        "`0` or `1` for a net tied to a constant; absent otherwise.",
    ),
    f(
        Kind::Pin,
        "instance",
        FieldType::Text,
        "The instance of the pin.",
    ),
    f(
        Kind::Pin,
        "net",
        FieldType::Text,
        "The net the pin is on; absent when it is not connected.",
    ),
    f(
        Kind::Port,
        "module",
        FieldType::Text,
        "The module that has the port.",
    ),
    f(
        Kind::CtreeNode,
        "tree",
        FieldType::Int,
        "The number of the tree in the clock tree record.",
    ),
    f(
        Kind::CtreeNode,
        "node",
        FieldType::Int,
        "The number of the node in its tree, in record order: breadth-first from the root, a parent before its children.",
    ),
    f(
        Kind::CtreeNode,
        "parent",
        FieldType::Int,
        "The node above it; absent for the root.",
    ),
    f(
        Kind::CtreeNode,
        "role",
        FieldType::Text,
        "`root`, `buffer`, `inverter`, `gate`, `sink` or `steiner`.",
    ),
    f(
        Kind::CtreeNode,
        "pin",
        FieldType::Text,
        "The full name of the pin or port of the node; absent for a Steiner point.",
    ),
    f(
        Kind::CtreeNode,
        "pin_ref",
        FieldType::Text,
        "The typed reference of that pin or port (`pin:` or `port:`); absent for a Steiner point.",
    ),
    f(
        Kind::CtreeNode,
        "cell",
        FieldType::Text,
        "The library cell of the instance of the pin; absent for a port, a Steiner point and an instance of a module.",
    ),
    f(
        Kind::CtreeNode,
        "x",
        FieldType::Dbu,
        "The x of the place of the node.",
    ),
    f(
        Kind::CtreeNode,
        "y",
        FieldType::Dbu,
        "The y of the place of the node.",
    ),
    f(
        Kind::CtreeNode,
        "level",
        FieldType::Int,
        "The number of repeaters and gates from the root to the node, the node included; 0 for the root.",
    ),
    f(
        Kind::CtreeNode,
        "net",
        FieldType::Text,
        "The net the node drives; absent for a leaf.",
    ),
    f(
        Kind::CtreeNode,
        "wire",
        FieldType::Dbu,
        "The planned wire to the parent: the rectilinear distance plus the detour; 0 for the root.",
    ),
    f(
        Kind::CtreeNode,
        "detour",
        FieldType::Dbu,
        "The wire added to the wire to the parent for balance.",
    ),
    f(
        Kind::CtreeNode,
        "children",
        FieldType::Int,
        "The number of nodes directly below it.",
    ),
    f(
        Kind::CtreeNode,
        "enable_pin",
        FieldType::Text,
        "For a clock-gating cell: the pin its Liberty `clock_gate_enable_pin` names.",
    ),
    f(
        Kind::CtreeNode,
        "enable_net",
        FieldType::Text,
        "For a clock-gating cell: the net on the enable pin; absent when the pin is not connected.",
    ),
    f(
        Kind::CtreeNode,
        "test_pin",
        FieldType::Text,
        "For a clock-gating cell with a test enable: the pin its Liberty `clock_gate_test_pin` names.",
    ),
    f(
        Kind::CtreeNode,
        "test_net",
        FieldType::Text,
        "For a clock-gating cell with a test enable: the net on the test pin; absent when it is not connected.",
    ),
    f(
        Kind::Marker,
        "rule",
        FieldType::Text,
        "The rule kind by its short name, as `route.check` and the filter `rule` name it: `metal_spacing`.",
    ),
    f(
        Kind::Marker,
        "title",
        FieldType::Text,
        "The rule kind as a viewer names it: `MetalSpacing`.",
    ),
    f(
        Kind::Marker,
        "code",
        FieldType::Text,
        "The diagnostic code of the rule kind: `DRC0004`.",
    ),
    f(
        Kind::Marker,
        "layer",
        FieldType::Text,
        "The library layer of the marker.",
    ),
    f(
        Kind::Marker,
        "rect",
        FieldType::Text,
        "The rectangle `x0 y0 x1 y1` in DBU.",
    ),
    f(
        Kind::Marker,
        "owners",
        FieldType::Text,
        "The owners, one for a shape rule and two for a pair rule: asked in `fields` of `design.find`, they come as the list `owners` of the item (each with its kind, reference and name), not as a text, as `design.object` gives them.",
    ),
    f(
        Kind::Marker,
        "measure",
        FieldType::Text,
        "What the check compared with the rule: `spacing`, `diagonal` (a distance between corners), `width` or `area`; absent for a rule kind that compares no number (a short, an enclosure, a step, the grid).",
    ),
    f(
        Kind::Marker,
        "required",
        FieldType::Int,
        "The value the rule requires, in DBU (DBU squared for an area); with `measure`.",
    ),
    f(
        Kind::Marker,
        "value",
        FieldType::Int,
        "The value found, in DBU (DBU squared for an area); with `measure` other than `diagonal`.",
    ),
    f(
        Kind::Marker,
        "dx",
        FieldType::Dbu,
        "With `diagonal`: the distance found along x; the distance is `hypot(dx, dy)`.",
    ),
    f(
        Kind::Marker,
        "dy",
        FieldType::Dbu,
        "With `diagonal`: the distance found along y.",
    ),
    f(
        Kind::HierNode,
        "node",
        FieldType::Int,
        "The number of the node in the recorded hierarchy: the row of the instance tree, depth first, 0 is the top.",
    ),
    f(
        Kind::HierNode,
        "name",
        FieldType::Text,
        "The instance name in its parent (the module name for the top).",
    ),
    f(
        Kind::HierNode,
        "module",
        FieldType::Text,
        "The module the instance was of when the design was flattened.",
    ),
    f(
        Kind::HierNode,
        "path",
        FieldType::Text,
        "The path of instance names from the top, joined with `/`; empty for the top.",
    ),
    f(
        Kind::HierNode,
        "depth",
        FieldType::Int,
        "The level of the node: 0 for the top.",
    ),
    f(
        Kind::HierNode,
        "parent",
        FieldType::Int,
        "The node of the parent; absent for the top.",
    ),
    f(
        Kind::HierNode,
        "levels",
        FieldType::Int,
        "The levels of the hierarchy: the depth of its deepest node plus one; the same on every node.",
    ),
    f(
        Kind::HierNode,
        "children",
        FieldType::Int,
        "The number of nodes directly below.",
    ),
    f(
        Kind::HierNode,
        "cells",
        FieldType::Int,
        "The cells of the subtree, macros included.",
    ),
    f(
        Kind::HierNode,
        "macros",
        FieldType::Int,
        "The cells of the subtree whose master is a block.",
    ),
    f(
        Kind::HierNode,
        "area",
        FieldType::Text,
        "The area of the cells of the subtree in square microns.",
    ),
    f(
        Kind::HierNode,
        "share",
        FieldType::Text,
        "The area of the subtree as a share of the whole design, in percent.",
    ),
    f(
        Kind::HierNode,
        "area_seq",
        FieldType::Text,
        "The area of the cells of the subtree that hold state, in square microns.",
    ),
    f(
        Kind::HierNode,
        "area_comb",
        FieldType::Text,
        "The area of the cells of the subtree that are neither state nor buffers, in square microns.",
    ),
    f(
        Kind::HierNode,
        "area_buf",
        FieldType::Text,
        "The area of the buffers and inverters of the subtree, in square microns.",
    ),
    f(
        Kind::HierNode,
        "bbox",
        FieldType::Text,
        "The box `x0 y0 x1 y1` in DBU of the placed cells of the subtree; absent when none is placed.",
    ),
    f(
        Kind::HierNode,
        "utilisation",
        FieldType::Text,
        "The area of the cells of the subtree as a share of the area of their box, in percent; absent when none is placed.",
    ),
    f(
        Kind::HierNode,
        "colour",
        FieldType::Int,
        "The hue (0 to 11) the node is drawn in, its own or inherited; absent when uncoloured. `view.colour` sets it.",
    ),
    f(
        Kind::HierNode,
        "colour_from",
        FieldType::Int,
        "The node whose colour the node shows; the node itself for an own colour; absent when uncoloured.",
    ),
    f(
        Kind::HierNode,
        "centre",
        FieldType::Text,
        "The area-weighted centre `x y` in DBU of the placed cells of the subtree; absent when none is placed.",
    ),
    f(
        Kind::HierNode,
        "more",
        FieldType::Int,
        "In a page of `design.find` with a name pattern: on the last match shown of a parent, how many more matches that parent has (ask for them with `under`).",
    ),
    f(
        Kind::HierNode,
        "matched",
        FieldType::Bool,
        "In a page of `design.find` with a name pattern: `true` for a node that matches, `false` for an ancestor listed to keep the path to a match.",
    ),
];

/// What every object has, whatever its kind: the base properties of `design.object` and the items
/// of `design.find`.
pub const BASE: &[(&str, &str, &str)] = &[
    (
        "kind",
        "text",
        "`module`, `instance`, `net`, `pin`, `port`, `ctree_node`, `marker` or `hier_node`.",
    ),
    (
        "id",
        "u32",
        "The row of the object in its table, in creation order.",
    ),
    (
        "name",
        "text",
        "The name, see the module documentation of the model.",
    ),
    (
        "ref",
        "text",
        "The typed reference of the object: `inst:`, `net:`, `pin:`, `port:`, `module:`, `ctree:`, `marker:` or `hier:` and the name.",
    ),
    (
        "rect",
        "dbu[4]",
        "`design.object` only: `[x0, y0, x1, y1]`, the box of a placed instance with a library master, or the rectangle of a marker.",
    ),
];

/// The fields of one kind.
pub fn fields_of(kind: Kind) -> impl Iterator<Item = &'static FieldDef> {
    FIELDS.iter().filter(move |d| d.kind == kind)
}

/// Whether `kind` has a field `name`.
#[must_use]
pub fn has_field(kind: Kind, name: &str) -> bool {
    fields_of(kind).any(|d| d.name == name)
}

/// The kinds of the name index, in the order of a cursor over several kinds: the order of the
/// enum. They are the rows of the tables of the design.
pub const KINDS: [Kind; 5] = [
    Kind::Module,
    Kind::Instance,
    Kind::Net,
    Kind::Pin,
    Kind::Port,
];

/// Every kind: those of the name index and the kinds that have their own record.
pub const ALL_KINDS: [Kind; 8] = [
    Kind::Module,
    Kind::Instance,
    Kind::Net,
    Kind::Pin,
    Kind::Port,
    Kind::CtreeNode,
    Kind::Marker,
    Kind::HierNode,
];

/// The order in which `design.find` lists the objects of a kind.
#[must_use]
pub fn order_of(kind: Kind) -> &'static str {
    match kind {
        Kind::CtreeNode => {
            "In the order of the record of the tree: breadth-first from the root, a parent before its children, the children of a node in the order of their pins. `under` names the tree."
        }
        Kind::Marker => {
            "In the order of the rule check: by layer, then rectangle, rule kind and owners. `under` names the check, `drc:<scope>`."
        }
        Kind::HierNode => {
            "In the order of the hierarchy: a parent before its children, the children of a node in the order of the record; with a name pattern, the matches with the ancestors that lead to them."
        }
        _ => "By full name in byte order.",
    }
}

/// The prefix of a reference of this kind.
#[must_use]
pub fn prefix(kind: Kind) -> &'static str {
    match kind {
        Kind::Module => "module",
        Kind::Instance => "inst",
        Kind::Net => "net",
        Kind::Pin => "pin",
        Kind::Port => "port",
        Kind::CtreeNode => "ctree",
        Kind::Marker => "marker",
        Kind::HierNode => "hier",
    }
}

/// The reference text of an object.
#[must_use]
pub fn ref_text(kind: Kind, name: &str) -> String {
    format!("{}:{name}", prefix(kind))
}

/// The kind and the name of a reference text.
///
/// # Errors
/// `InvalidParams` when it has no known prefix or no name.
pub fn parse_ref(text: &str) -> Result<(Kind, &str), Error> {
    let (p, name) = text
        .split_once(':')
        .ok_or_else(|| invalid("a reference is `kind:name`, for example `inst:u0`"))?;
    let kind = ALL_KINDS
        .into_iter()
        .find(|k| prefix(*k) == p)
        .ok_or_else(|| {
            invalid(
                "a reference starts with `module:`, `inst:`, `net:`, `pin:`, `port:`, `ctree:` or `marker:`",
            )
        })?;
    if name.is_empty() {
        return Err(invalid("a reference has a name after the colon"));
    }
    Ok((kind, name))
}

/// Whether row `id` of `kind` is a live object.
#[must_use]
pub fn live(d: &Design, kind: Kind, id: u32) -> bool {
    match kind {
        Kind::Module => module_live(d, id),
        Kind::Instance => instance_live(d, id),
        Kind::Net => net_live(d, id),
        Kind::Pin => {
            id < d.pins.len()
                && *d.pins.alive.get(id)
                && instance_live(d, d.pins.inst.get(id).raw())
        }
        Kind::Port => {
            id < d.ports.len()
                && *d.ports.alive.get(id)
                && module_live(d, d.ports.module.get(id).raw())
        }
        // A node or a marker is not a row of a table; see `ctree.rs` and `markers.rs`.
        Kind::CtreeNode | Kind::Marker | Kind::HierNode => false,
    }
}

/// The number of rows of the table of `kind`, dead ones included.
#[must_use]
pub fn rows(d: &Design, kind: Kind) -> u32 {
    match kind {
        Kind::Module => d.modules.len(),
        Kind::Instance => d.insts.len(),
        Kind::Net => d.nets.len(),
        Kind::Pin => d.pins.len(),
        Kind::Port => d.ports.len(),
        Kind::CtreeNode | Kind::Marker | Kind::HierNode => 0,
    }
}

/// The name of a live object (see the module documentation).
#[must_use]
pub fn name_of(d: &Design, kind: Kind, id: u32) -> String {
    match kind {
        Kind::Module => d.name(*d.modules.name.get(id)).to_owned(),
        Kind::Instance => d.name(*d.insts.name.get(id)).to_owned(),
        Kind::Net => net_name(d, NetId::new(id)),
        Kind::Pin => obj_name(d, Obj::Pin(PinId::new(id))),
        Kind::Port => obj_name(d, Obj::Port(PortId::new(id))),
        Kind::CtreeNode | Kind::Marker | Kind::HierNode => String::new(),
    }
}

/// The row of the object of `kind` with the full name `name`: one lookup in the name index of the
/// view, no scan of the tables.
///
/// # Errors
/// `NotFound` when no live object has the name, `Ambiguous` when two have.
pub fn resolve(
    d: &Design,
    index: &super::ObjectIndex,
    kind: Kind,
    name: &str,
) -> Result<u32, Error> {
    index.get(d)?.get(kind, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_is_a_kind_and_a_name() {
        assert_eq!(
            parse_ref("inst:u_core/g0").unwrap(),
            (Kind::Instance, "u_core/g0")
        );
        assert_eq!(parse_ref("pin:u0/A").unwrap(), (Kind::Pin, "u0/A"));
        assert_eq!(parse_ref("net:d[3]").unwrap(), (Kind::Net, "d[3]"));
        for bad in ["u0", "gate:u0", "inst:", ":u0"] {
            assert!(parse_ref(bad).is_err(), "{bad}");
        }
        assert_eq!(ref_text(Kind::Port, "clk"), "port:clk");
    }

    #[test]
    fn every_field_is_documented_once_per_kind() {
        let mut seen = std::collections::BTreeSet::new();
        for d in FIELDS {
            assert!(!d.doc.is_empty(), "{} has no text", d.name);
            assert!(seen.insert((d.kind.name(), d.name)), "{} twice", d.name);
        }
    }
}
