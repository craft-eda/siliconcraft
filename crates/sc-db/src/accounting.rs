//! Requested-layout bounds of fresh allocations, for the bounded admission of the timer build
//! inputs (`sc-timing`). A bound is available only for the audited compiler and target.

use std::alloc::Layout;
use std::mem::{align_of, size_of};

/// Why a layout bound could not be produced.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountingError {
    /// The compiler or target has no verified container layout.
    #[error("layout bound unavailable for this compiler or target")]
    UnsupportedLayout,
    /// A byte total or an allocation layout overflowed.
    #[error("layout bound overflow")]
    Overflow,
}

/// Whether the compiler and target match the audited layout model.
#[must_use]
pub const fn supported_layout() -> bool {
    cfg!(sc_db_supported_layout)
}

/// Requested backing layout for a fresh vector reserved exactly once.
///
/// # Errors
/// Refuses an unaudited compiler/target or an overflowing layout.
pub fn fresh_vec_layout<T>(capacity: usize) -> Result<Layout, AccountingError> {
    if !supported_layout() || cfg!(miri) {
        return Err(AccountingError::UnsupportedLayout);
    }
    Layout::array::<T>(capacity).map_err(|_| AccountingError::Overflow)
}

/// Conservative requested layout for one reserve on a fresh empty `HashMap`.
///
/// This is the pinned std hashbrown 0.17.1 layout, taking the maximum over its
/// 8-byte and 16-byte control groups on the supported 64-bit targets. Application
/// target features do not establish the features used to compile std. The caller
/// must use a fresh empty map, reserve once, and insert at most `entries` distinct
/// keys. Deletion, cloning, shrinking and later reservation are outside this model.
///
/// # Errors
/// Refuses an unaudited compiler/target or an overflowing layout.
pub fn fresh_hash_map_layout<K, V>(entries: usize) -> Result<Layout, AccountingError> {
    if !supported_layout() || cfg!(miri) {
        return Err(AccountingError::UnsupportedLayout);
    }
    let eight = map_layout::<(K, V)>(entries, 8)?;
    let sixteen = map_layout::<(K, V)>(entries, 16)?;
    Layout::from_size_align(
        eight.size().max(sixteen.size()),
        eight.align().max(sixteen.align()),
    )
    .map_err(|_| AccountingError::Overflow)
}

fn map_layout<T>(entries: usize, group: usize) -> Result<Layout, AccountingError> {
    let alignment = align_of::<T>().max(group);
    if entries == 0 {
        return Layout::from_size_align(0, alignment).map_err(|_| AccountingError::Overflow);
    }
    let buckets = if entries < 15 {
        let minimum = match (group, size_of::<T>()) {
            (16, 0..=1) => 14,
            (16, 2..=3) | (8, 0..=1) => 7,
            _ => 3,
        };
        match entries.max(minimum) {
            0..=3 => 4,
            4..=7 => 8,
            _ => 16,
        }
    } else {
        (entries.checked_mul(8).ok_or(AccountingError::Overflow)? / 7)
            .checked_next_power_of_two()
            .ok_or(AccountingError::Overflow)?
    };
    let control = size_of::<T>()
        .checked_mul(buckets)
        .and_then(|n| n.checked_add(alignment - 1))
        .ok_or(AccountingError::Overflow)?
        & !(alignment - 1);
    let bytes = control
        .checked_add(buckets)
        .and_then(|n| n.checked_add(group))
        .ok_or(AccountingError::Overflow)?;
    Layout::from_size_align(bytes, alignment).map_err(|_| AccountingError::Overflow)
}
