//! The content of a file, as the format has it. Lengths are in um, charges in fF, resistance in ohm.

pub use crate::json::Json;

/// A list from names to things, in the order of the file. No two names are the same.
pub type Named<T> = Vec<(String, T)>;

/// Finds a name.
pub(crate) fn find<'a, T>(all: &'a [(String, T)], name: &str) -> Option<&'a T> {
    all.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

/// A whole file.
#[derive(Clone, Debug, PartialEq)]
pub struct Content {
    /// The kit, as its owner writes it.
    pub name: String,
    /// What all sizes of a design are multiplied by first.
    pub drawn_scale: f64,
    /// Where the data comes from.
    pub sources: Named<Source>,
    /// The layers. Their order counts for the digest of a geometry only.
    pub layers: Named<Layer>,
    /// The kinds of vias.
    pub vias: Named<ViaKind>,
    /// The sets of geometry.
    pub geometry: Named<GeometrySet>,
    /// The sets of resistance.
    pub resistance: Named<ResistanceSet>,
    /// The sets of capacitance.
    pub capacitance: Named<CapacitanceSet>,
    /// The corners.
    pub corners: Named<Corner>,
    /// What the source has and the file does not: what, and why.
    pub left_out: Vec<[String; 2]>,
    /// That something is missing or too far off, and what. `None` for a file that is whole.
    pub incomplete: Option<String>,
    /// Anything.
    pub notes: Option<Json>,
}

/// Where data comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// The title.
    pub title: String,
    /// The revision.
    pub revision: String,
    /// The licence.
    pub licence: String,
    /// Where it is published.
    pub url: Option<String>,
    /// The digest of the source.
    pub sha256: Option<String>,
}

/// How good a number is, the best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// Measured on silicon.
    Measured,
    /// Stated by its owner.
    Stated,
    /// Worked out from others.
    Derived,
    /// Assumed.
    Assumed,
}

/// The source and the class of a number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    /// The name of the source.
    pub source: String,
    /// The class.
    pub class: Class,
}

/// Where the numbers of a set or an entry come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum From {
    /// All of them.
    All(Origin),
    /// By key of the entry.
    Keys(Named<Origin>),
}

/// What a layer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Wires of a router.
    Routing,
    /// Wires within cells.
    Local,
    /// A plate of a capacitor.
    Plate,
    /// A resistor.
    Resistor,
    /// A contact.
    Contact,
    /// Anything else.
    Other,
}

/// The axis that the wires of a layer are along.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Along `x`.
    X,
    /// Along `y`.
    Y,
    /// Both.
    Both,
}

/// The layer that another one replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandsFor {
    /// That layer.
    pub layer: String,
    /// The marker that is drawn where it is replaced.
    pub marker: String,
}

/// A layer as it is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    /// What it is for.
    pub role: Role,
    /// The axis of its wires.
    pub direction: Direction,
    /// The smallest and the largest width by rule.
    pub width: [Option<f64>; 2],
    /// The smallest spacing.
    pub spacing: f64,
    /// Its masks; empty for a layer without.
    pub masks: Vec<u32>,
    /// The mask of a shape without one.
    pub unmasked: Option<u32>,
    /// The layer that it replaces.
    pub stands_for: Option<StandsFor>,
    /// Its name in other files, by the kind of file.
    pub aliases: Named<String>,
}

/// A kind of via.
#[derive(Clone, Debug, PartialEq)]
pub struct ViaKind {
    /// The layer below; `None` for the ground.
    pub lower: Option<String>,
    /// The layer above.
    pub upper: String,
    /// The drawn cuts; `None` when the owner states none.
    pub sizes: Option<Vec<[f64; 2]>>,
    /// Its name in other files, by the kind of file.
    pub aliases: Named<String>,
}

/// Whether a size is drawn or in silicon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sizes {
    /// As drawn, after the scale.
    Drawn,
    /// In silicon.
    Silicon,
    /// It is no length.
    None,
}

/// What an axis of a table is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quantity {
    /// The width of a wire.
    Width,
    /// The spacing to a neighbour.
    Spacing,
    /// The thickness of a wire.
    Thickness,
    /// The gap in front of an end.
    Gap,
    /// The width of the metal in front of an end.
    Facing,
    /// The length of a wire.
    Length,
    /// The length along `x` that metal has over a cut.
    CoverX,
    /// The length along `y` that metal has over a cut.
    CoverY,
    /// The shorter side of an overlap.
    Shorter,
    /// The longer side of an overlap.
    Longer,
}

/// An axis of a table.
#[derive(Clone, Debug, PartialEq)]
pub struct TableAxis {
    /// What it is.
    pub name: Quantity,
    /// Which sizes.
    pub sizes: Sizes,
    /// The points, which increase.
    pub points: Vec<f64>,
}

