//! Byte counts of the structures of a session, for the measurements that explain peak memory.
//!
//! Nothing here runs unless a measurement asks: the `footprint` methods read lengths and
//! capacities and allocate nothing but the answer.

use std::ops::{Add, AddAssign};

/// The bytes of one structure: `used` is what its elements need, `cap` what the allocation
/// holds, so `cap - used` is the slack (the room a growing `Vec` keeps, or the free slots of a
/// table).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Bytes {
    /// Bytes of the elements in use.
    pub used: u64,
    /// Bytes of the allocation.
    pub cap: u64,
}

impl Bytes {
    /// The bytes of the elements of `v` (its length) and of its allocation (its capacity). Heap
    /// memory that the elements own is not counted.
    #[must_use]
    pub fn of_vec<T>(v: &Vec<T>) -> Bytes {
        let size = std::mem::size_of::<T>() as u64;
        Bytes {
            used: v.len() as u64 * size,
            cap: v.capacity() as u64 * size,
        }
    }

    /// Bytes that are in use and fully allocated: no slack.
    #[must_use]
    pub fn exact(n: u64) -> Bytes {
        Bytes { used: n, cap: n }
    }

    /// The unused part of the allocation.
    #[must_use]
    pub fn slack(self) -> u64 {
        self.cap.saturating_sub(self.used)
    }
}

impl Add for Bytes {
    type Output = Bytes;
    fn add(self, o: Bytes) -> Bytes {
        Bytes {
            used: self.used + o.used,
            cap: self.cap + o.cap,
        }
    }
}

impl AddAssign for Bytes {
    fn add_assign(&mut self, o: Bytes) {
        *self = *self + o;
    }
}

/// The bytes of one column of the IR: the rows it holds and the part of them that does not share
/// its chunks with an older clone (what a write to the clone's source had to copy).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ColumnBytes {
    /// `table.column`, as in [`crate::COLUMNS`].
    pub name: &'static str,
    /// Bytes of the rows of the column.
    pub bytes: u64,
    /// Bytes of the chunks that are not the same allocation as the chunk of the clone compared
    /// with; zero when no clone was given.
    pub copied: u64,
}
