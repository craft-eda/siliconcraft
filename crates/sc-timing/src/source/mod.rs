//! The source of a timing graph: the contract between the design and the timer core.
//!
//! A [`TimingSource`] gives the core flat pins, nets and cells in its own ID order
//! ([`GraphInput`]), the names the constraints can refer to ([`ObjectIndex`]) and the location
//! of a pin. The core never reads the database, so a source that is not a database can feed it:
//! the test source of `tests/it/source_trait.rs` and, later, the Bit IR and Word IR of M2 (#117).
//!
//! [`netlist::NetlistSource`] is the source for a design in the database.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::hier_name;
use craft_core::id::LibCellId;
use craft_db::PinRole;
use craft_kernel::Job;
use craft_text::glob::Pattern;

use crate::delay::{ArcModel, PackedLib};

pub mod build;
pub mod input_build;
mod name_index;
pub mod netlist;
#[cfg(test)]
mod netlist_tests;
pub(crate) mod rejoin;

/// Joins a flat instance path and a pin name through [`hier_name::pin`]. Falls back to
/// [`hier_name::object_parts`] only when `pin` itself contains the separator.
#[must_use]
pub fn join_pin(inst_flat: &str, pin: &str) -> String {
    if let Ok(s) = hier_name::seg(pin) {
        let mut out = String::with_capacity(inst_flat.len() + 1 + pin.len());
        hier_name::pin(&mut out, inst_flat, s);
        out
    } else {
        hier_name::object_parts(inst_flat, pin).concat()
    }
}

/// A table of names with the rows under each name, sorted by name: a [`BTreeMap`] of vectors, or
/// the `NameIndex` of a netlist source. [`names_matching`] is the one scan of it.
pub trait NameTable {
    /// The row under a name.
    type Row;

    /// The rows under exactly `name`, each with its name.
    fn rows_named<'a>(&'a self, name: &str) -> Vec<(&'a str, &'a Self::Row)>;

    /// The rows whose name starts with `prefix` (all for the empty prefix), in the order of the
    /// names; the rows of one name are next to each other.
    fn rows_with_prefix<'a>(
        &'a self,
        prefix: &str,
    ) -> Box<dyn Iterator<Item = (&'a str, &'a Self::Row)> + 'a>;
}

impl<T> NameTable for BTreeMap<String, Vec<T>> {
    type Row = T;

    fn rows_named<'a>(&'a self, name: &str) -> Vec<(&'a str, &'a T)> {
        self.get_key_value(name)
            .map(|(k, rows)| rows.iter().map(|r| (k.as_str(), r)).collect())
            .unwrap_or_default()
    }

    fn rows_with_prefix<'a>(
        &'a self,
        prefix: &str,
    ) -> Box<dyn Iterator<Item = (&'a str, &'a T)> + 'a> {
        let prefix = prefix.to_owned();
        Box::new(
            self.range::<str, _>((
                std::ops::Bound::Included(prefix.as_str()),
                std::ops::Bound::Unbounded,
            ))
            .take_while(move |(k, _)| k.starts_with(&prefix))
            .flat_map(|(k, rows)| rows.iter().map(move |r| (k.as_str(), r))),
        )
    }
}

/// The rows of `table` whose name matches `pattern`, in the order of the names. Every matching
/// step comes out of `budget`: one for a literal pattern, however many names there are, and one
/// for each distinct name that is matched otherwise. A literal pattern is one lookup; a pattern
/// with a literal prefix reads only the range of the names that start with it. This is the one
/// scan of a name table, for every [`ObjectIndex`].
///
/// # Errors
/// `TIM0107` when the budget runs out.
pub fn names_matching<'a, N: NameTable + ?Sized>(
    table: &'a N,
    pattern: &Pattern,
    budget: &mut u64,
) -> Result<Vec<(&'a str, &'a N::Row)>, Diagnostic> {
    let out_of_steps = || {
        Diagnostic::new(
            crate::codes::LOOKUP_BUDGET,
            format!(
                "matching the pattern `{}` took more steps than the budget of the lookup allows",
                pattern.as_str()
            ),
        )
    };
    if let Some(lit) = pattern.literal() {
        *budget = budget.checked_sub(1).ok_or_else(out_of_steps)?;
        return Ok(table.rows_named(&lit));
    }
    let prefix = pattern.literal_prefix();
    let mut hits = Vec::new();
    // Equal names are next to each other: the pattern is matched once for each name.
    let mut last: Option<(&str, bool)> = None;
    for (name, row) in table.rows_with_prefix(&prefix) {
        let matched = match last {
            Some((n, m)) if n == name => m,
            _ => pattern.matches(name, budget).ok_or_else(out_of_steps)?,
        };
        last = Some((name, matched));
        if matched {
            hits.push((name, row));
        }
    }
    Ok(hits)
}