/// Numbers over axes.
#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    /// The axes.
    pub axes: Vec<TableAxis>,
    /// The values; the last axis runs fastest.
    pub values: Vec<f64>,
    /// Whether a place outside the points is an error. Else the nearest point counts.
    pub strict: bool,
}

/// A table of the process.
#[derive(Clone, Debug, PartialEq)]
pub enum Table {
    /// The same everywhere.
    Number(f64),
    /// Linear between the points of each axis.
    Grid(Grid),
}

impl Table {
    /// The smallest value.
    pub(crate) fn least(&self) -> f64 {
        match self {
            Self::Number(x) => *x,
            Self::Grid(g) => g.values.iter().copied().fold(f64::INFINITY, f64::min),
        }
    }

    /// Whether it is read at a place along this axis. An axis with one point is the same everywhere.
    pub(crate) fn goes_by(&self, name: Quantity) -> bool {
        match self {
            Self::Number(_) => false,
            Self::Grid(g) => g.axes.iter().any(|a| a.name == name && a.points.len() > 1),
        }
    }
}

/// A table for some pairs of masks.
#[derive(Clone, Debug, PartialEq)]
pub struct ByMasks {
    /// The masks of the wire and of its neighbour; `None` for every pair.
    pub pairs: Option<Vec<[u32; 2]>>,
    /// The table.
    pub table: Table,
}

/// Steps that move walls.
pub type Bias = Vec<Vec<ByMasks>>;

/// A flat dielectric.
#[derive(Clone, Debug, PartialEq)]
pub struct Dielectric {
    /// Where it comes from.
    pub from: Option<From>,
    /// The name.
    pub name: String,
    /// The lower face.
    pub bottom: f64,
    /// The upper face.
    pub top: f64,
    /// The permittivity.
    pub permittivity: f64,
}

/// A lining of a wire.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lining {
    /// Its thickness on a wall.
    pub side: f64,
    /// Its thickness on top.
    pub top: f64,
    /// How far above the bottom of the metal it begins.
    pub rise: f64,
    /// The permittivity.
    pub permittivity: f64,
}

/// The changed dielectric beside a wall.
#[derive(Clone, Debug, PartialEq)]
pub struct Damage {
    /// Where it begins.
    pub bottom: f64,
    /// Where it ends.
    pub top: f64,
    /// The permittivity.
    pub permittivity: f64,
    /// How far it reaches from the wall.
    pub side: Table,
}

/// A term `c density^i width^j`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Term {
    /// The factor.
    pub factor: f64,
    /// The power of the density.
    pub density: u32,
    /// The power of the width.
    pub width: u32,
}

/// The terms for a range of widths.
#[derive(Clone, Debug, PartialEq)]
pub struct Range {
    /// The largest width; `None` for the last range.
    pub up_to: Option<f64>,
    /// The terms, whose sum is the change over the thickness.
    pub terms: Vec<Term>,
}

/// The change of a thickness with density and width.
#[derive(Clone, Debug, PartialEq)]
pub struct ThicknessChange {
    /// By width.
    pub ranges: Vec<Range>,
    /// The sizes of the width.
    pub sizes: Sizes,
    /// The sizes that the density is of.
    pub density: Sizes,
    /// Width, least and largest density.
    pub density_limits: Option<Vec<[f64; 3]>>,
    /// The least and the largest thickness.
    pub limits: Option<[f64; 2]>,
    /// The size and the step of the squares that the density is taken over.
    pub window: Option<[f64; 2]>,
}

/// How the ends of wires move.
#[derive(Clone, Debug, PartialEq)]
pub struct LineEnds {
    /// The least length over width of metal whose ends move.
    pub least_ratio: f64,
    /// The tables.
    pub by_masks: Vec<ByMasks>,
    /// Those for two ends that one more mask cuts apart, over the gap. Each counts up to its last one.
    pub cut_apart: Option<Vec<ByMasks>>,
}

/// The metal of a layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Metal {
    /// Where it comes from.
    pub from: Option<From>,
    /// The lower face.
    pub bottom: f64,
    /// The thickness.
    pub thickness: f64,
    /// How far a wall moves outward for each um upward.
    pub slope: Option<f64>,
    /// The linings from the inside out.
    pub linings: Option<Vec<Lining>>,
    /// The changed dielectric.
    pub damage: Option<Damage>,
    /// The steps that move the walls.
    pub bias: Bias,
    /// How the bottom moves.
    pub bottom_move: Option<Table>,
    /// How the thickness changes.
    pub thickness_change: Option<ThicknessChange>,
    /// How ends move.
    pub line_ends: Option<LineEnds>,
    /// What the permittivity between two walls is multiplied by.
    pub mask_factor: Option<Vec<ByMasks>>,
}

