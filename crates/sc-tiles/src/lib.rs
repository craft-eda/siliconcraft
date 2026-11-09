//! The tile pyramid of a placed design. See `AGENTS.md`.

#[cfg(feature = "build")]
mod build;
pub mod codes;
mod container;
mod decode;
mod encode;
#[cfg(feature = "build")]
mod geometry;
mod grid;
pub mod http;
pub mod route;
#[cfg(feature = "serve")]
pub mod serve;
mod stats;

#[cfg(feature = "build")]
pub use build::{BuildError, BuildOptions, BuildReport, LevelStats, build};
pub use container::{Archive, ArchiveError, Meta};
pub use decode::{DecodeError, Limits, decode, decode_raw};
pub use encode::{encode, encode_raw};
pub use grid::{TileId, World, cover};
pub use stats::{LayerCount, stats};

/// The version of the builder: it changes whenever the same checkpoint would give other bytes, so a
/// stored archive of another version is built again.
pub const BUILDER_VERSION: u32 = 1;

/// Tile edge in screen pixels at every level.
pub const TILE_PX: i64 = 512;
/// Raster edge in samples.
pub const RASTER: usize = 256;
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
pub const MIN_VECTOR_PX: i64 = 4;

/// What a feature belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Layer {
    /// The die outline.
    Die = 0,
    /// Placement rows.
    Rows = 1,
    /// Instance boxes.
    Instances = 2,
    /// Cell pin shapes.
    Pins = 3,
    /// Top-level I/O pin shapes.
    IoPins = 4,
    /// Blockages.
    Blockages = 5,
    /// Instance names (only in `Tile::labels`).
    Labels = 6,
}

impl Layer {
    /// Every layer, in tag order.
    pub const ALL: [Layer; 7] = [
        Layer::Die,
        Layer::Rows,
        Layer::Instances,
        Layer::Pins,
        Layer::IoPins,
        Layer::Blockages,
        Layer::Labels,
    ];

    /// The layer with tag `tag`.
    #[must_use]
    pub fn from_tag(tag: u8) -> Option<Layer> {
        Layer::ALL.get(usize::from(tag)).copied()
    }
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
    /// Coverage rasters per layer (covered fraction times 255; row 0 is the lowest y).
    pub rasters: Vec<(Layer, Box<[u8; RASTER_LEN]>)>,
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

    /// The object id of row `raw` of kind `kind`.
    #[must_use]
    pub fn object(kind: u64, raw: u32) -> u64 {
        (kind << 56) | u64::from(raw)
    }
}
