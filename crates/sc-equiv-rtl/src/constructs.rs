//! The construct table of the RTL mapping: the union of the `SUPPORTED` lists of the mapping
//! modules.

use crate::map;

/// Every module's list, in a fixed order.
const LISTS: &[&[(&str, &str)]] = &[
    crate::json::SUPPORTED,
    map::expr::SUPPORTED,
    map::hier::SUPPORTED,
    map::proc_comb::SUPPORTED,
    map::proc_ff::SUPPORTED,
    map::proc_loop::SUPPORTED,
    map::subprog::SUPPORTED,
    map::iface::SUPPORTED,
    map::stream::SUPPORTED,
    map::array::SUPPORTED,
    map::init::SUPPORTED,
    map::tristate::SUPPORTED,
    map::cells::SUPPORTED,
];

/// All supported constructs as (name, note), in table order.
#[must_use]
pub fn constructs() -> Vec<(&'static str, &'static str)> {
    LISTS.iter().flat_map(|l| l.iter().copied()).collect()
}

/// The note of a supported construct, or `None` if it is not supported.
#[must_use]
pub fn support(name: &str) -> Option<&'static str> {
    LISTS
        .iter()
        .flat_map(|l| l.iter())
        .find(|(n, _)| *n == name)
        .map(|(_, note)| *note)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_table_supports_nothing() {
        assert_eq!(constructs().len(), 0);
        assert_eq!(support("always_ff"), None);
    }
}