/// How far the sides of a cut move outward, by its drawn size. Each side moves by it, and it counts for the
/// capacitance only.
#[derive(Clone, Debug, PartialEq)]
pub struct CutBias {
    /// Where it comes from.
    pub from: Option<From>,
    /// For the two sides across the shorter side.
    pub shorter: Table,
    /// For the two across the longer one.
    pub longer: Table,
}

/// A set of geometry. What it does not state is that of the set that it is like.
#[derive(Clone, Debug, PartialEq)]
pub struct GeometrySet {
    /// Where it comes from.
    pub from: Option<From>,
    /// The set that it is like.
    pub like: Option<String>,
    /// The dielectrics from the lowest up.
    pub dielectrics: Option<Vec<Dielectric>>,
    /// The permittivity above the last one.
    pub above: Option<f64>,
    /// The metals by layer.
    pub metals: Named<Metal>,
    /// The kinds of via whose cuts have another size in silicon than drawn.
    pub vias: Named<CutBias>,
}

/// The change of a resistance with temperature, by size: the size, `a`, and `b`.
pub type Coefficients = Vec<[f64; 3]>;

/// The resistance of the wires of a layer.
#[derive(Clone, Debug, PartialEq)]
pub struct WireResistance {
    /// Where it comes from.
    pub from: Option<From>,
    /// Whether the value is that of a square, and not ohm um.
    pub is_square: bool,
    /// The value.
    pub value: Table,
    /// The steps that move the walls; `None` for those of the geometry.
    pub bias: Option<Bias>,
    /// The change with temperature.
    pub coefficients: Option<Coefficients>,
}

/// Which metal a cover is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cover {
    /// Both metals.
    Both,
    /// The upper one.
    Upper,
}

/// The resistance of a cut.
#[derive(Clone, Debug, PartialEq)]
pub struct Cut {
    /// Its drawn size; `None` for any.
    pub size: Option<[f64; 2]>,
    /// The resistance.
    pub ohm: Table,
}

/// The resistance of the cuts of a via.
#[derive(Clone, Debug, PartialEq)]
pub enum ViaValue {
    /// By size.
    Cuts(Vec<Cut>),
    /// In ohm um2.
    PerArea(f64),
}

/// The resistance of a kind of via.
#[derive(Clone, Debug, PartialEq)]
pub struct ViaResistance {
    /// Where it comes from.
    pub from: Option<From>,
    /// The resistance.
    pub value: ViaValue,
    /// What tables by cover mean.
    pub cover: Option<Cover>,
    /// The change with temperature.
    pub coefficients: Option<Coefficients>,
}

/// A set of resistance.
#[derive(Clone, Debug, PartialEq)]
pub struct ResistanceSet {
    /// Where it comes from.
    pub from: Option<From>,
    /// The set that it is like.
    pub like: Option<String>,
    /// The temperature of the numbers.
    pub nominal_temperature: Option<f64>,
    /// The wires by layer.
    pub wires: Named<WireResistance>,
    /// The vias by kind.
    pub vias: Named<ViaResistance>,
}

/// A capacitor between two plates.
#[derive(Clone, Debug, PartialEq)]
pub struct Capacitor {
    /// Where it comes from.
    pub from: Option<From>,
    /// The layer of the lower plate.
    pub lower: String,
    /// The layer of the upper plate.
    pub upper: String,
    /// The marker that is drawn over it.
    pub marker: Option<String>,
    /// The smallest and the largest side of the overlap.
    pub size: [Option<f64>; 2],
    /// fF/um2.
    pub per_area: Table,
    /// fF for each um of the edge.
    pub per_edge: Option<Table>,
}

/// How well a rule meets the patterns for checks.
#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    /// The rule.
    pub rule: u32,
    /// The layer.
    pub layer: String,
    /// How many patterns.
    pub patterns: u32,
    /// The mean size of the error of the total.
    pub mean: f64,
    /// The largest one.
    pub worst: f64,
}

/// A set of capacitance.
#[derive(Clone, Debug, PartialEq)]
pub struct CapacitanceSet {
    /// Where it comes from.
    pub from: Option<From>,
    /// The set that it is like.
    pub like: Option<String>,
    /// The set of geometry that it was solved for.
    pub geometry: String,
    /// The digest of that.
    pub solved_for: String,
    /// The tool and its version.
    pub by: String,
    /// The capacitors.
    pub capacitors: Named<Capacitor>,
    /// The checks.
    pub checked: Vec<Checked>,
    /// The patterns. A reader leaves out those that it cannot use.
    pub patterns: Vec<Record>,
}

/// The sets of a corner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Corner {
    /// Its geometry.
    pub geometry: String,
    /// Its resistance.
    pub resistance: String,
    /// Its capacitance.
    pub capacitance: String,
}