/// A pin of a source. The core treats the number as an opaque key; sources number their pins
/// in ascending order of it, and the graph orders vertices of one level by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SrcPin(pub u32);

/// What a source pin is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinKind {
    /// An input port of the design: it drives its net.
    InPort,
    /// An output port of the design: a sink of its net.
    OutPort,
    /// An input pin of a cell.
    CellIn,
    /// An output pin of a cell.
    CellOut,
    /// A bidirectional pin of a cell. It drives its net only when no other pin does; otherwise
    /// it is a sink.
    CellInOut,
    /// A bidirectional port of the design. Like [`PinKind::CellInOut`], it drives its net only
    /// when no other pin does.
    InOutPort,
    /// A pin of a cell that is no driver and no load: a supply pin (`PinRole::Unknown`). A net
    /// that only these are on has no timing. It holds the direction the library gives the pin,
    /// which the `direction` attribute answers.
    CellOther(craft_db::library::PinDirection),
}

impl PinKind {
    /// The kind that a role gives to a pin of a cell.
    #[must_use]
    pub fn of_role(role: PinRole) -> PinKind {
        match role {
            PinRole::Sink => PinKind::CellIn,
            PinRole::Driver => PinKind::CellOut,
            PinRole::DriverIfAlone => PinKind::CellInOut,
            // A role has no direction: `of_master` gives the pin its own.
            PinRole::Unknown => PinKind::CellOther(craft_db::library::PinDirection::Inout),
        }
    }

    /// The kind of a pin of a library cell by the shared role (`craft_db::pin_role`); a supply
    /// pin is `CellOther`. `None` for an internal pin, which the timer cannot place.
    #[must_use]
    pub fn of_master(p: &craft_db::library::MasterPin) -> Option<PinKind> {
        (p.direction != craft_db::library::PinDirection::Internal).then(|| {
            match PinRole::of_master_pin(p) {
                PinRole::Unknown => PinKind::CellOther(p.direction),
                role => PinKind::of_role(role),
            }
        })
    }

    /// The pin role of this kind: the one rule of `craft_db::pin_role`.
    #[must_use]
    pub fn role(self) -> PinRole {
        match self {
            PinKind::InPort | PinKind::CellOut => PinRole::Driver,
            PinKind::OutPort | PinKind::CellIn => PinRole::Sink,
            PinKind::CellInOut | PinKind::InOutPort => PinRole::DriverIfAlone,
            PinKind::CellOther(_) => PinRole::Unknown,
        }
    }

    /// Whether a pin of this kind drives its net whatever else is on it: an input port or a
    /// cell output. Two of these on one net are `TIM0104`.
    #[must_use]
    pub fn drives(self) -> bool {
        self.role() == PinRole::Driver
    }
}

/// A pin of a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SrcPinRec {
    /// The ID of the pin.
    pub id: SrcPin,
    /// What the pin is.
    pub kind: PinKind,
    /// The index of the cell in [`GraphInput::cells`]; `None` for a port.
    pub cell: Option<u32>,
    /// The index of the pin in its cell: the pin position in the library master for a
    /// [`CellModel::Lib`] cell, the pin number the arcs use for a [`CellModel::Arcs`] cell.
    pub lib_pin: Option<u16>,
}

