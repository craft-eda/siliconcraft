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
    if crate::pool::is_serial() {
        return items.iter().enumerate().map(|(i, x)| f(i, x)).collect();
    }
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
        if *x == 4_000 {
            // Slow, so an implementation that returns the first error to arrive reports
            // item 7000 whenever two or more threads run.
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if *x == 4_000 || *x == 7_000 {
            Err(Diagnostic::new(codes::INVALID, format!("item {i}")))
        } else {
            Ok(*x)
        }
    }

    #[test]
    fn try_map_lowest_error() {
        let items: Vec<usize> = (0..10_000).collect();
        let err = determinism_check(|| {
            let e = try_map(&items, fail_at).unwrap_err();
            (e.code().as_str().to_owned(), e.message)
        });
        assert_eq!(err, ("KRN0006".to_owned(), "item 4000".to_owned()));
    }

    #[test]
    fn a_serial_scope_gives_the_same_values_and_the_same_lowest_error() {
        let items: Vec<usize> = (0..10_000).collect();
        let plain = try_map(&items, |i, x| Ok(i * 2 + *x)).unwrap();
        let serial = crate::pool::serial(|| try_map(&items, |i, x| Ok(i * 2 + *x)).unwrap());
        assert_eq!(plain, serial);
        let err = crate::pool::serial(|| try_map(&items, fail_at).unwrap_err());
        assert_eq!(err.message, "item 4000");
        let mut a: Vec<(u32, u32)> = (0..5_000_u32).map(|i| (i % 7, i)).collect();
        let mut b = a.clone();
        crate::sort_by_key(&mut a, |p| p.0);
        crate::pool::serial(|| crate::sort_by_key(&mut b, |p| p.0));
        assert_eq!(a, b);
    }

    #[test]
    fn try_map_ok() {
        let items: Vec<usize> = (0..10_000).collect();
        let out = determinism_check(|| try_map(&items, |i, x| Ok(i * 2 + *x)).unwrap());
        assert_eq!(out.len(), 10_000);
        assert!(out.iter().enumerate().all(|(i, &v)| v == i * 3));
    }
}
