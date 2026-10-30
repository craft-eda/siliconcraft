//! `cargo xtask equiv`: commands of the equivalence check that need the pinned tools.
//!
//! - `kinds [--check]` lists every AST kind of the pinned slang (`kinds.rs`) and writes
//!   `crates/sc-equiv-rtl/data/slang-kinds.tsv`. It needs `SC_EQUIV_TOOLS` (`nix develop .#synth`).
//!
//! Tests (part of CI) check that every AST kind the slang worker emits is in the checked-in
//! inventory, so the inventory and the worker list cannot drift apart.

mod kinds;

use std::path::Path;

use anyhow::Result;
use clap::Subcommand;

/// The `equiv` actions.
#[derive(Subcommand)]
pub enum Action {
    /// Write the inventory of every AST kind of the pinned slang (`SLANG_ENUM` of the headers
    /// under `include/slang/ast/`) to `crates/sc-equiv-rtl/data/slang-kinds.tsv`. Needs
    /// `SC_EQUIV_TOOLS` (run inside `nix develop .#synth`).
    Kinds {
        /// Fail if the file differs from what the headers give, instead of writing it.
        #[arg(long)]
        check: bool,
    },
}

/// Run an action.
pub fn run(root: &Path, action: &Action) -> Result<()> {
    match action {
        Action::Kinds { check } => kinds::run(root, *check),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::kinds::{inventory_lines, missing_worker_kinds};

    /// The enums of the worker list that are no slang AST enum: system subroutine names and
    /// attribute names.
    const NOT_AST_ENUMS: &[&str] = &["SystemSubroutine", "attribute"];

    fn read(rel: &str) -> String {
        let path = crate::workspace_root().join(rel);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
    }

    #[test]
    fn every_worker_kind_is_in_the_inventory() {
        let worker = read("workers/slang/kinds.tsv");
        let inventory = read("crates/sc-equiv-rtl/data/slang-kinds.tsv");
        let missing = missing_worker_kinds(&worker, &inventory, NOT_AST_ENUMS);
        assert!(missing.is_empty(), "not in the inventory: {missing:?}");
        // The check looks at many rows.
        assert!(inventory_lines(&inventory).len() > 350);
    }

    #[test]
    fn missing_worker_kinds_finds_gaps() {
        let inventory = "enum\tvalue\theader\nA\tx\ta.h\nA\ty\ta.h\n";
        let ok = "enum\tkind\tcontext\nA\tx\tc\nZ\tfree\tc\n";
        assert_eq!(missing_worker_kinds(ok, inventory, &["Z"]), [] as [&str; 0]);
        // A kind the inventory lacks.
        let gap = "enum\tkind\tcontext\nA\tq\tc\n";
        assert_eq!(missing_worker_kinds(gap, inventory, &["Z"]), ["A::q"]);
        // An enum the inventory lacks and the exceptions do not name.
        let other = "enum\tkind\tcontext\nB\tx\tc\n";
        assert_eq!(missing_worker_kinds(other, inventory, &["Z"]), ["B::x"]);
        // The exception list is exact.
        assert_eq!(missing_worker_kinds(ok, inventory, &[]), ["Z::free"]);
    }
}
