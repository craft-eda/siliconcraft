//! Repository helpers: `cargo xtask <command>`. See the library for the commands.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

use clap::Parser;

fn main() -> anyhow::Result<()> {
    xtask::run(xtask::Cli::parse())
}