/// A sum of parameters with factors. The name `um` stands for 1.
pub type Sum = Named<f64>;

/// One side of a shape.
#[derive(Clone, Debug, PartialEq)]
pub enum Edge {
    /// It has no end there.
    Endless,
    /// It ends there.
    At(Sum),
}

impl Edge {
    /// Where it ends.
    pub(crate) fn place(&self) -> Option<&Sum> {
        match self {
            Self::At(s) => Some(s),
            Self::Endless => None,
        }
    }
}

/// What a shape is.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// The metal of a layer.
    Metal {
        /// The conductor.
        group: String,
        /// The layer.
        layer: String,
    },
    /// A cut of a kind of via.
    Cut {
        /// The conductor.
        group: String,
        /// The kind.
        via: String,
    },
    /// A dielectric.
    Dielectric {
        /// Its permittivity.
        permittivity: f64,
    },
    /// All permittivity over the height of a layer, multiplied.
    Times {
        /// The layer.
        layer: String,
        /// The factor.
        times: Sum,
    },
}

/// The same shape again.
#[derive(Clone, Debug, PartialEq)]
pub struct Repeat {
    /// Whether it is along `x`, and not `y`.
    pub along_x: bool,
    /// From one to the next.
    pub step: Sum,
    /// How often before and after; `None` for endless.
    pub times: Option<[u32; 2]>,
}

/// A rectangle of a pattern, in silicon.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    /// What it is.
    pub what: What,
    /// Whether it has a charge of zero by itself.
    pub floating: bool,
    /// The two sides in `x`.
    pub x: [Edge; 2],
    /// The two sides in `y`.
    pub y: [Edge; 2],
    /// Bottom and top in place of those of the layer.
    pub z: Option<[Sum; 2]>,
    /// The slope in place of that of the layer.
    pub slope: Option<f64>,
    /// The linings in place of those of the layer.
    pub linings: Option<Vec<Lining>>,
    /// The reach of the damage in place of the smallest one: one for both walls, or two.
    pub damage: Option<Vec<Sum>>,
    /// The same shape again.
    pub repeat: Option<Repeat>,
}

/// What is at a side of the box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wall {
    /// A mirror.
    Mirror,
    /// Nothing.
    Open,
    /// The ground.
    Ground,
}

/// What was solved.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// The ranges in `x`, `y` and `z`.
    pub ranges: [Option<[Sum; 2]>; 3],
    /// The sides in `x` and `y`, at the top, and at the bottom.
    pub walls: [Option<Wall>; 4],
}

/// An axis of a record.
#[derive(Clone, Debug, PartialEq)]
pub struct Axis {
    /// The parameters that it sets.
    pub sets: Vec<String>,
    /// Their values at each point.
    pub points: Vec<Vec<f64>>,
}

/// The drawn wire that a pattern for a check is.
#[derive(Clone, Debug, PartialEq)]
pub struct Drawn {
    /// The width.
    pub width: f64,
    /// The spacing on the left and on the right.
    pub spacing: [Option<f64>; 2],
    /// The mask.
    pub mask: Option<u32>,
    /// The masks on the left and on the right.
    pub masks: [Option<u32>; 2],
    /// The density.
    pub density: Option<f64>,
}

/// Why a point has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The solver did not converge.
    NotConverged,
    /// There is no room for the shapes.
    NoRoom,
    /// Nothing is left of the metal.
    NoMetal,
}

/// A point without a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    /// The index on each axis.
    pub at: Vec<u32>,
    /// Why.
    pub why: Why,
}

/// A solved pattern.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    /// Where it comes from.
    pub from: Option<From>,
    /// A name for messages.
    pub pattern: String,
    /// The drawn wire of a pattern for a check; `None` for one that a rule takes numbers from.
    pub check: Option<Drawn>,
    /// The shapes.
    pub shapes: Vec<Shape>,
    /// What was solved.
    pub frame: Frame,
    /// Whether the charge is that of the whole box, and not for each um.
    pub per_box: bool,
    /// The axes.
    pub axes: Vec<Axis>,
    /// The parameters that are the same everywhere.
    pub fixed: Named<f64>,
    /// The charge by group; the last axis runs fastest. `None` where there is no result.
    pub charge: Named<Vec<Option<f64>>>,
    /// The potential of floating groups, in the same way.
    pub potential: Named<Vec<Option<f64>>>,
    /// The points without a result.
    pub missing: Vec<Missing>,
    /// The tolerance that was asked for, over the total.
    pub asked: f64,
    /// The one that was reached: one number, or one for each point.
    pub reached: Vec<Option<f64>>,
}

impl Record {
    /// How many points the axes have.
    #[must_use]
    pub fn points(&self) -> usize {
        let each = self.axes.iter().map(|a| a.points.len());
        each.fold(1, usize::saturating_mul)
    }
}
