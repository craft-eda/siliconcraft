//! A count of what is done for each point of a record or each place of a grid. Tests hold it against the file: the work on
//! one must never come from a product of sizes that it has chosen. It counts in tests only.

#[cfg(test)]
thread_local! {
    static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts more steps.
#[inline]
pub(crate) fn count(more: usize) {
    #[cfg(test)]
    STEPS.set(STEPS.get() + more);
    #[cfg(not(test))]
    let _ = more;
}

/// The steps of this thread since the last call.
#[cfg(test)]
pub(crate) fn take() -> usize {
    STEPS.take()
}
