//! The I/O tables of the pin rule file: the offset of the ring, the cells that fill a role, the
//! nets of the supply pins, the pad ports of each guide and the supply pads.
//!
//! The library's supply domain is a hint. The tables decide which pad feeds which chip net, and
//! whether the core and I/O grounds are separate nets or one. Where a decided library hint and
//! the file disagree, [`codes::IO_HINT`] says so and the file wins. A role that the library leaves
//! ambiguous is named by `io_cells`; a name outside the candidates is an error.
//!
//! Guides are named by a string (`bottom`, `right`, `top`, `left` for now), never an edge enum,
//! so a later kind of guide needs no new rule. [`build`] expands the port patterns, converts
//! microns to DBU and checks every table against the top module's ports, its instances and the
//! library's I/O cell roles.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use craft_core::units::DbuPerMicron;
use craft_db::library::io::{Domain, IoCell, IoRole, Polarity, Role};
use craft_db::library::{Library, PinUse};
use serde::{Deserialize, Serialize};

use crate::codes;
use crate::file::{RuleFile, expand};
use crate::ports::PortRules;

/// The sides of a drawn cell that `io_cells bond_side` may name.
pub const BOND_SIDES: [&str; 4] = ["north", "south", "east", "west"];

/// The names of the default guides: the four sides of the die, each a full side at the offset.
pub const GUIDES: [&str; 4] = ["bottom", "right", "top", "left"];

/// A supply role of a pad: the net it feeds.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SupplyRole {
    /// Power of the core.
    CorePower,
    /// Ground of the core.
    CoreGround,
    /// Power of the I/O ring.
    IoPower,
    /// Ground of the I/O ring.
    IoGround,
}

impl SupplyRole {
    /// The four roles in table order.
    pub const ALL: [SupplyRole; 4] = [
        SupplyRole::CorePower,
        SupplyRole::CoreGround,
        SupplyRole::IoPower,
        SupplyRole::IoGround,
    ];

    /// The key of the role in the rule file.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            SupplyRole::CorePower => "core_power",
            SupplyRole::CoreGround => "core_ground",
            SupplyRole::IoPower => "io_power",
            SupplyRole::IoGround => "io_ground",
        }
    }

    /// Whether the role is power or ground.
    #[must_use]
    pub fn polarity(self) -> Polarity {
        match self {
            SupplyRole::CorePower | SupplyRole::IoPower => Polarity::Power,
            SupplyRole::CoreGround | SupplyRole::IoGround => Polarity::Ground,
        }
    }

    fn core(self) -> bool {
        matches!(self, SupplyRole::CorePower | SupplyRole::CoreGround)
    }
}

/// How the pads of a group spread along their guide.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SpacingKind {
    /// The free length is spread equally.
    Even,
    /// From the start of the guide, or `from_um`, with no gap.
    Packed,
    /// Every `pitch_um`.
    Pitch,
}

/// The `io` table.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileIo {
    /// The die edge to the outer edge of the I/O cells, in microns.
    pub offset_um: f64,
    /// The position grid in microns; not given: the site of the pads, else the narrowest
    /// filler (note `PIN0058`).
    #[serde(default)]
    pub slot_um: Option<f64>,
    /// How an absolute position (`io_pad at_um`, `io_supply at_um`) that is not a step of the
    /// position grid is treated. Not given: it is `PIN0060`. `nearest`: it takes the nearest
    /// step of its guide, a tie going to the higher coordinate of the die (note `PIN0065`).
    #[serde(default)]
    pub snap: Option<SnapKind>,
}

/// What an off-grid absolute position becomes.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SnapKind {
    /// The nearest step of the grid of the guide.
    Nearest,
}

/// The `io_cells` table: names of cells for roles.
#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct FileIoCells {
    /// The corner cell.
    #[serde(default)]
    pub corner: Option<String>,
    /// The fillers.
    #[serde(default)]
    pub fillers: Option<Vec<String>>,
    /// The bond pad.
    #[serde(default)]
    pub bond_pad: Option<String>,
    /// The side of the drawn pad cell that holds the bond pad, for the supply pads whose
    /// Liberty file marks no pad pin: `north`, `south`, `east` or `west`.
    #[serde(default)]
    pub bond_side: Option<String>,
    /// The pad of core power.
    #[serde(default)]
    pub core_power: Option<String>,
    /// The pad of core ground.
    #[serde(default)]
    pub core_ground: Option<String>,
    /// The pad of I/O power.
    #[serde(default)]
    pub io_power: Option<String>,
    /// The pad of I/O ground.
    #[serde(default)]
    pub io_ground: Option<String>,
}

/// An `io_pad_cell` table: what the file says of one pad cell that the library cannot decide.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileIoPadCell {
    /// The cell; a signal pad.
    pub cell: String,
    /// The outer pin of the pad: the pin that is the bond pad.
    pub pad_pin: String,
    /// The pins of the cell that are power supplies, by name.
    #[serde(default)]
    pub power_pins: Vec<String>,
    /// The pins of the cell that are ground supplies, by name.
    #[serde(default)]
    pub ground_pins: Vec<String>,
}

/// The `io_supply_nets` table: the net of each supply role.
#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct FileSupplyNets {
    /// Net of core power.
    #[serde(default)]
    pub core_power: Option<String>,
    /// Net of core ground.
    #[serde(default)]
    pub core_ground: Option<String>,
    /// Net of I/O power.
    #[serde(default)]
    pub io_power: Option<String>,
    /// Net of I/O ground.
    #[serde(default)]
    pub io_ground: Option<String>,
}

/// An `io_group` table.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileIoGroup {
    /// The name, unique among the I/O groups.
    pub name: String,
    /// The guide.
    pub guide: String,
    /// Pad port names or patterns, in order.
    pub ports: Vec<String>,
    /// Whether the pads follow the list order counter-clockwise.
    pub ordered: bool,
    /// How the pads spread.
    pub spacing: SpacingKind,
    /// The pitch in microns, for `spacing = "pitch"` only.
    #[serde(default)]
    pub pitch_um: Option<f64>,
    /// The start of the interval of the guide the group stays in, in microns.
    #[serde(default)]
    pub from_um: Option<f64>,
    /// The end of that interval, in microns.
    #[serde(default)]
    pub to_um: Option<f64>,
}

/// An `io_pad` table: one pad at an absolute position.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileIoPad {
    /// The pad port.
    pub port: String,
    /// The guide.
    pub guide: String,
    /// The position along the guide from its start, in microns.
    pub at_um: f64,
}

/// An `io_supply` table: one supply pad.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileIoSupply {
    /// The name of the instance.
    pub name: String,
    /// The role.
    pub role: SupplyRole,
    /// The guide.
    pub guide: String,
    /// The pad port or supply pad it follows.
    #[serde(default)]
    pub after: Option<String>,
    /// The position along the guide in microns.
    #[serde(default)]
    pub at_um: Option<f64>,
}

/// How the pads of a stored group spread.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spacing {
    /// The free length is spread equally.
    Even,
    /// From the start of the guide, or the start of the interval, with no gap.
    Packed,
    /// Every this many DBU.
    Pitch(i64),
}

/// A stored group of pad ports on a guide.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IoGroup {
    /// The name.
    pub name: String,
    /// The guide.
    pub guide: String,
    /// The ports, in order.
    pub ports: Vec<String>,
    /// Whether the pads follow the order.
    pub ordered: bool,
    /// The spread.
    pub spacing: Spacing,
    /// The start of the interval in DBU along the guide.
    pub from: Option<i64>,
    /// The end of the interval in DBU.
    pub to: Option<i64>,
}

/// A stored pad at an absolute position.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IoPad {
    /// The port.
    pub port: String,
    /// The guide.
    pub guide: String,
    /// The position in DBU along the guide.
    pub at: i64,
}

/// The place of a supply pad.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SupplyPlace {
    /// After the named pad port or supply pad.
    After(String),
    /// At a position in DBU along the guide.
    At(i64),
}

/// A stored supply pad.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IoSupply {
    /// The instance name.
    pub name: String,
    /// The role.
    pub role: SupplyRole,
    /// The guide.
    pub guide: String,
    /// The place.
    pub place: SupplyPlace,
}

/// A stored `io_ring_nets` entry: the chip net of the ring rails with a pin name.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RingNetRule {
    /// The pin name of the ring cells, or a path-free pattern with `*` and `?`.
    pub pin: String,
    /// The chip supply net the rail is on.
    pub net: String,
}

/// The cells the file names for roles.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct IoCellNames {
    /// The corner.
    pub corner: Option<String>,
    /// The fillers; empty when not named.
    pub fillers: Vec<String>,
    /// The bond pad.
    pub bond_pad: Option<String>,
    /// The side of the drawn pad cell that holds the bond pad, for the supply pads whose
    /// Liberty file marks no pad pin (one of [`BOND_SIDES`]).
    pub bond_side: Option<String>,
    /// The pad of each supply role, in the order of [`SupplyRole::ALL`].
    pub supply: [Option<String>; 4],
}