/// A net of a source: one driver and its sinks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SrcNet {
    /// The source's key for the name of the net. The core passes it back to
    /// [`Names::net`].
    pub name_id: u32,
    /// The pin that drives the net, if any.
    pub driver: Option<SrcPin>,
    /// The pins that read the net, in ascending ID order.
    pub sinks: Vec<SrcPin>,
    /// `Some(v)` for a net tied to the constant `v`.
    pub constant: Option<bool>,
}

/// How a cell times its pins.
#[derive(Clone, Debug, PartialEq)]
pub enum CellModel {
    /// A cell of the library: its arcs are those of the [`PackedLib`] record of the cell.
    Lib(LibCellId),
    /// Combinational arcs given by the source: `(from pin, to pin, model)` with pin numbers as
    /// in [`SrcPinRec::lib_pin`].
    Arcs(Vec<(u16, u16, ArcModel)>),
}

/// A cell of a source.
#[derive(Clone, Debug, PartialEq)]
pub struct SrcCell {
    /// How the cell times its pins.
    pub model: CellModel,
}

/// Flat pins, nets and cells in source ID order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GraphInput {
    /// All pins, in strictly ascending order of ID.
    pub pins: Vec<SrcPinRec>,
    /// All nets.
    pub nets: Vec<SrcNet>,
    /// All cells.
    pub cells: Vec<SrcCell>,
}

/// Names for messages.
pub trait Names: Send + Sync {
    /// The name of a pin, with `/` between the levels of the hierarchy.
    fn pin(&self, pin: SrcPin) -> String;
    /// The name of the net with this [`SrcNet::name_id`] split into the name and the bit of a
    /// bus bit: `("a", Some(3))` for the bit `a[3]`, `("a[3]", None)` for a scalar with that
    /// text.
    fn net_bit(&self, name_id: u32) -> (String, Option<i32>);
    /// The name of the net with this [`SrcNet::name_id`]: the name of [`Names::net_bit`], with
    /// `[bit]` after it for a bus bit.
    fn net(&self, name_id: u32) -> String {
        match self.net_bit(name_id) {
            (name, Some(b)) => craft_core::names::bus_bit_name(&name, b),
            (name, None) => name,
        }
    }
}

/// The kinds of object a query can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QueryKind {
    /// Ports of the design (`get_ports`).
    Port,
    /// Pins of cells (`get_pins`).
    Pin,
    /// Cells (`get_cells`).
    Cell,
    /// Nets (`get_nets`).
    Net,
    /// Sequential cells (`all_registers`).
    Register,
}

impl QueryKind {
    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// The set of [`QueryKind`]s a source can answer. A source for the Bit IR of M2 answers ports
/// and registers only (spec section 6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjKinds(u8);

impl ObjKinds {
    /// The empty set.
    #[must_use]
    pub const fn none() -> Self {
        ObjKinds(0)
    }

    /// The set with `kind` added.
    #[must_use]
    pub const fn with(self, kind: QueryKind) -> Self {
        ObjKinds(self.0 | kind.bit())
    }

    /// Whether `kind` is in the set.
    #[must_use]
    pub const fn contains(self, kind: QueryKind) -> bool {
        self.0 & kind.bit() != 0
    }
}

/// An object a query found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ObjRef {
    /// A port of the design, by the ID of its pin.
    Port(SrcPin),
    /// A pin of a cell.
    Pin(SrcPin),
    /// The cell at this index of [`GraphInput::cells`].
    Cell(u32),
    /// The net at this index of [`GraphInput::nets`].
    Net(u32),
}

/// A pin of a module instance (a hierarchy pin) that a lookup found.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HierPin {
    /// The name of the pin, with `/` between the levels.
    pub name: String,
    /// The flat net the pin is on.
    pub net: u32,
    /// The row of the pin of the instance in the design: the source finds what the pin leads
    /// to in the hierarchy it keeps ([`ObjectIndex::hier_far`]).
    pub pin: u32,
    /// The row of the pin in the record of the hierarchy for a pin that a flatten removed
    /// (`pin` is then `u32::MAX`), else `u32::MAX`: the record lists the sinks that were
    /// behind it.
    pub record: u32,
    /// The direction of the port of the module that the pin is on.
    pub dir: HierDir,
}

