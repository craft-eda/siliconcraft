//! The shapes the checker reads: rectangles on a layer with an owner and a class.
//!
//! The owner decides which shapes form one polygon and which pairs are shorts: a net, the
//! obstructions of one instance, one routing blockage, one unconnected signal pin, or all
//! unconnected power or ground pins (each of those two groups is one owner, the rule of the
//! reference checker (`TritonRoute`)). The class decides the scope of a check (see
//! [`Scope`]).

use craft_core::geom::{Dbu, Rect};
use craft_core::mask::Mask;

/// Who a shape belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Owner {
    /// A net, by its row.
    Net(u32),
    /// The unconnected power pins of the design.
    FloatingPower,
    /// The unconnected ground pins of the design.
    FloatingGround,
    /// An unconnected signal pin: instance row and master pin index, or `u32::MAX` and the row
    /// of an I/O pin.
    Pin(u32, u32),
    /// The obstructions of an instance, by its row.
    Obstruction(u32),
    /// A routing blockage, by its row.
    Blockage(u32),
}

impl Owner {
    /// True for an obstruction or a blockage.
    #[must_use]
    pub fn is_blockage(self) -> bool {
        matches!(self, Owner::Obstruction(_) | Owner::Blockage(_))
    }
}

/// What made a shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    /// Regular wiring: segments and vias of `NETS`.
    Routed,
    /// Special wiring: segments of `SPECIALNETS`.
    Special,
    /// The vias of `SPECIALNETS`: checked as special wiring, and told apart for the router, which
    /// blocks other nets from a supply segment and only prices a supply via.
    SpecialVia,
    /// Shapes of cells and the floorplan: pins, I/O pins, obstructions and routing blockages.
    Fixed,
}

/// The shapes a check treats as its own. A shape outside the scope is fixed: a pair of two
/// fixed shapes is not checked, and a shape rule needs a part of the polygon in the scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// Regular wiring only: the scope of the reference checker (`TritonRoute`).
    Routed,
    /// Regular and special wiring.
    Wiring,
    /// Every shape.
    All,
}

impl Scope {
    /// True when shapes of `c` are in the scope.
    #[must_use]
    pub fn active(self, c: Class) -> bool {
        match self {
            Scope::Routed => c == Class::Routed,
            Scope::Wiring => c != Class::Fixed,
            Scope::All => true,
        }
    }
}

/// One rectangle of the layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Shape {
    /// The layer, an index into the library layers.
    pub layer: u16,
    /// The owner.
    pub owner: Owner,
    /// The rectangle, `lo` below and left of `hi`.
    pub rect: Rect,
    /// What made it.
    pub class: Class,
    /// Its mask; `None` when the source gives none, which is not mask 1. It is the last field,
    /// so shapes sort by it only when they are equal otherwise. It takes the padding of the
    /// struct: a shape is 32 bytes with or without it.
    pub mask: Mask,
}

const _: () = assert!(std::mem::size_of::<Shape>() == 32);

/// A set of masks, one bit per mask number; 0 for no known mask. A mask number above 31 shares
/// the last bit (no layer has that many).
pub type Masks = u32;

/// The set that holds `m` only, or nothing.
#[must_use]
pub fn mask_bit(m: Mask) -> Masks {
    m.map_or(0, |m| 1 << m.get().min(31))
}

/// The set that holds the mask number `n` of a rule clause.
#[must_use]
pub fn number_bit(n: u32) -> Masks {
    1 << n.min(31)
}

/// Takes the masks off `shapes`, in parallel: for a caller that does not read masks.
pub fn clear_masks(shapes: &mut [Shape]) {
    craft_kernel::for_chunks_mut(shapes, 1 << 16, |_, chunk| {
        for s in chunk {
            s.mask = None;
        }
    });
}

/// A rectangle from four coordinates.
#[must_use]
pub fn rect(x0: Dbu, y0: Dbu, x1: Dbu, y1: Dbu) -> Rect {
    Rect::new(
        craft_core::geom::Point { x: x0, y: y0 },
        craft_core::geom::Point { x: x1, y: y1 },
    )
}
