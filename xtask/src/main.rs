//! Repository helpers: `cargo xtask <command>`. See the library for the commands.

use clap::Parser;

fn main() -> anyhow::Result<()> {
    xtask::run(xtask::Cli::parse())
}
