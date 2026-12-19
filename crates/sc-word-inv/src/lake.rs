//! Running Lean on a file with the library `ScWord`.
//!
//! The library is copied from its source folder (`crates/sc-word-lean/lean`) to a build folder
//! and built there with `lake`, so the source tree stays clean and runs in parallel share
//! nothing. `lake` and `lean` come from the dev shell.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use sc_api::diag::Diagnostic;

use crate::codes::WIV0005;

/// A built copy of `ScWord`.
#[derive(Clone, Debug)]
pub struct Package {
    dir: PathBuf,
}

/// The result of checking one file.
#[derive(Clone, Debug)]
pub struct Check {
    /// Lean accepted the file (no error).
    pub accepted: bool,
    /// What `lean` printed.
    pub output: String,
    /// The wall time of the run.
    pub wall: Duration,
}

fn fail(why: String) -> Vec<Diagnostic> {
    vec![Diagnostic::new(WIV0005, why)]
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    let mut entries: Vec<_> = std::fs::read_dir(from)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let name = e.file_name();
        if name == ".lake" {
            continue;
        }
        let (src, dst) = (e.path(), to.join(&name));
        if e.file_type()?.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

impl Package {
    /// Copies the package in `src` to `dest` (replacing what is there) and builds it.
    ///
    /// # Errors
    ///
    /// `WIV0005` when the copy fails, `lake` does not start or the build fails.
    pub fn build(src: &Path, dest: &Path) -> Result<Package, Vec<Diagnostic>> {
        copy_tree(src, dest).map_err(|e| fail(format!("cannot copy {}: {e}", src.display())))?;
        let out = Command::new("lake")
            .arg("build")
            .current_dir(dest)
            .output()
            .map_err(|e| fail(format!("cannot run lake (use `nix develop`): {e}")))?;
        if !out.status.success() {
            return Err(fail(format!(
                "lake build failed:\n{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        Ok(Package {
            dir: dest.to_path_buf(),
        })
    }

    /// Runs `lean` on `file` in the environment of the package.
    ///
    /// # Errors
    ///
    /// `WIV0005` when `lake` does not start. A file that Lean rejects is a result.
    pub fn check(&self, file: &Path) -> Result<Check, Vec<Diagnostic>> {
        #[allow(
            clippy::disallowed_methods,
            reason = "the time of a tool process is reported, it is never a result"
        )]
        let t = Instant::now();
        let out = Command::new("lake")
            .args(["env", "lean"])
            .arg(file)
            .current_dir(&self.dir)
            .output()
            .map_err(|e| fail(format!("cannot run lake (use `nix develop`): {e}")))?;
        Ok(Check {
            accepted: out.status.success(),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
            wall: t.elapsed(),
        })
    }
}
