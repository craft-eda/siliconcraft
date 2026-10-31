//! The mapping rules from the typed AST into the equivalence model, one module per area.
//! Each module lists the slang kinds it maps in `SUPPORTED`.

pub mod array;
pub mod cells;
pub mod constant;
pub mod expr;
pub mod hier;
pub mod iface;
pub mod init;
pub mod proc_comb;
pub mod proc_ff;
pub mod proc_loop;
pub mod stream;
pub mod subprog;
pub mod tristate;
