//! Core types of the timer.

/// A vertex of the timing graph: a pin. A graph as built numbers its vertices by level; after a
/// topology edit vertex order is no longer level order (see `Graph::key`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VertexId(pub u32);

/// An arc of the timing graph: a cell arc or a net arc.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArcId(pub u32);

/// A net in the timer's own numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetIdx(pub u32);

/// A tag: the launch clock, edge and exception state carried with an arrival.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TagId(pub u32);

/// A clock defined by the constraints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClockId(pub u32);

/// A scenario: a corner and a mode, by its index in the declared scenarios (`Scenario(0)` is
/// the implicit one of a design that declares none).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Scenario(pub u16);

impl Scenario {
    /// Not one scenario but the worst over the scenarios whose checks include the side that
    /// is asked: the late side (`El::Late`) is setup, the early side (`El::Early`) is hold.
    pub const WORST: Scenario = Scenario(u16::MAX);
}

/// Early (min, hold side) or late (max, setup side) analysis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum El {
    /// The minimum delay.
    Early = 0,
    /// The maximum delay.
    Late = 1,
}

impl El {
    /// Both values in index order.
    pub const ALL: [El; 2] = [El::Early, El::Late];

    /// The dense index, 0 for early and 1 for late.
    #[must_use]
    pub const fn idx(self) -> usize {
        self as usize
    }
}

/// A rising or falling signal edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rf {
    /// The rising edge.
    Rise = 0,
    /// The falling edge.
    Fall = 1,
}

impl Rf {
    /// Both values in index order.
    pub const ALL: [Rf; 2] = [Rf::Rise, Rf::Fall];

    /// The dense index, 0 for rise and 1 for fall.
    #[must_use]
    pub const fn idx(self) -> usize {
        self as usize
    }

    /// The other edge.
    #[must_use]
    pub const fn flip(self) -> Rf {
        match self {
            Rf::Rise => Rf::Fall,
            Rf::Fall => Rf::Rise,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_rf_indices_are_dense() {
        assert_eq!(El::ALL.map(El::idx), [0, 1]);
        assert_eq!(Rf::ALL.map(Rf::idx), [0, 1]);
        assert_eq!(El::ALL, [El::Early, El::Late]);
        assert_eq!(Rf::ALL, [Rf::Rise, Rf::Fall]);
        assert_eq!(Rf::Rise.flip(), Rf::Fall);
        assert_eq!(Rf::Fall.flip(), Rf::Rise);
    }
}
