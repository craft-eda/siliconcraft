//! The tile pyramid of a placed design. See `AGENTS.md`.

#[cfg(feature = "build")]
mod build;
pub mod codes;
mod container;
pub mod ctree;
mod decode;
pub mod drc;
mod encode;
pub mod frames;
#[cfg(feature = "build")]
mod geometry;
mod grid;
pub mod heat;
pub mod hier;
pub mod http;
#[cfg(feature = "build")]
mod on_demand;
mod raster;
pub mod route;
#[cfg(feature = "serve")]
pub mod serve;
mod stats;
#[cfg(feature = "build")]
mod survey;

#[cfg(feature = "build")]
pub use build::{BuildError, BuildOptions, BuildReport, LevelStats, build};
pub use container::{Archive, ArchiveError, Meta, Note, group_name, parse_group};
pub use decode::{DecodeError, Limits, decode, decode_raw};
pub use encode::{encode, encode_raw};
#[cfg(feature = "build")]
pub use geometry::{NetShape, net_shapes, net_shapes_rows, tech_names};
pub use grid::{TileId, World, cover};
#[cfg(feature = "build")]
pub use on_demand::{Built, Spill, SpillError, TileBlobs, build_tiles, build_tiles_with};
pub use raster::{RASTER_BYTES, Raster};
pub use stats::{LayerCount, stats};
#[cfg(feature = "build")]
pub use survey::Survey;

/// The version of the builder: it changes whenever the same checkpoint would give other bytes, so a
/// stored archive of another version is built again.
pub const BUILDER_VERSION: u32 = 10;

/// Tile edge in screen pixels at every level.
pub const TILE_PX: i64 = 512;
/// Raster edge in samples.
pub const RASTER: usize = 512;
/// Samples per raster.
pub const RASTER_LEN: usize = RASTER * RASTER;

/// A zeroed raster on the heap (never built on the stack).
pub(crate) fn zeroed_raster() -> Box<[u8; RASTER_LEN]> {
    match vec![0u8; RASTER_LEN].into_boxed_slice().try_into() {
        Ok(b) => b,
        Err(_) => unreachable!("the length is RASTER_LEN"),
    }
}

/// Lower-case hex of `bytes`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(DIGITS[usize::from(b >> 4)]));
        s.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    s
}
/// A feature at least this many pixels across (min of width and height) is drawn as a vector.
pub const MIN_VECTOR_PX: i64 = 2;

/// What kind of content a layer holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Kind {
    /// Placement rows.
    Rows = 1,
    /// Blockages.
    Blockages = 2,
    /// Instance boxes.
    Instances = 3,
    /// Top-level I/O pin shapes, on their technology layer.
    IoPins = 4,
    /// Instance names (only in `Tile::labels`).
    Labels = 5,
    /// Cell pin shapes, on their technology layer.
    Pins = 6,
    /// Cell obstruction shapes, on their technology layer.
    Obstructions = 7,
    /// Route segments, on their technology layer.
    Wires = 8,
    /// Via cut rectangles, on the cut layer.
    Vias = 9,
    /// The enclosures of a via on the routing layer just below its cut. They are stored in the
    /// group of the cut layer (`Layer::tech` is the cut layer).
    ViaBelow = 10,
    /// The enclosures of a via on the routing layer just above its cut, in the group of the cut.
    ViaAbove = 11,
    /// Macro boxes (instances of a block master), in the placement group.
    Macros = 12,
    /// Route segments of special wiring, on their technology layer.
    SpecialWires = 13,
    /// Via cut rectangles of special wiring, on the cut layer.
    SpecialVias = 14,
    /// The enclosures below the cut of a via of special wiring, in the group of the cut.
    SpecialViaBelow = 15,
    /// The enclosures above the cut of a via of special wiring, in the group of the cut.
    SpecialViaAbove = 16,
    /// I/O cell boxes (instances of a pad master and the corner cells of the I/O ring), in the
    /// placement group.
    IoCells = 17,
}

impl Kind {
    /// Every kind, in tag order.
    pub const ALL: [Kind; 17] = [
        Kind::Rows,
        Kind::Blockages,
        Kind::Instances,
        Kind::IoPins,
        Kind::Labels,
        Kind::Pins,
        Kind::Obstructions,
        Kind::Wires,
        Kind::Vias,
        Kind::ViaBelow,
        Kind::ViaAbove,
        Kind::Macros,
        Kind::SpecialWires,
        Kind::SpecialVias,
        Kind::SpecialViaBelow,
        Kind::SpecialViaAbove,
        Kind::IoCells,
    ];

