//! `cargo xtask cloud`: the VMs of the gate and of the scheduled benchmark. See `AGENTS.md`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod profile;
mod startup;
mod vm;

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use profile::{Profile, Provisioning};
use vm::VmSpec;

#[derive(Parser)]
#[command(name = "cargo xtask", bin_name = "cargo xtask")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// The VMs of the gate and of the benchmark: create, delete, ask whether preempted, build the cache image.
    /// Runs in `xtask-cloud`; needs Google application default credentials.
    Cloud {
        #[command(subcommand)]
        action: Action,
    },
}

#[derive(Subcommand)]
enum Action {
    /// Create, delete or inspect a VM.
    Vm {
        #[command(subcommand)]
        action: VmAction,
    },
    /// Build the cache image of a profile.
    Image {
        #[command(subcommand)]
        action: ImageAction,
    },
}

#[derive(Subcommand)]
enum ImageAction {
    /// Stop the VM, create an image of the family of the profile from its boot disk and keep
    /// the newest three images of the family.
    Create {
        #[arg(long)]
        project: String,
        #[arg(long)]
        zone: String,
        /// The profile that decides the image family.
        #[arg(long, value_parser = profile::find)]
        profile: &'static Profile,
        /// The VM whose boot disk becomes the image.
        #[arg(long = "from", value_name = "VM")]
        from: String,
    },
}

#[derive(Subcommand)]
enum VmAction {
    /// Create the VM and wait for the insert. With no capacity, write `created=false` and
    /// `cause=stockout` to `GITHUB_OUTPUT` and exit 0; on success `created=true` and the
    /// model used as `provisioning=`.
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
        /// The kind of VM: a row of the profile table (`bench` or `ci`).
        #[arg(long, default_value = profile::DEFAULT_PROFILE, value_parser = profile::find)]
        profile: &'static Profile,
        /// Overrides the provisioning model of the profile.
        #[arg(long, value_enum)]
        provisioning: Option<Provisioning>,
        /// The model to try once more, in the same call, when the first has no capacity.
        #[arg(long, value_enum)]
        fallback: Option<Provisioning>,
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
    let Command::Cloud { action } = cli.command;
    let action = match action {
        Action::Vm { action } => action,
        Action::Image {
            action:
                ImageAction::Create {
                    project,
                    zone,
                    profile,
                    from,
                },
        } => return rt.block_on(vm::image_create(profile, &project, &zone, &from)),
    };
    rt.block_on(async {
        match action {
            VmAction::Create {
                project,
                zone,
                name,
                label,
                profile,
                provisioning,
                fallback,
                jit_config_file,
            } => {
                let jit_config = std::fs::read_to_string(&jit_config_file)
                    .with_context(|| format!("cannot read {}", jit_config_file.display()))?
                    .trim()
                    .to_owned();
                vm::create(
                    &VmSpec {
                        profile,
                        project,
                        zone,
                        name,
                        label,
                        provisioning: provisioning.unwrap_or(profile.provisioning),
                        jit_config,
                    },
                    fallback,
                )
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
    fn create_defaults_to_the_bench_profile_and_takes_ci() {
        let p = |args: &[&str]| {
            let mut v = vec![
                "x",
                "cloud",
                "vm",
                "create",
                "--project",
                "p",
                "--zone",
                "z",
                "--name",
                "n",
                "--label",
                "l",
                "--jit-config-file",
                "f",
            ];
            v.extend_from_slice(args);
            Cli::try_parse_from(v)
        };
        let name = |c: Cli| {
            let Command::Cloud {
                action:
                    Action::Vm {
                        action: VmAction::Create { profile, .. },
                    },
            } = c.command
            else {
                panic!("not create")
            };
            profile.name
        };
        assert_eq!(name(p(&[]).unwrap()), "bench");
        assert_eq!(name(p(&["--profile", "ci"]).unwrap()), "ci");
        assert!(p(&["--profile", "fast"]).is_err());
    }

    #[test]
    fn image_create_takes_a_profile_and_a_vm() {
        let c = Cli::try_parse_from([
            "x",
            "cloud",
            "image",
            "create",
            "--project",
            "p",
            "--zone",
            "z",
            "--profile",
            "ci",
            "--from",
            "sc-ci-1",
        ])
        .unwrap();
        let Command::Cloud {
            action:
                Action::Image {
                    action: ImageAction::Create { profile, from, .. },
                },
        } = c.command
        else {
            panic!("not image create")
        };
        assert_eq!((profile.name, from.as_str()), ("ci", "sc-ci-1"));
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
