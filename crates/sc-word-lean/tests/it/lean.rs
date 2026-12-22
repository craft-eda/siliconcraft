//! Running the Lean of the dev shell on the `ScWord` package.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::manifest_dir;

/// A copy of the Lake package `ScWord`, built in a temporary folder so that parallel tests
/// share no `.lake` folder and the source tree stays clean.
pub(crate) struct Package {
    dir: tempfile::TempDir,
}

impl Package {
    /// Copies the package and builds it with `lake build`. `mutate` changes `ScWord/Ops.lean`
    /// first (the mutation check of the differential test).
    pub(crate) fn build(mutate: impl Fn(&str) -> String) -> Package {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let src = Path::new(manifest_dir()).join("lean");
        for rel in [
            "lakefile.toml",
            "lean-toolchain",
            "ScWord.lean",
            "ScWord/Attr.lean",
            "ScWord/Ops.lean",
        ] {
            let to = dir.path().join(rel);
            if let Some(p) = to.parent() {
                std::fs::create_dir_all(p).unwrap_or_else(|e| panic!("mkdir: {e}"));
            }
            let text = std::fs::read_to_string(src.join(rel))
                .unwrap_or_else(|e| panic!("read {rel}: {e}"));
            let text = if rel == "ScWord/Ops.lean" {
                mutate(&text)
            } else {
                text
            };
            std::fs::write(&to, text).unwrap_or_else(|e| panic!("write {rel}: {e}"));
        }
        let pkg = Package { dir };
        let out = Command::new("lake")
            .arg("build")
            .current_dir(pkg.path())
            .output()
            .unwrap_or_else(|e| panic!("cannot run lake (use `nix develop`): {e}"));
        assert!(
            out.status.success(),
            "lake build failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        pkg
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.dir.path().to_path_buf()
    }

    /// Writes `text` as a file next to the package and returns the path.
    pub(crate) fn file(&self, name: &str, text: &str) -> PathBuf {
        let p = self.path().join(name);
        std::fs::write(&p, text).unwrap_or_else(|e| panic!("write {name}: {e}"));
        p
    }

    /// `lake env lean <args>` in the package; the output on success or the messages.
    pub(crate) fn lean(&self, args: &[&std::ffi::OsStr]) -> Result<String, String> {
        let out = Command::new("lake")
            .arg("env")
            .arg("lean")
            .args(args)
            .current_dir(self.path())
            .output()
            .unwrap_or_else(|e| panic!("cannot run lake (use `nix develop`): {e}"));
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if out.status.success() {
            Ok(text)
        } else {
            Err(text)
        }
    }
}
