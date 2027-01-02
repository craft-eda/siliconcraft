//! The integration tests of `craft-bdd`: one binary, one module per area. The modules other than
//! `smoke` were written independently of the port, from the API contract and from the behaviour of
//! CUDD 3.0.0 (reference rows in `../data/cudd-rows.txt`).
#![allow(clippy::pedantic, clippy::unwrap_used, clippy::expect_used)]

mod canonicity;
mod common;
mod determinism;
mod limits;
mod oracle;
mod parity;
mod refcount;
mod reorder;
mod smoke;
mod walk;
