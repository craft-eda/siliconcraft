//! A count of work for the tests that bound the cost of a pass without a clock.
//!
//! A [`Probe`] is a shared counter that the owner of the work holds: an IR, a context, a server.
//! It is off by default and then costs one branch on a `None`; a test turns it on
//! ([`Probe::counting`]) and reads it back from any thread. Clones count into the same counter,
//! so the work of a pass that runs on pool threads is seen by the test that started it. There is
//! no thread-local and no process-wide counter, and no feature flag: a count does not depend on
//! which crates were built with which features, and a build of one crate after a build of the
//! workspace recompiles nothing for it.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A shared counter of work units, off unless made with [`Probe::counting`].
#[derive(Clone, Default)]
pub struct Probe(Option<Arc<AtomicU64>>);

impl Probe {
    /// A probe that counts nothing.
    #[must_use]
    pub fn off() -> Probe {
        Probe(None)
    }

    /// A probe that counts, from zero. Its clones count into the same counter.
    #[must_use]
    pub fn counting() -> Probe {
        Probe(Some(Arc::new(AtomicU64::new(0))))
    }

    /// Whether the probe counts.
    #[must_use]
    pub fn is_on(&self) -> bool {
        self.0.is_some()
    }

    /// Adds `n` units. Integer additions commute, so the total does not depend on the order of
    /// the threads that add.
    #[inline]
    pub fn add(&self, n: u64) {
        if let Some(c) = &self.0 {
            c.fetch_add(n, Ordering::Relaxed);
        }
    }

    /// The units counted so far; zero for a probe that is off.
    #[must_use]
    pub fn get(&self) -> u64 {
        self.0.as_ref().map_or(0, |c| c.load(Ordering::Relaxed))
    }
}

impl fmt::Debug for Probe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(_) => write!(f, "Probe({})", self.get()),
            None => f.write_str("Probe(off)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_that_is_off_counts_nothing() {
        let p = Probe::off();
        p.add(5);
        assert_eq!((p.get(), p.is_on()), (0, false));
        assert_eq!(Probe::default().get(), 0);
    }

    #[test]
    fn clones_count_into_one_counter() {
        let p = Probe::counting();
        let q = p.clone();
        p.add(2);
        q.add(3);
        assert_eq!((p.get(), q.get()), (5, 5));
        assert_eq!(format!("{p:?}"), "Probe(5)");
    }
}
