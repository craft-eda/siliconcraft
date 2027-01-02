//! Where the memory of an engine is: `Ic3::into_heap_parts` takes the engine apart, one part
//! after the other, and reads the bytes that the allocator says are alive after each. The
//! reader of the bytes is the caller's (`examples/memory.rs` and `examples/solve_aiger.rs`
//! install `sc_alloc_probe::Live`). The counts say what the bytes are made of.

use std::collections::BTreeMap;

/// The bytes of each part and the counts that they are made of.
#[derive(Debug, Default)]
pub struct HeapParts {
    /// The bytes alive that each part held, by name, added up over the solvers.
    pub bytes: BTreeMap<&'static str, isize>,
    /// Counts (variables, gates, clauses), added up over the solvers.
    pub counts: BTreeMap<&'static str, u64>,
}

impl HeapParts {
    pub(crate) fn add(&mut self, name: &'static str, bytes: isize) {
        *self.bytes.entry(name).or_default() += bytes;
    }

    pub(crate) fn count(&mut self, name: &'static str, n: u64) {
        *self.counts.entry(name).or_default() += n;
    }

    /// Drops `part` and adds what that freed.
    pub(crate) fn drop_part<T>(&mut self, name: &'static str, live: &dyn Fn() -> isize, part: T) {
        let before = live();
        drop(part);
        self.add(name, before - live());
    }
}
