//! The integration tests of `sc-word-inv`.
//!
//! The tests that run rIC3 need `SC_RIC3` and are ignored by default (run them with
//! `--run-ignored all`); the tests of the Lean side need `lake` and `lean` of the dev shell.

mod designs;
mod harness;
mod lean_check;
mod monitor;
mod real;
mod unit;