/// A stored `io_pad_cell` entry: a cell the file makes a signal pad, with its outer pin and the
/// use of its supply pins.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IoPadCell {
    /// The cell.
    pub cell: String,
    /// The outer pin of the pad.
    pub pad_pin: String,
    /// The pins that are power supplies, in the order of the file.
    pub power_pins: Vec<String>,
    /// The pins that are ground supplies, in the order of the file.
    pub ground_pins: Vec<String>,
}

/// The I/O rules of a design.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IoRules {
    /// The offset of the ring from the die edge in DBU.
    pub offset: i64,
    /// The position grid in DBU as the file gave it.
    pub slot: Option<i64>,
    /// The named cells.
    pub cells: IoCellNames,
    /// The net of each supply role, in the order of [`SupplyRole::ALL`].
    pub supply_nets: [Option<String>; 4],
    /// The groups of pad ports.
    pub groups: Vec<IoGroup>,
    /// The pads at absolute positions.
    pub pads: Vec<IoPad>,
    /// The supply pads.
    pub supplies: Vec<IoSupply>,
    /// The chip net of each ring rail by pin name, sorted by pin, each pin once.
    pub ring_nets: Vec<RingNetRule>,
    /// The cells that the file makes signal pads, sorted by cell, each cell once.
    #[serde(default)]
    pub pad_cells: Vec<IoPadCell>,
}

impl IoRules {
    /// The `io_pad_cell` entry of the cell `name`.
    #[must_use]
    pub fn pad_cell(&self, name: &str) -> Option<&IoPadCell> {
        self.pad_cells.iter().find(|p| p.cell == name)
    }

    /// The chip net of the ring rails named `pin`: the entry with exactly that name, else the
    /// first entry (in the order of the list) whose pattern matches. `None` when no entry names
    /// the pin.
    #[must_use]
    pub fn ring_net(&self, pin: &str) -> Option<&str> {
        self.ring_nets
            .iter()
            .find(|r| r.pin == pin)
            .or_else(|| {
                self.ring_nets
                    .iter()
                    .find(|r| r.pin.contains(['*', '?']) && craft_core::names::glob(&r.pin, pin))
            })
            .map(|r| r.net.as_str())
    }

    /// The net of `role`.
    #[must_use]
    pub fn net(&self, role: SupplyRole) -> Option<&str> {
        self.supply_nets[role as usize].as_deref()
    }

    /// The cell named for the supply role `role`.
    #[must_use]
    pub fn supply_cell(&self, role: SupplyRole) -> Option<&str> {
        self.cells.supply[role as usize].as_deref()
    }

    /// Checks the values inside a stored record.
    ///
    /// # Errors
    /// The first rule that fails.
    pub fn validate(&self) -> Result<(), String> {
        if self.offset < 0 || self.slot.is_some_and(|s| s <= 0) {
            return Err("has a negative I/O offset or a slot grid of 0 or less".to_owned());
        }
        if self
            .cells
            .bond_side
            .as_ref()
            .is_some_and(|s| !BOND_SIDES.contains(&s.as_str()))
        {
            return Err("has a bond side that is not north, south, east or west".to_owned());
        }
        if self.ring_nets.windows(2).any(|w| w[0].pin >= w[1].pin)
            || self.ring_nets.iter().any(|r| {
                r.pin.is_empty() || craft_core::hier_name::has_sep(&r.pin) || r.net.is_empty()
            })
        {
            return Err(
                "has io_ring_nets entries that are not sorted by pin, repeat a pin, or have an empty or path pin or an empty net"
                    .to_owned(),
            );
        }
        if self.pad_cells.windows(2).any(|w| w[0].cell >= w[1].cell)
            || self.pad_cells.iter().any(|p| {
                p.cell.is_empty()
                    || p.pad_pin.is_empty()
                    || p.power_pins
                        .iter()
                        .chain(&p.ground_pins)
                        .any(|n| n.is_empty() || *n == p.pad_pin)
                    || p.power_pins.iter().any(|n| p.ground_pins.contains(n))
            })
        {
            return Err(
                "has io_pad_cell entries that are not sorted by cell, repeat a cell, have an empty name, name the pad pin as a supply or a pin as power and ground"
                    .to_owned(),
            );
        }
        let guide_ok = |g: &str| GUIDES.contains(&g);
        let mut names = BTreeSet::new();
        for g in &self.groups {
            let bad_interval = match (g.from, g.to) {
                (Some(f), Some(t)) => f < 0 || f >= t,
                (Some(f), None) => f < 0,
                (None, Some(t)) => t <= 0,
                (None, None) => false,
            };
            if g.name.is_empty()
                || !names.insert(g.name.as_str())
                || g.ports.is_empty()
                || !guide_ok(&g.guide)
                || bad_interval
                || matches!(g.spacing, Spacing::Pitch(p) if p <= 0)
            {
                return Err(format!("has a bad I/O group `{}`", g.name));
            }
        }
        for p in &self.pads {
            if p.at < 0 || !guide_ok(&p.guide) {
                return Err(format!("has a bad I/O pad `{}`", p.port));
            }
        }
        for s in &self.supplies {
            let place_bad = matches!(s.place, SupplyPlace::At(a) if a < 0);
            if !guide_ok(&s.guide) || place_bad {
                return Err(format!("has a bad supply pad `{}`", s.name));
            }
        }
        // The checks that `build` makes on the tables alone.
        let rules = |e: Diagnostic| format!("has bad I/O rules: {}", e.message);
        let owner = pad_owners(&self.groups, &self.pads).map_err(rules)?;
        if let Some(r) = self
            .ring_nets
            .iter()
            .find(|r| owner.contains_key(r.net.as_str()))
        {
            return Err(format!(
                "has an io_ring_nets entry {} on the net {}, which is the name of a pad port",
                r.pin, r.net
            ));
        }
        check_supply_names(&owner, &self.supplies).map_err(rules)?;
        check_after(&self.groups, &self.pads, &self.supplies).map_err(rules)?;
        check_fillers(&self.cells.fillers).map_err(rules)?;
        check_nets(&self.supply_nets, &owner, &self.supplies).map_err(rules)?;
        Ok(())
    }
}

/// What [`build`] makes.
#[derive(Clone, Debug, PartialEq)]
pub struct IoBuilt {
    /// The rules; `None` when the file has no I/O table.
    pub rules: Option<IoRules>,
    /// The warnings and notes, in order.
    pub notes: Vec<Diagnostic>,
}

fn bad(msg: String) -> Diagnostic {
    Diagnostic::new(codes::IO_BAD_VALUE, msg)
}

/// A value in microns as a whole number of DBU, or `None` for a value that is not finite or not
/// whole.
fn um(units: DbuPerMicron, v: f64) -> Option<i64> {
    if !v.is_finite() {
        return None;
    }
    units.to_dbu(v).ok().map(i64::from)
}

fn dbu_value(units: DbuPerMicron, rule: &str, key: &str, v: f64) -> Result<i64, Diagnostic> {
    um(units, v).ok_or_else(|| {
        bad(format!(
            "{rule} has {key} = {v}; it must be a finite whole number of DBU ({} per micron) within the coordinate range",
            units.get()
        ))
    })
}

fn check_guide(rule: &str, guide: &str) -> Result<(), Diagnostic> {
    if GUIDES.contains(&guide) {
        Ok(())
    } else {
        Err(Diagnostic::new(
            codes::IO_UNKNOWN_GUIDE,
            format!(
                "{rule} names guide {guide}; the guides are {}",
                GUIDES.join(", ")
            ),
        ))
    }
}

fn role_name(r: IoRole) -> &'static str {
    match r {
        IoRole::SignalPad => "signal pad",
        IoRole::SupplyPad => "supply pad",
        IoRole::Corner => "corner",
        IoRole::Filler => "filler",
        IoRole::BondPad => "bond pad",
        IoRole::Bump => "bump",
        IoRole::Break => "break",
    }
}