    /// The kind with tag `tag`.
    #[must_use]
    pub fn from_tag(tag: u8) -> Option<Kind> {
        Kind::ALL.iter().copied().find(|k| *k as u8 == tag)
    }

    /// True for the kinds that sit on a technology layer.
    #[must_use]
    pub fn has_tech(self) -> bool {
        matches!(
            self,
            Kind::IoPins
                | Kind::Pins
                | Kind::Obstructions
                | Kind::Wires
                | Kind::Vias
                | Kind::ViaBelow
                | Kind::ViaAbove
                | Kind::SpecialWires
                | Kind::SpecialVias
                | Kind::SpecialViaBelow
                | Kind::SpecialViaAbove
        )
    }

    /// True for the kinds of special wiring (the power grid and its vias).
    #[must_use]
    pub fn is_special(self) -> bool {
        matches!(
            self,
            Kind::SpecialWires | Kind::SpecialVias | Kind::SpecialViaBelow | Kind::SpecialViaAbove
        )
    }

    /// The kind of special wiring that a kind of regular wiring is the counterpart of; any other
    /// kind is its own.
    #[must_use]
    pub fn special(self) -> Kind {
        match self {
            Kind::Wires => Kind::SpecialWires,
            Kind::Vias => Kind::SpecialVias,
            Kind::ViaBelow => Kind::SpecialViaBelow,
            Kind::ViaAbove => Kind::SpecialViaAbove,
            k => k,
        }
    }

    /// The kind of regular wiring that a kind of special wiring is the counterpart of; any other
    /// kind is its own.
    #[must_use]
    pub fn regular(self) -> Kind {
        match self {
            Kind::SpecialWires => Kind::Wires,
            Kind::SpecialVias => Kind::Vias,
            Kind::SpecialViaBelow => Kind::ViaBelow,
            Kind::SpecialViaAbove => Kind::ViaAbove,
            k => k,
        }
    }

    /// The name of the kind, as the metadata and the reports write it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Kind::Rows => "rows",
            Kind::Blockages => "blockages",
            Kind::Instances => "instances",
            Kind::IoPins => "io_pins",
            Kind::Labels => "labels",
            Kind::Pins => "pins",
            Kind::Obstructions => "obstructions",
            Kind::Wires => "wires",
            Kind::Vias => "vias",
            Kind::ViaBelow => "via_below",
            Kind::ViaAbove => "via_above",
            Kind::Macros => "macros",
            Kind::SpecialWires => "special_wires",
            Kind::SpecialVias => "special_vias",
            Kind::SpecialViaBelow => "special_via_below",
            Kind::SpecialViaAbove => "special_via_above",
            Kind::IoCells => "io_cells",
        }
    }
}

/// A layer of a tile: a kind and, for the kinds on a technology layer, its index in the
/// technology layer table of the archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Layer {
    /// The kind.
    pub kind: Kind,
    /// The technology layer index, or [`Layer::NONE`].
    pub tech: u16,
}

/// The group of tiles that holds the placement layers (rows, blockages, macros, instances, I/O pins,
/// labels). The other groups are technology layers, named by their index.
pub const PLACEMENT: u16 = u16::MAX;

impl Layer {
    /// The technology index of a layer that has none.
    pub const NONE: u16 = u16::MAX;

    /// The group of tiles this layer is stored in: the technology layer for pins, obstructions,
    /// wires and vias, [`PLACEMENT`] for the rest. A via is in the group of its cut layer: its
    /// enclosures (`ViaBelow`, `ViaAbove`) carry the cut layer as their technology index.
    #[must_use]
    pub const fn group(self) -> u16 {
        match self.kind {
            Kind::Pins
            | Kind::Obstructions
            | Kind::Wires
            | Kind::Vias
            | Kind::ViaBelow
            | Kind::ViaAbove
            | Kind::SpecialWires
            | Kind::SpecialVias
            | Kind::SpecialViaBelow
            | Kind::SpecialViaAbove => self.tech,
            _ => PLACEMENT,
        }
    }
    /// Placement rows.
    pub const ROWS: Layer = Layer::placement(Kind::Rows);
    /// Blockages.
    pub const BLOCKAGES: Layer = Layer::placement(Kind::Blockages);
    /// Instance boxes.
    pub const INSTANCES: Layer = Layer::placement(Kind::Instances);
    /// Macro boxes.
    pub const MACROS: Layer = Layer::placement(Kind::Macros);
    /// I/O cell boxes.
    pub const IO_CELLS: Layer = Layer::placement(Kind::IoCells);
    /// Instance names.
    pub const LABELS: Layer = Layer::placement(Kind::Labels);

