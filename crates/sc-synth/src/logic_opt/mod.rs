//! The technology-independent logic optimisation of the `logic_opt` stage: a script of
//! whole-body commands on the stored Bit IR.
//!
//! - [`command`]: the script commands (`balance`, `rewrite`, `refactor`, `resub`, `dc2`,
//!   `fraig`), their step reports and fault hooks.

pub mod command;
