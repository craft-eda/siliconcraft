//! The architecture table: the canonical architecture of each arithmetic form.
//!
//! Lowering has no choices (a form lowers to one fixed graph); the table names that graph for
//! the adder, the counter tree and the shifter. The lowering files read it and call no builder
//! by name, `datapath` reads the same adder entry as the architecture of a region the step has
//! not touched, and the catalogue keeps it first in its candidate list. A form that the
//! arrival times drive is a pass that rewrites the lowered graph, never a second entry read by
//! lowering.

use crate::prefix::AdderArch;

/// The counter tree that reduces the columns of a sum of rows to two rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeArch {
    /// The Dadda tree (Dadda 1965): each stage takes every column down to the next height of
    /// the series 2, 3, 4, 6, 9, ...; the two rows go to the adder of the table. The form of the
    /// rows (partial products, addends) is not part of the entry.
    Dadda,
}

/// The shifter of the lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftArch {
    /// The logarithmic barrel shifter (Pillmeier, Schulte and Walters, 2002).
    LogBarrel,
}

/// The divider of the lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DivArch {
    /// The restoring array (Parhami, ch. 13 and 15): one subtract and one select for each
    /// quotient bit. Signed division works on the absolute values.
    Restoring,
}

/// The canonical architecture of each form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Canonical {
    /// The adder, the carry chain and the scans.
    pub adder: AdderArch,
    /// The counter tree of a sum of rows (a product, an addend tree).
    pub tree: TreeArch,
    /// The shifter.
    pub shifter: ShiftArch,
    /// The divider (`divu`, `divs`, `modu`, `mods`).
    pub divider: DivArch,
}

/// The table.
pub const CANONICAL: Canonical = Canonical {
    adder: AdderArch::BrentKung,
    tree: TreeArch::Dadda,
    shifter: ShiftArch::LogBarrel,
    divider: DivArch::Restoring,
};

impl AdderArch {
    /// The adder of the lowering (the `adder` entry of [`CANONICAL`]).
    pub const CANONICAL: AdderArch = CANONICAL.adder;
}

impl TreeArch {
    /// The counter tree of the lowering (the `tree` entry of [`CANONICAL`]).
    pub const CANONICAL: TreeArch = CANONICAL.tree;
}

impl ShiftArch {
    /// The shifter of the lowering (the `shifter` entry of [`CANONICAL`]).
    pub const CANONICAL: ShiftArch = CANONICAL.shifter;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_lowering_file_builds_a_prefix_graph_itself() {
        // The graph of an adder comes from the table (`builders.rs`); a lowering file that
        // names `PrefixGraph` builds its own. Code lines only.
        let dir = std::path::Path::new(
            &std::env::var("CARGO_MANIFEST_DIR").expect("run the tests with cargo test or nextest"),
        )
        .join("src/lower");
        let mut seen = 0;
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "rs") || p.file_name().unwrap() == "builders.rs" {
                continue;
            }
            seen += 1;
            let text = std::fs::read_to_string(&p).unwrap();
            for (n, line) in text.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                assert!(!line.contains("PrefixGraph"), "{}:{}", p.display(), n + 1);
            }
        }
        assert!(seen > 10);
    }

    #[test]
    fn the_canonical_adder_is_the_default_record() {
        // A region the datapath step has not touched stores code 0 (`craft-db` cannot name the
        // architecture); it must be the entry of the table.
        assert_eq!(AdderArch::CANONICAL.code(), 0);
        assert_eq!(AdderArch::ALL[0], AdderArch::CANONICAL);
        assert_eq!(AdderArch::catalogue(16)[0], AdderArch::CANONICAL);
    }
}
