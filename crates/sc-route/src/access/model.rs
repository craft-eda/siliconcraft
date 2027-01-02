//! The input of pin access analysis: plain tables that `sc-app` fills from the design and the
//! library and that a test fills by hand.

use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_db::tracks::TrackPattern;

/// A rectangle on a layer. The layer is an index into [`AccessInput::layers`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Piece {
    /// The layer.
    pub layer: u16,
    /// The rectangle.
    pub rect: Rect,
}

/// What a layer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerClass {
    /// Metal for wires.
    Routing,
    /// Via cuts.
    Cut,
    /// Anything else.
    Other,
}

/// A layer of the stack, in library order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessLayer {
    /// The name.
    pub name: String,
    /// The class.
    pub class: LayerClass,
    /// The preferred direction: `Some(true)` for horizontal wires, `None` for a layer without
    /// one.
    pub horizontal: Option<bool>,
    /// The default wire width.
    pub width: Dbu,
    /// The minimum width of a routing layer, which a cut wider than it is measured by inside a
    /// pin ([`sc_drc::via_in_pin::cut_inside`]).
    pub min_width: Dbu,
    /// The vertical tracks (positions along x).
    pub x_tracks: Vec<TrackPattern>,
    /// The horizontal tracks (positions along y).
    pub y_tracks: Vec<TrackPattern>,
    /// True when wires of the layer in the preferred direction must lie on its tracks
    /// (`LEF58_RIGHTWAYONGRIDONLY`): a via from below lands on a track only.
    pub on_grid: bool,
}

/// A via a pin may be reached by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessVia {
    /// The name.
    pub name: String,
    /// `DEFAULT` in the technology LEF.
    pub default: bool,
    /// Made from a `VIARULE GENERATE` rule, not a via the library lists.
    pub generated: bool,
    /// The lower metal layer.
    pub bottom: u16,
    /// The cut layer.
    pub cut: u16,
    /// The upper metal layer.
    pub top: u16,
    /// The rectangles about the via origin on the three layers.
    pub pieces: Vec<Piece>,
}

impl AccessVia {
    /// The box of the rectangles of the via on `layer`, about the via origin.
    #[must_use]
    pub fn box_on(&self, layer: u16) -> Option<Rect> {
        self.pieces
            .iter()
            .filter(|p| p.layer == layer)
            .map(|p| p.rect)
            .reduce(|a, b| a.union(&b))
    }
}

/// A pin of a cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessPin {
    /// The name.
    pub name: String,
    /// True for a pin that gets access points; false for power and ground pins, whose shapes
    /// only obstruct.
    pub signal: bool,
    /// The shapes, relative to the cell origin in the north orientation.
    pub pieces: Vec<Piece>,
    /// `Some` for one port of a pin that must be joined (`MUSTJOINALLPORTS`). Each port is a
    /// pin of its own to the analysis: it gets its own points, and the points of two ports are
    /// checked against each other like those of two pins.
    pub port: Option<PinPort>,
    /// `VIAINPINONLY`: the pin gets no planar access, and only points whose via has a cut
    /// inside its shapes (for a port, the shapes of the port).
    pub via_only: bool,
}

/// One port of a pin that must be joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinPort {
    /// The pin in the master. The first port has this index in [`AccessCell::pins`] too; the
    /// others follow the pins of the master.
    pub of: u16,
    /// The number of the port, from 0.
    pub index: u16,
    /// The ports of the pin, at least 2.
    pub count: u16,
}

impl AccessPin {
    /// The name, with the number of the port for a port: `Y (port 2 of 4)`.
    #[must_use]
    pub fn label(&self) -> String {
        match self.port {
            Some(p) => format!("{} (port {} of {})", self.name, p.index + 1, p.count),
            None => self.name.clone(),
        }
    }
}

impl AccessCell {
    /// The pin of the master that the pin `pin` of the cell belongs to.
    #[must_use]
    pub fn master_pin(&self, pin: u16) -> u16 {
        self.pins
            .get(usize::from(pin))
            .and_then(|p| p.port)
            .map_or(pin, |p| p.of)
    }

    /// The pins of the cell that belong to pin `pin` of the master of `pins` pins: `pin`
    /// itself, then its other ports.
    pub fn ports_of(&self, pin: u16, pins: usize) -> impl Iterator<Item = u16> + '_ {
        let more = self
            .pins
            .iter()
            .enumerate()
            .skip(pins)
            .filter(move |(_, p)| p.port.is_some_and(|x| x.of == pin))
            .filter_map(|(i, _)| u16::try_from(i).ok());
        std::iter::once(pin).chain(more)
    }
}

/// A cell (a master, or the shape of an I/O pin).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessCell {
    /// The name.
    pub name: String,
    /// The width and height in the north orientation.
    pub size: Point,
    /// The pins, in master order.
    pub pins: Vec<AccessPin>,
    /// The obstructions.
    pub obstructions: Vec<Piece>,
    /// True for a macro block, an I/O pad or a ring (and the shape of an I/O pin): the layers with the
    /// rule of tracks do not restrict its access points.
    pub block: bool,
}

/// A placed cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessInst {
    /// The index into [`AccessInput::cells`].
    pub cell: u32,
    /// The lower-left corner of the box after orientation.
    pub at: Point,
    /// The orientation.
    pub orient: Orient,
    /// True when the cell sits in a row with neighbours, false for an I/O pin.
    pub in_row: bool,
}

/// Everything the analysis reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessInput {
    /// The layer stack, in library order.
    pub layers: Vec<AccessLayer>,
    /// The vias of the technology.
    pub vias: Vec<AccessVia>,
    /// The cells.
    pub cells: Vec<AccessCell>,
    /// The placed cells.
    pub insts: Vec<AccessInst>,
    /// Per layer the fixed shapes of the design that belong to no cell: routing blockages and
    /// special wiring.
    pub fixed: Vec<Vec<Rect>>,
    /// The lowest routing layer a wire may use.
    pub min_layer: u16,
    /// The highest routing layer a wire may use.
    pub max_layer: u16,
    /// The manufacturing grid, at least 1.
    pub grid: Dbu,
}

/// How the access pattern of each cell of a cluster is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Dynamic programming over the patterns of each instance along the cluster.
    Dp,
    /// Incremental SAT over the points of each pin, widening the pins of the core.
    Sat,
}

/// The settings of the analysis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccessOptions {
    /// The points a pin needs before the search for lower classes stops.
    pub points: usize,
    /// The points the search looks for in all, past `points`: it goes on through the classes of
    /// higher cost until a pin has this many (the larger of the two counts is the target).
    pub candidates: usize,
    /// The patterns per unique instance.
    pub patterns: usize,
    /// The weight of y in the pin order `x + alpha * y`.
    pub alpha: f64,
    /// The selection of patterns.
    pub selection: Selection,
}
