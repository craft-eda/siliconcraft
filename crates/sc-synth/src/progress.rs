//! What a check reports while it runs: the count of the modules compared and the unit it
//! works on.

use craft_api::live::{Live, UnitGuard};

/// The progress of a check, from any thread of it.
pub trait CheckProgress: Sync {
    /// `done` of `total` modules are compared.
    fn tick(&self, done: u64, total: u64);

    /// Opens a unit named `key` (a module) that ends when the guard drops. The default opens
    /// none.
    fn unit(&self, _key: &str) -> Option<UnitGuard> {
        None
    }
}

/// A count callback is a progress that opens no unit.
impl<F: Fn(u64, u64) + Sync> CheckProgress for F {
    fn tick(&self, done: u64, total: u64) {
        self(done, total);
    }
}

/// The progress of a command: the count goes to its phase and each unit to its live handle.
pub struct LiveProgress<'a>(pub &'a Live);

impl CheckProgress for LiveProgress<'_> {
    fn tick(&self, done: u64, total: u64) {
        self.0.progress(done, total);
    }

    fn unit(&self, key: &str) -> Option<UnitGuard> {
        Some(self.0.unit(key))
    }
}