    /// A layer of a kind that has no technology layer.
    #[must_use]
    pub const fn placement(kind: Kind) -> Layer {
        Layer {
            kind,
            tech: Layer::NONE,
        }
    }

    /// A layer of `kind` on technology layer `tech`.
    #[must_use]
    pub const fn on(kind: Kind, tech: u16) -> Layer {
        Layer { kind, tech }
    }
}

impl std::fmt::Display for Layer {
    /// `wires@3` for a kind on technology layer 3, `instances` for a kind without one.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.tech == Layer::NONE {
            write!(f, "{}", self.kind.name())
        } else {
            write!(f, "{}@{}", self.kind.name(), self.tech)
        }
    }
}

/// What a technology layer is used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TechKind {
    /// A metal layer for wires.
    Routing = 0,
    /// A via cut layer.
    Cut = 1,
    /// Any other layer (masterslice, overlap, implant, or one the library does not list).
    Other = 2,
}

impl TechKind {
    /// The kind with tag `tag`.
    #[must_use]
    pub fn from_tag(tag: u8) -> Option<TechKind> {
        [TechKind::Routing, TechKind::Cut, TechKind::Other]
            .into_iter()
            .find(|k| *k as u8 == tag)
    }

    /// The name in the metadata.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            TechKind::Routing => "routing",
            TechKind::Cut => "cut",
            TechKind::Other => "other",
        }
    }
}

/// The preferred direction of a technology layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TechDirection {
    /// No preferred direction (or a diagonal one).
    None = 0,
    /// Wires run along x.
    Horizontal = 1,
    /// Wires run along y.
    Vertical = 2,
}

impl TechDirection {
    /// The direction with tag `tag`.
    #[must_use]
    pub fn from_tag(tag: u8) -> Option<TechDirection> {
        [
            TechDirection::None,
            TechDirection::Horizontal,
            TechDirection::Vertical,
        ]
        .into_iter()
        .find(|k| *k as u8 == tag)
    }

    /// The name in the metadata.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            TechDirection::None => "none",
            TechDirection::Horizontal => "horizontal",
            TechDirection::Vertical => "vertical",
        }
    }
}

/// A technology layer of the library: the archive lists them in library order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TechLayer {
    /// The name in the technology LEF (`L<index>` for an index the library does not have).
    pub name: String,
    /// What the layer is used for.
    pub kind: TechKind,
    /// The preferred direction.
    pub direction: TechDirection,
}

/// A rectangle of one object, `[x0, y0, x1, y1]` in DBU, upper corner exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Feature {
    /// The layer.
    pub layer: Layer,
    /// The object: kind in the top byte, row number below.
    pub object: u64,
    /// The rectangle.
    pub rect: [i32; 4],
}

/// The content of one tile.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    /// Where the tile is.
    pub id: TileId,
    /// Vector features per layer.
    pub vectors: Vec<(Layer, Vec<Feature>)>,
    /// Coverage rasters per layer, 4 bits per sample.
    pub rasters: Vec<(Layer, Raster)>,
    /// Instance names: object and text.
    pub labels: Vec<(u64, String)>,
}

/// Object kinds in the top byte of an object id.
pub mod kind {
    /// A placement row.
    pub const ROW: u64 = 1;
    /// An instance.
    pub const INSTANCE: u64 = 2;
    /// A pin of an instance.
    pub const PIN: u64 = 3;
    /// A top-level I/O pin.
    pub const IO_PIN: u64 = 4;
    /// A blockage.
    pub const BLOCKAGE: u64 = 5;
    /// A route segment of regular wiring; the row is the net.
    pub const WIRE: u64 = 6;
    /// A route segment of special wiring; the row is the net.
    pub const SPECIAL_WIRE: u64 = 7;
    /// A via of regular wiring; the row is the net.
    pub const VIA: u64 = 8;
    /// A via of special wiring; the row is the net.
    pub const SPECIAL_VIA: u64 = 9;
    /// A cell obstruction; it has no object, so the row is 0.
    pub const OBSTRUCTION: u64 = 10;

    /// The object id of row `raw` of kind `kind`.
    #[must_use]
    pub fn object(kind: u64, raw: u32) -> u64 {
        (kind << 56) | u64::from(raw)
    }
}
