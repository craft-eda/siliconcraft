//! `cargo xtask cloud`: the VM of the scheduled benchmark. See `AGENTS.md`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod startup;
mod vm;

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use vm::{Provisioning, VmSpec};

#[derive(Parser)]
#[command(name = "cargo xtask", bin_name = "cargo xtask")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// The VM of the scheduled benchmark: create it, delete it, ask whether it was preempted.
    /// Runs in `xtask-cloud`; needs Google application default credentials.
    Cloud {
        #[command(subcommand)]
        action: Action,
    },
}

#[derive(Subcommand)]
enum Action {
    /// Create, delete or inspect the benchmark VM.
    Vm {
        #[command(subcommand)]
        action: VmAction,
    },
}

#[derive(Subcommand)]
enum VmAction {
    /// Create the VM and wait for the insert. With no capacity, write `created=false` and
    /// `cause=stockout` to `GITHUB_OUTPUT` and exit 0; on success `created=true`.
    Create {
        #[arg(long)]
        project: String,
        #[arg(long)]
        zone: String,
        #[arg(long)]
        name: String,
        /// The runner label, put on the instance as the label `runner`.
        #[arg(long)]
        label: String,
        #[arg(long, value_enum, default_value = "spot")]
        provisioning: Provisioning,
        /// A file with the JIT config of the runner.
        #[arg(long, value_name = "FILE")]
        jit_config_file: PathBuf,
    },
    /// Delete the VM and wait; exit 0 when it is gone.
    Delete {
        #[arg(long)]
        project: String,
        #[arg(long)]
        zone: String,
        #[arg(long)]
        name: String,
    },
    /// Print `preempted` when a preemption of the VM is on record, else `no`.
    Preempted {
        #[arg(long)]
        project: String,
        #[arg(long)]
        zone: String,
        #[arg(long)]
        name: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the async runtime")?;
    let Command::Cloud {
        action: Action::Vm { action },
    } = cli.command;
    rt.block_on(async {
        match action {
            VmAction::Create {
                project,
                zone,
                name,
                label,
                provisioning,
                jit_config_file,
            } => {
                let jit_config = std::fs::read_to_string(&jit_config_file)
                    .with_context(|| format!("cannot read {}", jit_config_file.display()))?
                    .trim()
                    .to_owned();
                vm::create(&VmSpec {
                    project,
                    zone,
                    name,
                    label,
                    provisioning,
                    jit_config,
                })
                .await
            }
            VmAction::Delete {
                project,
                zone,
                name,
            } => vm::delete(&project, &zone, &name).await,
            VmAction::Preempted {
                project,
                zone,
                name,
            } => vm::preempted(&project, &zone, &name).await,
        }
    })
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_driver_lists_exactly_these_commands_with_their_description() {
        let here = Cli::command();
        let driver = xtask::Cli::command();
        let forwarded = xtask::forwarded_cloud();
        let mut mine: Vec<&str> = here
            .get_subcommands()
            .map(clap::Command::get_name)
            .collect();
        mine.sort_unstable();
        let mut theirs: Vec<&str> = forwarded.iter().map(String::as_str).collect();
        theirs.sort_unstable();
        assert_eq!(mine, theirs);
        for sub in here.get_subcommands() {
            let stub = driver.find_subcommand(sub.get_name()).unwrap();
            assert_eq!(
                sub.get_about().map(ToString::to_string),
                stub.get_about().map(ToString::to_string),
                "description of `{}`",
                sub.get_name()
            );
        }
    }

    #[test]
    fn vm_has_the_three_actions() {
        let cli = Cli::command();
        let vm = cli
            .find_subcommand("cloud")
            .unwrap()
            .find_subcommand("vm")
            .unwrap();
        let mut names: Vec<_> = vm.get_subcommands().map(clap::Command::get_name).collect();
        names.sort_unstable();
        assert_eq!(names, ["create", "delete", "preempted"]);
    }
}
