//! Test faults of a round. The caller passes a [`Hooks`]; the provided methods do nothing, so a
//! caller that arms no fault implements none.

/// The faults a test may arm inside a round. A method that is not overridden does nothing.
pub trait Hooks: Sync {
    /// A round starts.
    fn begin_round(&self) {}

    /// Whether the first splice of each wave loses the connections of its first new gate before
    /// the region check reads the netlist.
    fn armed(&self) -> bool {
        false
    }

    /// The area added to the cover of region `index` (by its place in the plan) before the gate
    /// of the area recovery.
    fn inflated(&self, _index: usize) -> f64 {
        0.0
    }

    /// Whether the cover of a region of `gates` gates is made to read a constant.
    fn constant_cover(&self, _gates: usize) -> bool {
        false
    }
}