/// What a hierarchy pin leads to across its border.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Far {
    /// The pins, sorted.
    pub pins: Vec<SrcPin>,
    /// The flat nets the lookup read beyond the net of the pin (the nets of the repeaters a pass
    /// put in front of a sink): an edit of one of them changes the answer.
    pub nets: Vec<u32>,
    /// The names the lookup looked for, as `(kind, whether of hierarchy pins, name)`: the sinks
    /// the record lists. An object an edit adds or removes by one of them changes the answer.
    pub names: Vec<(QueryKind, bool, String)>,
}

/// The direction of a hierarchy pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HierDir {
    /// The net enters the instance.
    Input,
    /// The net leaves the instance.
    Output,
    /// Both.
    Inout,
}

/// Name lookup for constraint resolution, limited to what the source names.
pub trait ObjectIndex: Send + Sync {
    /// The kinds of object the source can answer.
    fn kinds(&self) -> ObjKinds;

    /// The objects of `kind` whose name matches `pattern`, in ascending order of their index.
    /// Every matching step comes out of `budget`.
    ///
    /// # Errors
    /// `TIM0107` when the budget runs out.
    fn find(
        &self,
        kind: QueryKind,
        pattern: &Pattern,
        budget: &mut u64,
    ) -> Result<Vec<ObjRef>, Diagnostic>;

    /// The pins of module instances (hierarchy pins) whose name matches `pattern`, with the flat
    /// net each is on and the instance it belongs to. A flat netlist has leaf pins only, so a
    /// hierarchy pin of the constraints (`top/u_buf/clk_o`) is found here; it stands for the
    /// crossing of its net at the border of the instance. A source without hierarchy pins
    /// finds none.
    ///
    /// # Errors
    /// `TIM0107` when the budget runs out.
    fn hier_pins(&self, _pattern: &Pattern, _budget: &mut u64) -> Result<Vec<HierPin>, Diagnostic> {
        Ok(Vec::new())
    }

    /// For `out` the output pin of a boundary buffer (the cell that keeps a port bit of a
    /// dissolved scope because a constraint named it; a constraint finds the pin as
    /// `scope/port[bit]` as well as by the name of the cell): `Some` with the flat net on the
    /// input of the buffer, `None` for the net of an input that nothing connects. `None` for any
    /// other pin.
    fn boundary_input_net(&self, _out: SrcPin) -> Option<Option<u32>> {
        None
    }

    /// For `out` the output pin of a boundary buffer: the flat net it drives, so that the pin
    /// and a net of the same name are one object. `None` for any other pin or a pin that drives
    /// no net.
    fn boundary_output_net(&self, _out: SrcPin) -> Option<u32> {
        None
    }

    /// The scope that a pin pattern names when the record of the hierarchy has that scope
    /// dissolved: the synthesis took its border out and kept no pin of it, so a pattern such as
    /// `u1/clk_o` finds nothing for a reason of its own. `None` when the pattern names no
    /// recorded scope, or one whose border is kept. One lookup in the path index of the record.
    fn dissolved_pin_scope(&self, _pattern: &Pattern) -> Option<String> {
        None
    }

    /// Whether the stage `lower` chose the pins to keep before constraint file `file` (an index
    /// of the files the timer reads, those of one mode) was stored: the record of the hierarchy
    /// holds the number of files of all modes it saw, and a file whose stored index is that number
    /// or more is late. `false` when the record holds none.
    fn pins_chosen_before(&self, _file: u32) -> bool {
        false
    }

