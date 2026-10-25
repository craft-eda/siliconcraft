//! Fallible parallel map.

use rayon::prelude::*;
use sc_api::diag::Diagnostic;

/// Maps every item of `items` with `f` in parallel and returns the values in input
/// order, or the error of the lowest index when any item fails.
///
/// Every item is mapped, so the reported error does not depend on which thread failed
/// first. This is the only fallible parallel map engines may use; see the crate docs.
///
/// # Errors
///
/// The `Diagnostic` returned by `f` for the lowest failing index.
pub fn try_map<T: Sync, R: Send>(
    items: &[T],
    f: impl Fn(usize, &T) -> Result<R, Diagnostic> + Sync,
) -> Result<Vec<R>, Diagnostic> {
    let results: Vec<Result<R, Diagnostic>> =
        items.par_iter().enumerate().map(|(i, x)| f(i, x)).collect();
    results.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes;
    use crate::determinism_check;

    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn fail_at(i: usize, x: &usize) -> Result<usize, Diagnostic> {
        if *x == 4_000 || *x == 7_000 {
            Err(Diagnostic::error(codes::INVALID, format!("item {i}")))
        } else {
            Ok(*x)
        }
    }

    #[test]
    fn try_map_lowest_error() {
        let items: Vec<usize> = (0..10_000).collect();
        let msg = determinism_check(|| try_map(&items, fail_at).unwrap_err().message);
        assert_eq!(msg, "item 4000");
    }

    #[test]
    fn try_map_ok() {
        let items: Vec<usize> = (0..10_000).collect();
        let out = determinism_check(|| try_map(&items, |i, x| Ok(i * 2 + *x)).unwrap());
        assert_eq!(out.len(), 10_000);
        assert!(out.iter().enumerate().all(|(i, &v)| v == i * 3));
    }
}