fn role_text(r: &Role) -> String {
    match r {
        Role::Decided(d) => format!("{} (decided by a library marker)", role_name(*d)),
        Role::Ambiguous(v) => format!(
            "one of {} (no marker decides)",
            v.iter()
                .map(|r| role_name(*r))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The I/O cells of the libraries with their library.
struct Cells<'a> {
    all: Vec<(&'a Library, IoCell)>,
    /// The index in the list of libraries of the library of each cell of `all`.
    lib_of: Vec<usize>,
    /// The position in `all` of each cell by name (the first, as a name is in one library).
    by_name: BTreeMap<&'a str, usize>,
}

impl<'a> Cells<'a> {
    fn new(libs: &[&'a Library]) -> Self {
        let mut all = Vec::new();
        let mut lib_of = Vec::new();
        for (at, &l) in libs.iter().enumerate() {
            for c in l.io_cells() {
                all.push((l, c));
                lib_of.push(at);
            }
        }
        let mut by_name = BTreeMap::new();
        for (i, (l, c)) in all.iter().enumerate() {
            by_name
                .entry(l.masters[c.master].name.as_str())
                .or_insert(i);
        }
        Cells {
            all,
            lib_of,
            by_name,
        }
    }

    fn find(&self, name: &str) -> Option<&(&'a Library, IoCell)> {
        self.by_name.get(name).map(|&i| &self.all[i])
    }
}

/// Checks an `io_pad_cell` entry against the libraries: the cell is an I/O cell that may be a
/// signal pad, and the pins it names are pins of the cell.
#[allow(
    clippy::too_many_lines,
    reason = "the checks of one entry against its cell, in order"
)]
fn check_pad_cell(cells: &Cells<'_>, r: &FileIoPadCell) -> Result<IoPadCell, Diagnostic> {
    let rule = format!("io_pad_cell {}", r.cell);
    let Some((lib, cell)) = cells.find(&r.cell) else {
        return Err(Diagnostic::new(
            codes::IO_PAD_CELL_CELL,
            format!(
                "{rule}: no library of the design has this cell as an I/O cell (a cell of LEF class PAD)"
            ),
        ));
    };
    let fits = match &cell.role {
        Role::Decided(x) => *x == IoRole::SignalPad,
        Role::Ambiguous(c) => c.contains(&IoRole::SignalPad),
    };
    if !fits {
        return Err(Diagnostic::new(
            codes::IO_PAD_CELL_CELL,
            format!(
                "{rule}: the library gives the cell the role {}, which is not a signal pad",
                role_text(&cell.role)
            ),
        ));
    }
    let m = &lib.masters[cell.master];
    let pin_err = |msg: String| Diagnostic::new(codes::IO_PAD_CELL_PIN, format!("{rule}: {msg}"));
    let has = |n: &str| m.pins.iter().any(|p| p.name == n);
    // The entry fills what the library leaves open: Liberty names the pad pin of a cell that
    // marks one, and the LEF gives a pin its supply use.
    let marked: Vec<&str> = m
        .pins
        .iter()
        .filter(|p| !matches!(p.use_, PinUse::Power | PinUse::Ground))
        .filter(|p| p.pad.as_ref().is_some_and(|d| d.is_pad))
        .map(|p| p.name.as_str())
        .collect();
    if has(&r.pad_pin) && !marked.is_empty() && !marked.contains(&r.pad_pin.as_str()) {
        return Err(Diagnostic::new(
            codes::IO_PAD_CELL_MARKED,
            format!(
                "{rule}: pad_pin is {}, and Liberty marks {} as the pad pin",
                r.pad_pin,
                marked.join(", ")
            ),
        ));
    }
    for (key, list, other) in [
        ("power_pins", &r.power_pins, PinUse::Ground),
        ("ground_pins", &r.ground_pins, PinUse::Power),
    ] {
        if let Some(n) = list
            .iter()
            .find(|n| m.pins.iter().any(|p| p.name == **n && p.use_ == other))
        {
            return Err(Diagnostic::new(
                codes::IO_PAD_CELL_USE,
                format!(
                    "{rule}: {key} names {n}, whose LEF use is {}",
                    if other == PinUse::Ground {
                        "ground"
                    } else {
                        "power"
                    }
                ),
            ));
        }
    }
    if !has(&r.pad_pin) {
        return Err(pin_err(format!(
            "pad_pin {} is not a pin of the cell",
            r.pad_pin
        )));
    }
    for (key, list) in [
        ("power_pins", &r.power_pins),
        ("ground_pins", &r.ground_pins),
    ] {
        for n in list {
            if !has(n) {
                return Err(pin_err(format!(
                    "{key} names {n}, which is not a pin of the cell"
                )));
            }
            if *n == r.pad_pin {
                return Err(pin_err(format!(
                    "{key} names {n}, which is the pad pin; the outer pin is no supply"
                )));
            }
        }
    }
    if let Some(n) = r.power_pins.iter().find(|n| r.ground_pins.contains(n)) {
        return Err(pin_err(format!(
            "the pin {n} is in power_pins and in ground_pins"
        )));
    }
    for list in [&r.power_pins, &r.ground_pins] {
        if let Some(n) = list
            .iter()
            .find(|n| list.iter().filter(|m| m == n).count() > 1)
        {
            return Err(pin_err(format!("the pin {n} is named twice in one list")));
        }
    }
    Ok(IoPadCell {
        cell: r.cell.clone(),
        pad_pin: r.pad_pin.clone(),
        power_pins: r.power_pins.clone(),
        ground_pins: r.ground_pins.clone(),
    })
}

/// What a named cell must be.
#[derive(Clone, Copy)]
enum Want {
    Role(IoRole),
    Supply(SupplyRole),
}

/// Checks that the cell `name` named for `key` can fill the role. Returns the warning when the
/// library's decided domain hint disagrees.
fn check_cell(
    libs: &[&Library],
    cells: &Cells<'_>,
    key: &str,
    name: &str,
    want: Want,
) -> Result<Option<Diagnostic>, Diagnostic> {
    let Some((lib, cell)) = cells.find(name) else {
        let master = libs.iter().find_map(|l| {
            l.masters
                .binary_search_by(|m| m.name.as_str().cmp(name))
                .ok()
                .map(|i| &l.masters[i])
        });
        let known = master.is_some();
        // A cell with no I/O marker (a filler slice drawn as a block, say) is named by the file
        // for a corner, filler or bond pad role: nothing in the library contradicts the file,
        // unless it is a logic cell of the core rows.
        let core = master.is_some_and(|m| {
            use craft_db::library::MasterClass::{
                Core, CoreAntenna, CoreFeedthru, CoreSpacer, CoreTieHigh, CoreTieLow, CoreWelltap,
            };
            matches!(
                m.class,
                Core | CoreSpacer
                    | CoreWelltap
                    | CoreAntenna
                    | CoreTieHigh
                    | CoreTieLow
                    | CoreFeedthru
            )
        });
        if known
            && !core
            && matches!(
                want,
                Want::Role(IoRole::Corner | IoRole::Filler | IoRole::BondPad)
            )
        {
            return Ok(None);
        }
        return Err(Diagnostic::new(
            codes::IO_UNKNOWN_CELL,
            if core {
                format!(
                    "io_cells {key} names {name}, which is a cell of the core rows (LEF class CORE); a corner, filler or bond pad is a pad, block, endcap, cover or ring cell"
                )
            } else if known {
                format!(
                    "io_cells {key} names {name}, which is a cell of the library but not an I/O cell; name a pad, corner, filler or bond pad cell"
                )
            } else {
                format!("io_cells {key} names {name}, which no library of the design has")
            },
        ));
    };
    let wanted = match want {
        Want::Role(r) => r,
        Want::Supply(_) => IoRole::SupplyPad,
    };
    let fits = match &cell.role {
        Role::Decided(d) => *d == wanted,
        Role::Ambiguous(v) => v.contains(&wanted),
    };
    if !fits {
        return Err(Diagnostic::new(
            codes::IO_ROLE_MISMATCH,
            format!(
                "io_cells {key} names {name}, which the library marks as {}; {key} needs a {}",
                role_text(&cell.role),
                role_name(wanted)
            ),
        ));
    }
    let Want::Supply(role) = want else {
        return Ok(None);
    };
    if !provides(lib, cell, role.polarity()) {
        return Err(Diagnostic::new(
            codes::IO_ROLE_MISMATCH,
            format!(
                "io_cells {key} names {name}, which has no {} pin in the library; {key} needs a {} pad",
                match role.polarity() {
                    Polarity::Power => "power",
                    Polarity::Ground => "ground",
                },
                match role.polarity() {
                    Polarity::Power => "power",
                    Polarity::Ground => "ground",
                }
            ),
        ));
    }
    if role.core() && io_ring_hint(cell, role.polarity()) {
        return Ok(Some(Diagnostic::new(
            codes::IO_HINT,
            format!(
                "io_cells {key} names {name} as a core supply pad, and the library puts its {} supply in the I/O ring (the rail powers or references the pad pins of a signal pad); the rule file decides, {name} feeds the core",
                match role.polarity() {
                    Polarity::Power => "power",
                    Polarity::Ground => "ground",
                }
            ),
        )));
    }
    Ok(None)
}

fn use_of(polarity: Polarity) -> PinUse {
    match polarity {
        Polarity::Power => PinUse::Power,
        Polarity::Ground => PinUse::Ground,
    }
}

/// Whether the supply pad `cell` can provide a supply of `polarity`, for a cell the file named:
/// when Liberty marks its supplies, one of them has it; else its LEF has a pin of that use. The
/// file decides, so a LEF pin is enough.
fn provides(lib: &Library, cell: &IoCell, polarity: Polarity) -> bool {
    if !cell.supplies.is_empty() {
        return cell.supplies.iter().any(|s| s.polarity == polarity);
    }
    lib.masters[cell.master]
        .pins
        .iter()
        .any(|p| p.use_ == use_of(polarity))
}

/// Whether the library decides the domain of every supply of `polarity` of the cell as the I/O
/// ring.
fn io_ring_hint(cell: &IoCell, polarity: Polarity) -> bool {
    let mut any = false;
    for s in cell.supplies.iter().filter(|s| s.polarity == polarity) {
        if s.domain != Some(Domain::Io) {
            return false;
        }
        any = true;
    }
    any
}

/// The supply pad cells the library offers for `role` when the file names none. `decided` are the
/// pads whose Liberty supplies include the polarity (and, for a core role, are not all in the I/O
/// ring): a marker decides them. `candidates` are the pads with no Liberty supplies and a LEF pin
/// of the polarity: any LEF power or ground pin of such a pad is no proof of one role, so they
/// are candidates only.
struct Offer {
    decided: Vec<String>,
    candidates: Vec<String>,
}

fn offered(cells: &Cells<'_>, role: SupplyRole) -> Offer {
    let mut out = Offer {
        decided: Vec::new(),
        candidates: Vec::new(),
    };
    for (l, c) in &cells.all {
        if c.role != Role::Decided(IoRole::SupplyPad) {
            continue;
        }
        let name = l.masters[c.master].name.clone();
        if c.supplies.is_empty() {
            if l.masters[c.master]
                .pins
                .iter()
                .any(|p| p.use_ == use_of(role.polarity()))
            {
                out.candidates.push(name);
            }
        } else if c.supplies.iter().any(|s| s.polarity == role.polarity())
            && !(role.core() && io_ring_hint(c, role.polarity()))
        {
            out.decided.push(name);
        }
    }
    out
}

/// The cells of a role that the rules and the libraries give, for the I/O steps that make
/// cells: the corner, the fillers and the bond pad.
///
/// A cell named in `io_cells` is checked again against the libraries. Without a name, the cells
/// the library decides for the role (none for a bond pad, as a library marker never decides it
/// alone). Each entry is the index of the library in `libs` and the index of the master in its
/// `Library::masters`, in the order of the names, else in master order.
///
/// # Errors
/// `PIN0051` and `PIN0052` for a named cell the libraries no longer give or whose role does not
/// fit.
pub fn role_cells(
    io: &IoRules,
    libs: &[&Library],
    role: IoRole,
) -> Result<Vec<(usize, usize)>, Diagnostic> {
    let cells = Cells::new(libs);
    let (key, names): (&str, Vec<&str>) = match role {
        IoRole::Corner => (
            "corner",
            io.cells.corner.iter().map(String::as_str).collect(),
        ),
        IoRole::Filler => (
            "fillers",
            io.cells.fillers.iter().map(String::as_str).collect(),
        ),
        IoRole::BondPad => (
            "bond_pad",
            io.cells.bond_pad.iter().map(String::as_str).collect(),
        ),
        _ => return Ok(Vec::new()),
    };
    let mut out = Vec::new();
    if names.is_empty() {
        for (i, (_, c)) in cells.all.iter().enumerate() {
            if c.role == Role::Decided(role) {
                out.push((cells.lib_of[i], c.master));
            }
        }
        return Ok(out);
    }
    for name in names {
        check_cell(libs, &cells, key, name, Want::Role(role))?;
        let found = libs.iter().enumerate().find_map(|(li, l)| {
            l.masters
                .binary_search_by(|m| m.name.as_str().cmp(name))
                .ok()
                .map(|mi| (li, mi))
        });
        let Some(hit) = found else {
            return Err(Diagnostic::new(
                codes::IO_UNKNOWN_CELL,
                format!("io_cells {key} names {name}, which no library of the design has"),
            ));
        };
        out.push(hit);
    }
    Ok(out)
}

/// The first names of `v`, joined, with the count of the rest.
fn list_names(v: &[String]) -> String {
    const SHOWN: usize = 8;
    let mut t = v.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
    if v.len() > SHOWN {
        let _ = write!(t, " and {} more", v.len() - SHOWN);
    }
    t
}

/// What the I/O cells give for the position grid.
#[allow(clippy::large_enum_variant, reason = "built once per read")]
enum Derived {
    /// Nothing.
    None,
    /// The widths of the sites that the signal and supply pads name, with the site names.
    Sites(Vec<(i64, String)>),
    /// The width of the narrowest filler, with the note that says so.
    Filler(i64, Diagnostic),
}

/// The position grid in DBU and, when it comes from the narrowest filler, the note that says so.
///
/// The grid is `slot_um` when given. Otherwise it is the width of the site that the signal and
/// supply pads name (when they all name sites of one width), else the width of the narrowest
/// filler named by `io_cells` or decided by the library (note `PIN0058`). A given `slot_um` must
/// be a multiple of the width of every pad site, or of the narrowest filler when no pad names a
/// site. `dbu_per_micron` is that of the design, for the note.
///
/// # Errors
/// `PIN0057` when no grid can be derived and `slot_um` is not given; `PIN0059` when `slot_um` is
/// not a multiple of the derived widths.
pub fn position_grid(
    io: &IoRules,
    libs: &[&Library],
    dbu_per_micron: u32,
) -> Result<(i64, Option<Diagnostic>), Diagnostic> {
    let cells = Cells::new(libs);
    let derived = derive_grid(io, libs, &cells, dbu_per_micron);
    let off = |s: i64, what: String| {
        Diagnostic::new(
            codes::IO_SLOT_GRID,
            format!(
                "slot_um is {s} DBU, which is not a multiple of {what}; the cells could not close every gap; give a multiple of it"
            ),
        )
    };
    match (io.slot, derived) {
        (Some(s), Derived::Sites(v)) => {
            if v.iter().any(|(w, _)| s % w != 0) {
                let what = if let [(w, _)] = &v[..] {
                    format!("the position grid of {w} DBU that the I/O cells give")
                } else {
                    format!(
                        "the width of every pad site ({})",
                        v.iter()
                            .map(|(w, n)| format!("{n} ({w} DBU)"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                return Err(off(s, what));
            }
            Ok((s, None))
        }
        (Some(s), Derived::Filler(w, _)) => {
            if s % w != 0 {
                return Err(off(
                    s,
                    format!("the position grid of {w} DBU that the I/O cells give"),
                ));
            }
            Ok((s, None))
        }
        (Some(s), Derived::None) => Ok((s, None)),
        (None, Derived::Sites(v)) => {
            if let [(w, _)] = &v[..] {
                return Ok((*w, None));
            }
            let list: Vec<String> = v.iter().map(|(w, n)| format!("{n} ({w} DBU)")).collect();
            Err(Diagnostic::new(
                codes::IO_NO_GRID,
                format!(
                    "the pads name sites of different widths ({}); give slot_um in the io table",
                    list.join(", ")
                ),
            ))
        }
        (None, Derived::Filler(w, note)) => Ok((w, Some(note))),
        (None, Derived::None) => Err(Diagnostic::new(
            codes::IO_NO_GRID,
            "the position grid of the I/O cells is not known: the pads name no site and no filler is named in io_cells or decided by the library; give slot_um in the io table",
        )),
    }
}

fn derive_grid(io: &IoRules, libs: &[&Library], cells: &Cells<'_>, dbu_per_micron: u32) -> Derived {
    let mut sites: BTreeMap<i64, String> = BTreeMap::new();
    for (l, c) in &cells.all {
        let pad = match &c.role {
            Role::Decided(r) => matches!(r, IoRole::SignalPad | IoRole::SupplyPad),
            Role::Ambiguous(v) => v
                .iter()
                .any(|r| matches!(r, IoRole::SignalPad | IoRole::SupplyPad)),
        };
        if !pad {
            continue;
        }
        if let Some(site) = l.masters[c.master]
            .site
            .and_then(|s| l.sites.get(s.index()))
        {
            sites.insert(i64::from(site.size.x), site.name.clone());
        }
    }
    if !sites.is_empty() {
        return Derived::Sites(sites.into_iter().collect());
    }
    // The fillers: those io_cells names, else those the library decides.
    let named: BTreeSet<&str> = io.cells.fillers.iter().map(String::as_str).collect();
    let mut fillers: Vec<(i64, String)> = Vec::new();
    for &l in libs {
        for m in &l.masters {
            let take = named.contains(m.name.as_str())
                || (named.is_empty()
                    && cells
                        .find(&m.name)
                        .is_some_and(|(_, c)| c.role == Role::Decided(IoRole::Filler)));
            if take {
                fillers.push((i64::from(m.size.x), m.name.clone()));
            }
        }
    }
    fillers.sort();
    let Some((w, name)) = fillers.into_iter().next() else {
        return Derived::None;
    };
    let um = f64::from(i32::try_from(w).unwrap_or(i32::MAX)) / f64::from(dbu_per_micron);
    Derived::Filler(
        w,
        Diagnostic::new(
            codes::IO_GRID_FILLER,
            format!(
                "the pads name no site: the position grid is {w} DBU ({um} um), the width of the narrowest filler {name}"
            ),
        ),
    )
}

/// The supply pad cell for `role` when the file names none: the one pad whose Liberty supplies
/// decide the role. `supply` is the name of the `io_supply` that needs it, for the message.
fn unnamed_supply(cells: &Cells<'_>, r: SupplyRole, supply: &str) -> Result<String, Diagnostic> {
    let o = offered(cells, r);
    let pol = match r.polarity() {
        Polarity::Power => "power",
        Polarity::Ground => "ground",
    };
    if o.decided.len() > 1 || !o.candidates.is_empty() {
        let all: Vec<String> = o.decided.iter().chain(&o.candidates).cloned().collect();
        let why = match (o.decided.len(), o.candidates.is_empty()) {
            (0, _) => "no library marker says which of them it is",
            (1, _) => {
                "one is decided by its Liberty supplies and the others have only LEF pins, which decide no role"
            }
            _ => "several fit",
        };
        return Err(Diagnostic::new(
            codes::IO_AMBIGUOUS_CELL,
            format!(
                "io_supply {supply} has the role {}, and io_cells names no cell for it; {why}: {}; name one in io_cells {}",
                r.key(),
                list_names(&all),
                r.key()
            ),
        ));
    }
    match o.decided.into_iter().next() {
        Some(only) => Ok(only),
        None => Err(Diagnostic::new(
            codes::IO_NO_SUPPLY_CELL,
            format!(
                "io_supply {supply} has the role {}, and the library has no supply pad with a {pol} pin that is not in the other domain; name the cell in io_cells {}",
                r.key(),
                r.key()
            ),
        )),
    }
}

/// The cell of the supply pad `supply` of role `role` at the time of placement: the cell
/// `io_cells` names (checked again against the libraries), else the one pad the library decides.
/// Libraries can change after the rules are set, so this checks again and never guesses. The
/// result is the index of the library in `libs` and the index of the master in its
/// `Library::masters`.
///
/// # Errors
/// `PIN0051` and `PIN0052` for a named cell the libraries no longer give or whose role does not
/// fit; `PIN0054` and `PIN0063` for an unnamed role without exactly one decided pad.
pub fn resolve_supply_cell(
    io: &IoRules,
    libs: &[&Library],
    role: SupplyRole,
    supply: &str,
) -> Result<(usize, usize), Diagnostic> {
    let cells = Cells::new(libs);
    let name = match io.supply_cell(role) {
        Some(name) => {
            check_cell(libs, &cells, role.key(), name, Want::Supply(role))?;
            name.to_owned()
        }
        None => unnamed_supply(&cells, role, supply)?,
    };
    // A named cell was found by `check_cell` and an unnamed one comes from `cells`, so the cell
    // is there; the error is the one meaning of `PIN0051` for a named cell.
    let i = cells.by_name.get(name.as_str()).copied().ok_or_else(|| {
        Diagnostic::new(
            codes::IO_UNKNOWN_CELL,
            format!("io_cells names {name}, which no library of the design has"),
        )
    })?;
    Ok((cells.lib_of[i], cells.all[i].1.master))
}

/// Builds the I/O rules of `file` for the top module with ports `ports`.
///
/// `libs` are the libraries of the design, `rules` the pin port rules of the same file and
/// `existing` the names among the supply pad names that an instance of the top module already
/// has.
///
/// # Errors
/// `PIN0044` to `PIN0057` and `PIN0059` to `PIN0064`; see the codes. `PIN0009` for a pad port the top
/// module does not have.
#[allow(
    clippy::too_many_lines,
    reason = "one pass per table, then the checks across tables"
)]
pub fn build(
    file: &RuleFile,
    ports: &[String],
    dbu_per_micron: u32,
    rules: &PortRules,
    libs: &[&Library],
    existing: &BTreeSet<String>,
) -> Result<IoBuilt, Diagnostic> {
    let any = file.io.is_some()
        || file.io_cells.is_some()
        || file.io_supply_nets.is_some()
        || file.io_ring_nets.is_some()
        || !file.io_pad_cells.is_empty()
        || !file.io_groups.is_empty()
        || !file.io_pads.is_empty()
        || !file.io_supplies.is_empty();
    if !any {
        return Ok(IoBuilt {
            rules: None,
            notes: Vec::new(),
        });
    }
    let Some(io) = &file.io else {
        return Err(Diagnostic::new(
            codes::IO_NO_TABLE,
            "the file has I/O tables (io_cells, io_supply_nets, io_ring_nets, io_group, io_pad or io_supply) and no io table; add [io] with offset_um",
        ));
    };
    let units = DbuPerMicron::new(dbu_per_micron)
        .map_err(|_| {
        Diagnostic::new(
            codes::IO_LIB_DBU,
            format!("the library has {dbu_per_micron} DBU per micron, which is not a valid database unit"),
        )
    })?;
    let mut notes = Vec::new();
    let offset = dbu_value(units, "the io table", "offset_um", io.offset_um)?;
    if offset < 0 {
        return Err(bad(format!(
            "the io table has offset_um = {}; it must be 0 or more",
            io.offset_um
        )));
    }
    let slot = match io.slot_um {
        Some(v) => {
            let s = dbu_value(units, "the io table", "slot_um", v)?;
            if s <= 0 {
                return Err(bad(format!(
                    "the io table has slot_um = {v}; it must be above 0"
                )));
            }
            Some(s)
        }
        None => None,
    };
    let names: HashSet<&str> = ports.iter().map(String::as_str).collect();

    // io_group
    let mut groups: Vec<IoGroup> = Vec::with_capacity(file.io_groups.len());
    for g in &file.io_groups {
        let rule = format!("io_group {}", g.name);
        if g.name.is_empty() {
            return Err(bad("an io_group has an empty name".to_owned()));
        }
        if groups.iter().any(|x| x.name == g.name) {
            return Err(bad(format!(
                "two io_group tables are named {}; give each its own name",
                g.name
            )));
        }
        check_guide(&rule, &g.guide)?;
        if g.ports.is_empty() {
            return Err(bad(format!("{rule} names no port")));
        }
        let spacing = match (g.spacing, g.pitch_um) {
            (SpacingKind::Even, None) => Spacing::Even,
            (SpacingKind::Packed, None) => Spacing::Packed,
            (SpacingKind::Pitch, Some(p)) => {
                let d = dbu_value(units, &rule, "pitch_um", p)?;
                if d <= 0 {
                    return Err(bad(format!(
                        "{rule} has pitch_um = {p}; it must be above 0"
                    )));
                }
                Spacing::Pitch(d)
            }
            (SpacingKind::Pitch, None) => {
                return Err(bad(format!(
                    "{rule} has spacing = \"pitch\" and no pitch_um; give the pitch"
                )));
            }
            (_, Some(_)) => {
                return Err(bad(format!(
                    "{rule} has pitch_um, which only spacing = \"pitch\" uses"
                )));
            }
        };
        let from = g
            .from_um
            .map(|v| dbu_value(units, &rule, "from_um", v))
            .transpose()?;
        let to = g
            .to_um
            .map(|v| dbu_value(units, &rule, "to_um", v))
            .transpose()?;
        let interval_bad = match (from, to) {
            (Some(f), Some(t)) => f < 0 || f >= t,
            (Some(f), None) => f < 0,
            (None, Some(t)) => t <= 0,
            (None, None) => false,
        };
        if interval_bad {
            return Err(bad(format!(
                "{rule} runs from {} to {} um; from_um must be 0 or more and below to_um",
                g.from_um.map_or("the start".to_owned(), |v| v.to_string()),
                g.to_um.map_or("the end".to_owned(), |v| v.to_string()),
            )));
        }
        groups.push(IoGroup {
            name: g.name.clone(),
            guide: g.guide.clone(),
            ports: expand(&g.ports, ports, &names, &rule)?,
            ordered: g.ordered,
            spacing,
            from,
            to,
        });
    }

    // io_pad
    let mut pads: Vec<IoPad> = Vec::with_capacity(file.io_pads.len());
    for (i, p) in file.io_pads.iter().enumerate() {
        let rule = format!("io_pad {}", i + 1);
        check_guide(&rule, &p.guide)?;
        let at = dbu_value(units, &rule, "at_um", p.at_um)?;
        if at < 0 {
            return Err(bad(format!(
                "{rule} has at_um = {}; it must be 0 or more",
                p.at_um
            )));
        }
        let found = expand(std::slice::from_ref(&p.port), ports, &names, &rule)?;
        let [port] = <[String; 1]>::try_from(found).map_err(|v| {
            bad(format!(
                "{rule} names {} ports ({}); an io_pad names exactly one",
                v.len(),
                v.join(", ")
            ))
        })?;
        pads.push(IoPad {
            port,
            guide: p.guide.clone(),
            at,
        });
    }

    // A pad port is in one I/O rule.
    let owner = pad_owners(&groups, &pads)?;

    // A pad port has no pin rule: the pin steps leave it alone.
    let mut pin_rule: BTreeMap<&str, String> = BTreeMap::new();
    for g in &rules.groups {
        for p in &g.ports {
            pin_rule
                .entry(p.as_str())
                .or_insert_with(|| format!("group {}", g.name));
        }
    }
    for (i, r) in rules.regions.iter().enumerate() {
        for p in &r.ports {
            pin_rule
                .entry(p.as_str())
                .or_insert_with(|| format!("edge interval rule {}", i + 1));
        }
    }
    for (i, m) in rules.mirrors.iter().enumerate() {
        for p in [&m.a, &m.b] {
            pin_rule
                .entry(p.as_str())
                .or_insert_with(|| format!("mirrored pair {}", i + 1));
        }
    }
    for (i, l) in rules.layers.iter().enumerate() {
        for p in &l.ports {
            pin_rule
                .entry(p.as_str())
                .or_insert_with(|| format!("layer rule {}", i + 1));
        }
    }
    for (p, label) in &owner {
        if let Some(pr) = pin_rule.get(p) {
            return Err(Diagnostic::new(
                codes::IO_PORT_RULE,
                format!(
                    "pad port {p} ({label}) is also in {pr}; the pin steps leave pad ports alone, so that rule would never apply; drop the port from one"
                ),
            ));
        }
    }

    // io_supply
    let mut supplies: Vec<IoSupply> = Vec::with_capacity(file.io_supplies.len());
    for s in &file.io_supplies {
        let rule = format!("io_supply {}", s.name);
        if s.name.is_empty() {
            return Err(bad("an io_supply has an empty name".to_owned()));
        }
        check_guide(&rule, &s.guide)?;
        let place = match (&s.after, s.at_um) {
            (Some(a), None) => SupplyPlace::After(a.clone()),
            (None, Some(v)) => {
                let at = dbu_value(units, &rule, "at_um", v)?;
                if at < 0 {
                    return Err(bad(format!("{rule} has at_um = {v}; it must be 0 or more")));
                }
                SupplyPlace::At(at)
            }
            _ => {
                return Err(bad(format!("{rule} needs exactly one of after and at_um")));
            }
        };
        if existing.contains(&s.name) {
            return Err(Diagnostic::new(
                codes::IO_NAME_TAKEN,
                format!(
                    "{rule}: the top module already has an instance named {}; the supply pad is a new instance, so give it another name",
                    s.name
                ),
            ));
        }
        supplies.push(IoSupply {
            name: s.name.clone(),
            role: s.role,
            guide: s.guide.clone(),
            place,
        });
    }
    check_supply_names(&owner, &supplies)?;
    check_after(&groups, &pads, &supplies)?;

    // io_cells
    let mut cell_names = IoCellNames::default();
    if let Some(c) = &file.io_cells {
        let cells = Cells::new(libs);
        let mut one = |key: &str, name: &Option<String>, want: Want| -> Result<(), Diagnostic> {
            if let Some(n) = name {
                notes.extend(check_cell(libs, &cells, key, n, want)?);
            }
            Ok(())
        };
        one("corner", &c.corner, Want::Role(IoRole::Corner))?;
        one("bond_pad", &c.bond_pad, Want::Role(IoRole::BondPad))?;
        let sup = [&c.core_power, &c.core_ground, &c.io_power, &c.io_ground];
        for (r, n) in SupplyRole::ALL.iter().zip(sup) {
            one(r.key(), n, Want::Supply(*r))?;
        }
        if let Some(f) = &c.fillers {
            if f.is_empty() {
                return Err(bad(
                    "io_cells fillers is empty; name the fillers or drop the key".to_owned(),
                ));
            }
            check_fillers(f)?;
            for n in f {
                notes.extend(check_cell(
                    libs,
                    &cells,
                    "fillers",
                    n,
                    Want::Role(IoRole::Filler),
                )?);
            }
        }
        if let Some(s) = &c.bond_side
            && !BOND_SIDES.contains(&s.as_str())
        {
            return Err(bad(format!(
                "io_cells bond_side is {s}; it is one of {}",
                BOND_SIDES.join(", ")
            )));
        }
        cell_names = IoCellNames {
            corner: c.corner.clone(),
            fillers: c.fillers.clone().unwrap_or_default(),
            bond_pad: c.bond_pad.clone(),
            bond_side: c.bond_side.clone(),
            supply: [
                c.core_power.clone(),
                c.core_ground.clone(),
                c.io_power.clone(),
                c.io_ground.clone(),
            ],
        };
    }

    // io_supply_nets
    let mut nets: [Option<String>; 4] = [None, None, None, None];
    if let Some(n) = &file.io_supply_nets {
        nets = [
            n.core_power.clone(),
            n.core_ground.clone(),
            n.io_power.clone(),
            n.io_ground.clone(),
        ];
    }
    check_nets(&nets, &owner, &supplies)?;

    // io_ring_nets
    let mut ring_nets: Vec<RingNetRule> = Vec::new();
    for (pin, net) in file.io_ring_nets.iter().flatten() {
        if pin.is_empty() || craft_core::hier_name::has_sep(pin) {
            return Err(bad(format!(
                "io_ring_nets has the pin name {pin:?}; a pin name is not empty and has no path"
            )));
        }
        if net.is_empty() {
            return Err(bad(format!("io_ring_nets {pin} is an empty net name")));
        }
        if let Some(o) = owner.get(net.as_str()) {
            return Err(Diagnostic::new(
                codes::IO_SUPPLY_CLASH,
                format!(
                    "io_ring_nets {pin} is the net {net}, which is also the name of a pad port ({o}); a supply net is not a signal port"
                ),
            ));
        }
        ring_nets.push(RingNetRule {
            pin: pin.clone(),
            net: net.clone(),
        });
    }

    // A role used by a supply pad needs a cell: named, or at least one the library offers.
    let cells = Cells::new(libs);
    let mut pad_cells: Vec<IoPadCell> = Vec::with_capacity(file.io_pad_cells.len());
    for r in &file.io_pad_cells {
        pad_cells.push(check_pad_cell(&cells, r)?);
    }
    pad_cells.sort_by(|a, b| a.cell.cmp(&b.cell));
    if let Some(w) = pad_cells.windows(2).find(|w| w[0].cell == w[1].cell) {
        return Err(Diagnostic::new(
            codes::IO_PAD_CELL_TWICE,
            format!(
                "io_pad_cell names the cell {} twice; one entry gives its pad pin and its supply pins",
                w[0].cell
            ),
        ));
    }
    // The pads taken without a name: the one decided pad of a role.
    let mut taken: Vec<(SupplyRole, String)> = Vec::new();
    for r in SupplyRole::ALL {
        let Some(s) = supplies.iter().find(|s| s.role == r) else {
            continue;
        };
        if cell_names.supply[r as usize].is_some() {
            continue;
        }
        taken.push((r, unnamed_supply(&cells, r, &s.name)?));
    }

    let out = IoRules {
        offset,
        slot,
        cells: cell_names,
        supply_nets: nets,
        groups,
        pads,
        supplies,
        ring_nets,
        pad_cells,
    };
    let mut out = out;
    // The grid, when positions are used.
    if !(out.groups.is_empty() && out.pads.is_empty() && out.supplies.is_empty()) {
        let (grid, note) = position_grid(&out, libs, dbu_per_micron)?;
        notes.extend(note);
        if corner_needed(&out) && corner_cell(&out, libs)?.is_none() {
            notes.push(Diagnostic::new(
                codes::IO_CORNER_UNDECIDED,
                "two guides with rules meet and no corner cell is named in io_cells corner or decided by the library: the grid of each guide starts at its start, with no corner extent",
            ));
        }
        if io.snap.is_some() {
            notes.extend(snap_positions(&mut out, grid, libs, units)?);
        }
        check_cell_widths(&out, &cells, &taken, grid, units)?;
        check_on_grid(&out, grid, units, libs)?;
    } else if let Some(s) = out.slot {
        // Nothing is placed, but a slot that breaks the grid is still wrong.
        position_grid(
            &IoRules {
                slot: Some(s),
                ..out.clone()
            },
            libs,
            dbu_per_micron,
        )
        .map(|_| ())?;
    }
    check_roles_reached(&out, &cells, &taken)?;
    Ok(IoBuilt {
        rules: Some(out),
        notes,
    })
}

/// The guides that have at least one I/O rule (a group, a pad or a supply pad), in the order of
/// [`GUIDES`]. This is the one test of whether a guide has pads: the corners of the grid
/// (`guide_ends`) and the corners of the finish both ask it.
#[must_use]
pub fn ruled_guides(io: &IoRules) -> [bool; 4] {
    GUIDES.map(|g| {
        io.groups.iter().any(|x| x.guide == g)
            || io.pads.iter().any(|x| x.guide == g)
            || io.supplies.iter().any(|x| x.guide == g)
    })
}

/// Whether two guides with rules meet anywhere, so the ring has a corner.
#[must_use]
pub fn corner_needed(io: &IoRules) -> bool {
    let ruled = ruled_guides(io);
    (0..4).any(|i| ruled[i] && ruled[(i + 1) % 4])
}

/// The corner cell the rules and the libraries give: the one `io_cells corner` names, else the
/// one the library decides, as the index of the library and of the master. `None` when none is
/// named or decided.
///
/// # Errors
/// `PIN0068` when the library decides several corner cells and none is named, `PIN0051` and
/// `PIN0052` for a named cell the libraries do not give.
pub fn corner_cell(io: &IoRules, libs: &[&Library]) -> Result<Option<(usize, usize)>, Diagnostic> {
    let cells = role_cells(io, libs, IoRole::Corner)?;
    match cells[..] {
        [] => Ok(None),
        [one] => Ok(Some(one)),
        _ => {
            let names: Vec<String> = cells
                .iter()
                .map(|&(l, m)| libs[l].masters[m].name.clone())
                .collect();
            Err(Diagnostic::new(
                codes::IO_CORNER_SEVERAL,
                format!(
                    "two guides with rules meet and the library decides several corner cells ({}); name one in io_cells corner",
                    list_names(&names)
                ),
            ))
        }
    }
}

/// The extents of the corner cells at the start and at the end of `guide`, in DBU: the position
/// grid of a guide starts at the inner edge of its start corner, and the pads of a guide stay
/// between its corners.
///
/// A corner is there when the guide and its neighbour (the guide before for the start, the guide
/// after for the end) both have a rule ([`ruled_guides`]). Its cell is the one `io_cells` names
/// or the one the library decides ([`corner_cell`]), and its extent is its size along the guide
/// (its width on the bottom and top guides, its height on the left and right guides): the corner
/// keeps its size at every corner of the die. Where there is no corner, or no corner cell is
/// named or decided (the note `PIN0067` of [`build`], the published default), the extent is 0.
///
/// # Errors
/// `PIN0068` when the library decides several corner cells, `PIN0051` and `PIN0052` for a named
/// cell the libraries do not give, `PIN0045` for a guide that is not one of [`GUIDES`].
pub fn guide_ends(io: &IoRules, libs: &[&Library], guide: &str) -> Result<(i64, i64), Diagnostic> {
    check_guide("guide_ends", guide)?;
    let Some(i) = GUIDES.iter().position(|g| *g == guide) else {
        return Ok((0, 0));
    };
    let ruled = ruled_guides(io);
    let has_start = ruled[i] && ruled[(i + 3) % 4];
    let has_end = ruled[i] && ruled[(i + 1) % 4];
    if !has_start && !has_end {
        return Ok((0, 0));
    }
    let Some((lib, master)) = corner_cell(io, libs)? else {
        return Ok((0, 0));
    };
    let size = libs[lib].masters[master].size;
    let ext = i64::from(if guide == "bottom" || guide == "top" {
        size.x
    } else {
        size.y
    });
    Ok((
        if has_start { ext } else { 0 },
        if has_end { ext } else { 0 },
    ))
}

/// Gives each absolute position (`io_pad`, `io_supply at_um`) the nearest step of the grid of its
/// guide, counted from the inner edge of the start corner. A position that is half way between
/// two steps takes the one with the higher coordinate of the die, which is the higher position
/// on the bottom and right guides and the lower position on the top and left guides (positions
/// run counter-clockwise), as the reference rounds its `-location`. Returns the note that counts
/// the positions that moved.
fn snap_positions(
    io: &mut IoRules,
    grid: i64,
    libs: &[&Library],
    units: DbuPerMicron,
) -> Result<Option<Diagnostic>, Diagnostic> {
    let mut lo = [0_i64; 4];
    for (k, g) in GUIDES.iter().enumerate() {
        lo[k] = guide_ends(io, libs, g)?.0;
    }
    let snap = |guide: &str, v: i64| -> i64 {
        let k = GUIDES.iter().position(|g| *g == guide).unwrap_or(0);
        let rel = v - lo[k];
        let (q, r) = (rel.div_euclid(grid), rel.rem_euclid(grid));
        let up_on_tie = k < 2;
        let step = if r * 2 > grid || (r * 2 == grid && up_on_tie) {
            q + 1
        } else {
            q
        };
        (lo[k] + step * grid).max(lo[k])
    };
    let mut moved = 0_u32;
    let mut first: Option<String> = None;
    let um_of = |v: i64| f64::from(i32::try_from(v).unwrap_or(i32::MAX)) / f64::from(units.get());
    for (i, p) in io.pads.iter_mut().enumerate() {
        let to = snap(&p.guide, p.at);
        if to != p.at {
            moved += 1;
            first.get_or_insert_with(|| {
                format!("io_pad {} from {} to {} um", i + 1, um_of(p.at), um_of(to))
            });
            p.at = to;
        }
    }
    for s in &mut io.supplies {
        if let SupplyPlace::At(a) = s.place {
            let to = snap(&s.guide, a);
            if to != a {
                moved += 1;
                first.get_or_insert_with(|| {
                    format!("io_supply {} from {} to {} um", s.name, um_of(a), um_of(to))
                });
                s.place = SupplyPlace::At(to);
            }
        }
    }
    Ok(first.map(|f| {
        Diagnostic::new(
            codes::IO_SNAPPED,
            format!(
                "snap = \"nearest\": {moved} absolute positions are not steps of the position grid of {} um and take the nearest step, the first {f}",
                um_of(grid)
            ),
        )
    }))
}

/// Checks that each role a supply pad uses has a ring rail on its net: the cell of the role has
/// a power or ground pin of the polarity of the role whose name `io_ring_nets` puts on the net
/// of the role.
fn check_roles_reached(
    io: &IoRules,
    cells: &Cells<'_>,
    taken: &[(SupplyRole, String)],
) -> Result<(), Diagnostic> {
    for r in SupplyRole::ALL {
        let Some(s) = io.supplies.iter().find(|s| s.role == r) else {
            continue;
        };
        let Some(net) = io.net(r) else { continue };
        let Some(name) = io
            .supply_cell(r)
            .map(str::to_owned)
            .or_else(|| taken.iter().find(|t| t.0 == r).map(|t| t.1.clone()))
        else {
            continue;
        };
        let Some((lib, cell)) = cells.find(&name) else {
            continue;
        };
        let m = &lib.masters[cell.master];
        let use_ = use_of(r.polarity());
        let reached = m
            .pins
            .iter()
            .any(|p| p.use_ == use_ && io.ring_net(&p.name) == Some(net));
        if !reached {
            let pins: Vec<String> = m
                .pins
                .iter()
                .filter(|p| p.use_ == use_)
                .map(|p| p.name.clone())
                .collect();
            return Err(Diagnostic::new(
                codes::IO_ROLE_NOT_REACHED,
                format!(
                    "io_supply {} has the role {} on the net {net}, and no pin of its cell {name} reaches that net through io_ring_nets; the {} pins of the cell are {}; add the pin that carries the supply to io_ring_nets, for example VDD = \"{net}\"",
                    s.name,
                    r.key(),
                    match r.polarity() {
                        Polarity::Power => "power",
                        Polarity::Ground => "ground",
                    },
                    if pins.is_empty() {
                        "none".to_owned()
                    } else {
                        list_names(&pins)
                    }
                ),
            ));
        }
    }
    Ok(())
}

fn check_on_grid(
    io: &IoRules,
    grid: i64,
    units: DbuPerMicron,
    libs: &[&Library],
) -> Result<(), Diagnostic> {
    let um_of = |v: i64| f64::from(i32::try_from(v).unwrap_or(i32::MAX)) / f64::from(units.get());
    let start_of = |guide: &str| guide_ends(io, libs, guide).map(|e| e.0);
    let off = |rule: String, key: &str, v: i64, start: i64| {
        Diagnostic::new(
            codes::IO_OFF_GRID,
            format!(
                "{rule} has {key} = {} um, which is not a multiple of the position grid of {} um{}; pads sit on the grid",
                um_of(v),
                um_of(grid),
                if start == 0 {
                    String::new()
                } else {
                    format!(" from the inner edge of the corner at {} um", um_of(start))
                }
            ),
        )
    };
    for g in &io.groups {
        let start = start_of(&g.guide)?;
        if let Spacing::Pitch(p) = g.spacing
            && p % grid != 0
        {
            return Err(off(format!("io_group {}", g.name), "pitch_um", p, 0));
        }
        if let Some(f) = g.from
            && (f - start) % grid != 0
        {
            return Err(off(format!("io_group {}", g.name), "from_um", f, start));
        }
        if let Some(t) = g.to
            && (t - start) % grid != 0
        {
            return Err(off(format!("io_group {}", g.name), "to_um", t, start));
        }
    }
    for (i, p) in io.pads.iter().enumerate() {
        let start = start_of(&p.guide)?;
        if (p.at - start) % grid != 0 {
            return Err(off(format!("io_pad {}", i + 1), "at_um", p.at, start));
        }
    }
    for s in &io.supplies {
        let start = start_of(&s.guide)?;
        if let SupplyPlace::At(a) = s.place
            && (a - start) % grid != 0
        {
            return Err(off(format!("io_supply {}", s.name), "at_um", a, start));
        }
    }
    Ok(())
}

/// The pad ports of the groups and pads, each with the rule that has it.
///
/// # Errors
/// `PIN0048` for a port in two rules.
fn pad_owners<'a>(
    groups: &'a [IoGroup],
    pads: &'a [IoPad],
) -> Result<BTreeMap<&'a str, String>, Diagnostic> {
    let mut owner: BTreeMap<&str, String> = BTreeMap::new();
    let labelled = groups
        .iter()
        .flat_map(|g| {
            g.ports
                .iter()
                .map(move |p| (p, format!("io_group {}", g.name)))
        })
        .chain(
            pads.iter()
                .enumerate()
                .map(|(i, p)| (&p.port, format!("io_pad {}", i + 1))),
        );
    for (p, label) in labelled {
        if let Some(first) = owner.get(p.as_str()) {
            return Err(Diagnostic::new(
                codes::IO_PORT_TWICE,
                format!(
                    "pad port {p} is in {first} and in {label}; a port has one pad; drop it from one"
                ),
            ));
        }
        owner.insert(p.as_str(), label);
    }
    Ok(owner)
}

/// Checks the names of the supply pads: not empty, each once, none the name of a pad port.
fn check_supply_names(
    owner: &BTreeMap<&str, String>,
    supplies: &[IoSupply],
) -> Result<(), Diagnostic> {
    let mut seen = BTreeSet::new();
    for s in supplies {
        if s.name.is_empty() {
            return Err(bad("an io_supply has an empty name".to_owned()));
        }
        if !seen.insert(s.name.as_str()) {
            return Err(bad(format!(
                "two io_supply tables are named {}; give each its own name",
                s.name
            )));
        }
        if let Some(label) = owner.get(s.name.as_str()) {
            return Err(Diagnostic::new(
                codes::IO_SUPPLY_PORT_NAME,
                format!(
                    "io_supply {} has the name of the pad port {} ({label}); `after` would be ambiguous; give the supply pad another name",
                    s.name, s.name
                ),
            ));
        }
    }
    Ok(())
}

/// Checks that no filler is named twice.
fn check_fillers(f: &[String]) -> Result<(), Diagnostic> {
    let mut seen = BTreeSet::new();
    for n in f {
        if !seen.insert(n.as_str()) {
            return Err(bad(format!("io_cells fillers names {n} twice")));
        }
    }
    Ok(())
}

/// Checks the supply nets: no empty name, a net for each role a supply pad uses, no power and
/// ground role on one net, no net with the name of a pad port.
fn check_nets(
    nets: &[Option<String>; 4],
    owner: &BTreeMap<&str, String>,
    supplies: &[IoSupply],
) -> Result<(), Diagnostic> {
    for (r, n) in SupplyRole::ALL.iter().zip(nets) {
        if n.as_deref() == Some("") {
            return Err(bad(format!("io_supply_nets {} is an empty name", r.key())));
        }
    }
    for r in SupplyRole::ALL {
        if let Some(s) = supplies.iter().find(|s| s.role == r)
            && nets[r as usize].is_none()
        {
            return Err(Diagnostic::new(
                codes::IO_NO_SUPPLY_NET,
                format!(
                    "io_supply {} has the role {}, and io_supply_nets gives no net for it; add {} = \"<net>\" to io_supply_nets",
                    s.name,
                    r.key(),
                    r.key()
                ),
            ));
        }
    }
    for (i, a) in SupplyRole::ALL.iter().enumerate() {
        for b in &SupplyRole::ALL[i + 1..] {
            let (Some(x), Some(y)) = (&nets[*a as usize], &nets[*b as usize]) else {
                continue;
            };
            if x == y && a.polarity() != b.polarity() {
                return Err(Diagnostic::new(
                    codes::IO_SUPPLY_CLASH,
                    format!(
                        "io_supply_nets gives the net {x} to {} and to {}; a power and a ground role cannot share a net",
                        a.key(),
                        b.key()
                    ),
                ));
            }
        }
        if let Some(x) = &nets[*a as usize]
            && let Some(o) = owner.get(x.as_str())
        {
            return Err(Diagnostic::new(
                codes::IO_SUPPLY_CLASH,
                format!(
                    "io_supply_nets {} is the net {x}, which is also the name of a pad port ({o}); a supply net is not a signal port",
                    a.key()
                ),
            ));
        }
    }
    Ok(())
}

/// Checks that the named cells are whole multiples of the position grid wide: fill and abutment
/// along a guide need it.
fn check_cell_widths(
    io: &IoRules,
    cells: &Cells<'_>,
    taken: &[(SupplyRole, String)],
    grid: i64,
    units: DbuPerMicron,
) -> Result<(), Diagnostic> {
    let um_of = |v: i64| f64::from(i32::try_from(v).unwrap_or(i32::MAX)) / f64::from(units.get());
    let mut named: Vec<(String, &str)> = Vec::new();
    if let Some(c) = &io.cells.corner {
        named.push(("io_cells corner names".to_owned(), c));
    }
    named.extend(
        io.cells
            .fillers
            .iter()
            .map(|f| ("io_cells fillers names".to_owned(), f.as_str())),
    );
    for r in SupplyRole::ALL {
        if let Some(c) = io.supply_cell(r) {
            named.push((format!("io_cells {} names", r.key()), c));
        }
    }
    named.extend(taken.iter().map(|(r, c)| {
        (
            format!("the only supply pad the library offers for {} is", r.key()),
            c.as_str(),
        )
    }));
    for (key, name) in named {
        let Some((l, c)) = cells.find(name) else {
            continue;
        };
        let w = i64::from(l.masters[c.master].size.x);
        if w % grid != 0 {
            return Err(Diagnostic::new(
                codes::IO_CELL_OFF_GRID,
                format!(
                    "{key} {name}, which is {w} DBU ({} um) wide, not a multiple of the position grid of {grid} DBU ({} um); the fill could not close the gaps",
                    um_of(w),
                    um_of(grid)
                ),
            ));
        }
    }
    Ok(())
}

/// Checks the `after` references: the target exists, is on the same guide, has a defined order
/// and is followed by one supply pad only, and the chain ends.
fn check_after(
    groups: &[IoGroup],
    pads: &[IoPad],
    supplies: &[IoSupply],
) -> Result<(), Diagnostic> {
    // The guide of each named pad, and whether its position in an order is defined.
    let mut known: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
    for g in groups {
        for p in &g.ports {
            known.insert(p, (&g.guide, g.ordered));
        }
    }
    for p in pads {
        known.insert(&p.port, (&p.guide, true));
    }
    for s in supplies {
        known.insert(&s.name, (&s.guide, true));
    }
    let mut followed: BTreeMap<&str, &str> = BTreeMap::new();
    let by_name: BTreeMap<&str, &IoSupply> =
        supplies.iter().map(|s| (s.name.as_str(), s)).collect();
    for s in supplies {
        let SupplyPlace::After(t) = &s.place else {
            continue;
        };
        let rule = format!("io_supply {}", s.name);
        let reference = |msg: String| Diagnostic::new(codes::IO_BAD_REF, msg);
        if *t == s.name {
            return Err(reference(format!("{rule} is after itself")));
        }
        let Some(&(guide, ordered)) = known.get(t.as_str()) else {
            return Err(reference(format!(
                "{rule} is after {t}, which is neither a pad port of an io_group or io_pad nor an io_supply of the file"
            )));
        };
        if guide != s.guide {
            return Err(reference(format!(
                "{rule} is on the {} guide and after {t}, which is on the {guide} guide",
                s.guide
            )));
        }
        if !ordered {
            return Err(reference(format!(
                "{rule} is after {t}, which is in an io_group that is not ordered; set ordered = true or use at_um"
            )));
        }
        if let Some(other) = followed.insert(t.as_str(), s.name.as_str()) {
            return Err(reference(format!(
                "io_supply {other} and {rule} are both directly after {t}; put one after the other"
            )));
        }
    }
    // Each chain of supply pads must end at a pad or at a supply with a position. A walk marks
    // what it passed, so the work is linear in the supply pads.
    let mut done: BTreeSet<&str> = BTreeSet::new();
    for s in supplies {
        let mut path: BTreeSet<&str> = BTreeSet::new();
        let mut at = s.name.as_str();
        while !done.contains(at) {
            let Some(IoSupply {
                place: SupplyPlace::After(next),
                ..
            }) = by_name.get(at).copied()
            else {
                break;
            };
            if !path.insert(at) {
                return Err(Diagnostic::new(
                    codes::IO_BAD_REF,
                    format!("io_supply {at} is after a chain of supply pads that leads back to it"),
                ));
            }
            at = next;
        }
        done.extend(path);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