    /// The pins that the hierarchy pin `pin` stands for on the far side of its border, derived
    /// from the hierarchy the source keeps. An input pin: what the net of its port reaches
    /// inside the instance without leaving by another port. An output pin: what the net of the
    /// pin reaches in the parent (other instances, the ports of the parent and what they reach
    /// further up), also back into the same instance by another pin. An inout pin: both. Cell
    /// pins and ports of the design, drivers among them; the caller keeps the sinks. A pin that
    /// a flatten removed is read from the sinks the record lists for it; the error is the reason
    /// when one of them is gone or no longer reached from the net of the pin (a stale pin).
    ///
    /// # Errors
    /// The reason the pin is stale.
    fn hier_far(&self, _pin: &HierPin) -> Result<Far, String> {
        Ok(Far::default())
    }

    /// The name of an object, with `/` between the levels of the hierarchy.
    fn name(&self, obj: ObjRef) -> String;

    /// Every name that [`ObjectIndex::find`] matches the object by. A net joined from several
    /// nets of a hierarchy has the flat name of each member; every other object has its
    /// [`ObjectIndex::name`] only.
    fn all_names(&self, obj: ObjRef) -> Vec<String>;

    /// The kind of a port: [`PinKind::InPort`], [`PinKind::OutPort`] or [`PinKind::InOutPort`].
    /// `None` for a pin that is not a port of the design.
    fn port_kind(&self, pin: SrcPin) -> Option<PinKind>;

    /// The library cell of the cell at this index of [`GraphInput::cells`], if it is one.
    fn lib_cell(&self, cell: u32) -> Option<LibCellId>;
}

/// A source of timing graphs.
pub trait TimingSource: Send + Sync {
    /// Flat pins, nets and cells, in source ID order. `lib` is the packed library that the
    /// [`CellModel::Lib`] cells refer to.
    ///
    /// # Errors
    /// A diagnostic for a source that cannot be timed, such as a net with two drivers
    /// (`TIM0104`). `KRN0003` when `job` is cancelled.
    fn input(&self, lib: &PackedLib, job: &Job) -> Result<GraphInput, Diagnostic>;

    /// Name lookup for constraint resolution, limited to what this source names.
    fn objects(&self) -> &dyn ObjectIndex;

    /// Names for messages.
    fn names(&self) -> &dyn Names;

    /// The location of a pin in DBU at the positions `at`, or `None` when the pin is not placed
    /// (the wire model then has no length to use). The netlist source reads `at`; a source with
    /// positions of its own may ignore it.
    fn location(&self, pin: SrcPin, at: &crate::para::Placed<'_>) -> Option<Point>;

    /// The source as a [`netlist::NetlistSource`], which the timer can bring up to date with
    /// a later snapshot of its database (`Timer::sync`). Every other source has none, and a
    /// timer on it rebuilds from the database on a sync.
    fn as_netlist_mut(&mut self) -> Option<&mut netlist::NetlistSource> {
        None
    }

    /// The source as a [`netlist::NetlistSource`], to read the design it holds.
    fn as_netlist(&self) -> Option<&netlist::NetlistSource> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obj_kinds_is_a_set() {
        let k = ObjKinds::none()
            .with(QueryKind::Port)
            .with(QueryKind::Register);
        assert!(k.contains(QueryKind::Port) && k.contains(QueryKind::Register));
        assert!(!k.contains(QueryKind::Pin) && !k.contains(QueryKind::Cell));
        assert!(!k.contains(QueryKind::Net));
        assert!(!ObjKinds::none().contains(QueryKind::Port));
    }

    #[test]
    fn drive_rules_by_kind() {
        let all = [
            PinKind::InPort,
            PinKind::OutPort,
            PinKind::CellIn,
            PinKind::CellOut,
            PinKind::CellInOut,
            PinKind::InOutPort,
        ];
        let strong: Vec<_> = all.into_iter().filter(|k| k.drives()).collect();
        assert_eq!(strong, [PinKind::InPort, PinKind::CellOut]);
        let weak: Vec<_> = all
            .into_iter()
            .filter(|k| k.role() == PinRole::DriverIfAlone)
            .collect();
        assert_eq!(weak, [PinKind::CellInOut, PinKind::InOutPort]);
    }
}
