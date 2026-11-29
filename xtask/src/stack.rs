//! The commands that need the platform crates run in the package `xtask-stack`, built on demand
//! so that `cargo xtask ci` and the other driver commands start without building the stack. The
//! cloud commands run the same way in the package `xtask-cloud`.

use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The package of the cloud commands.
pub const CLOUD: &str = "xtask-cloud";

/// The package of the other forwarded commands.
const STACK: &str = "xtask-stack";

/// The `cargo` command that runs `package` with `args`. It uses the profile `cargo xtask`
/// uses (the default one) and the build id variables of [`crate::cmd`].
fn command(package: &str, args: &[OsString]) -> Command {
    let mut c = Command::new("cargo");
    c.args(["run", "--quiet", "--package", package, "--"]);
    c.args(args);
    c.envs(crate::cmd::build_env().iter().map(|(k, v)| (k, v)));
    c
}

/// While a run is recorded, builds the package first, so the compiled crates are counted and the
/// run that follows is only the run. The build is the one `cargo run` would do.
fn build_for_record(package: &str) {
    if crate::citimes::active() {
        // A failure shows again in the run that follows.
        let _ = crate::cmd::run("cargo", &["build", "--package", package]);
    }
}

/// Runs `xtask-stack <name> <args…>`, streaming its output, and fails on a non-zero exit.
///
/// # Errors
/// The command cannot start or exits with a non-zero code.
pub fn run(name: &str, args: &[&str]) -> Result<()> {
    let mut all = vec![OsString::from(name)];
    all.extend(args.iter().map(OsString::from));
    crate::claim::claim_own(&crate::workspace_root())?;
    eprintln!("$ cargo xtask {name} {}", args.join(" "));
    build_for_record(STACK);
    let label = format!("cargo xtask {name} {}", args.join(" "));
    let status = crate::citimes::exec_named(
        &label,
        crate::citimes::Kind::Mixed,
        &mut command(STACK, &all),
    )
    .context("cannot start `cargo`")?;
    if !status.success() {
        bail!("`cargo xtask {name}` failed with {status}");
    }
    Ok(())
}

/// Runs `xtask-stack <name> <args…>` for the command line of the driver. A failure ends the
/// process with the exit code of the command, so the caller sees that code.
///
/// # Errors
/// The command cannot start.
pub fn forward(name: &str, args: &[OsString]) -> Result<()> {
    forward_to(STACK, name, args)
}

/// Like [`forward`], to the package `package`.
///
/// # Errors
/// The command cannot start.
pub fn forward_to(package: &str, name: &str, args: &[OsString]) -> Result<()> {
    let mut all = vec![OsString::from(name)];
    all.extend(args.iter().cloned());
    crate::claim::claim_own(&crate::workspace_root())?;
    build_for_record(package);
    let label = format!("cargo xtask {name}");
    let status = crate::citimes::exec_named(
        &label,
        crate::citimes::Kind::Mixed,
        &mut command(package, &all),
    )
    .context("cannot start `cargo`")?;
    if status.success() {
        return Ok(());
    }
    crate::citimes::end_child();
    let code = status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(1);
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_runs_the_stack_package_with_the_arguments() {
        let c = command(STACK, &[OsString::from("bench"), OsString::from("--help")]);
        let args: Vec<_> = c
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "run",
                "--quiet",
                "--package",
                "xtask-stack",
                "--",
                "bench",
                "--help"
            ]
        );
    }

    #[test]
    fn the_cloud_commands_run_the_cloud_package() {
        let c = command(CLOUD, &[OsString::from("cloud"), OsString::from("vm")]);
        let args: Vec<_> = c
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "run",
                "--quiet",
                "--package",
                "xtask-cloud",
                "--",
                "cloud",
                "vm"
            ]
        );
    }
}
