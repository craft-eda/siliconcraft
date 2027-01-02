//! The equivalence `Runner`: the pinned tools of the manifest. The pin check is the blake3 digest of
//! `craft_worker::pin`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use craft_worker::digest_file;
use fc_equiv::codes::EQV0008;
use fc_equiv::runner::{Runner, Tool, ToolIdentity};
use serde::Deserialize;

/// The variable that names the tool manifest.
pub const TOOLS_VAR: &str = "SC_EQUIV_TOOLS";

#[derive(Deserialize)]
struct Manifest {
    format: u64,
    tools: BTreeMap<String, Entry>,
}

/// Extra fields of an entry (the versions of the tools behind `certifaiger`) are ignored.
#[derive(Deserialize)]
struct Entry {
    path: PathBuf,
    version: String,
    blake3: String,
}

/// The name of a tool in the manifest. A new `Tool` does not compile until it is mapped.
fn manifest_name(tool: Tool) -> &'static str {
    match tool {
        Tool::Certifaiger => "certifaiger",
    }
}

/// The file name of `p`: messages name files this way, never by absolute path.
fn base(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| "?".to_owned(), |n| n.to_string_lossy().into_owned())
}

fn unavailable(msg: String) -> Diagnostic {
    Diagnostic::new(EQV0008, msg)
}

/// Finds the pinned tools of the tool manifest.
#[derive(Debug)]
pub struct ProcessRunner {
    tools: BTreeMap<String, ToolIdentity>,
}

impl ProcessRunner {
    /// Loads the manifest named by `SC_EQUIV_TOOLS` and checks the digest of every tool.
    ///
    /// # Errors
    ///
    /// `EQV0008` when the variable is not set, or as for [`ProcessRunner::from_manifest`].
    pub fn from_env() -> Result<Self, Diagnostic> {
        let path = std::env::var_os(TOOLS_VAR).ok_or_else(|| {
            unavailable(format!(
                "no tool manifest: set {TOOLS_VAR} to an equiv-tools.json"
            ))
        })?;
        Self::from_manifest(Path::new(&path))
    }

    /// Loads a tool manifest (`{"format":1,"tools":{name:{path,version,blake3,..}}}`) and
    /// checks the blake3 digest of every tool binary.
    ///
    /// # Errors
    ///
    /// `EQV0008` when the file cannot be read or parsed, its format is not 1, a path is
    /// relative, a binary cannot be read or a digest differs from the pinned one.
    pub fn from_manifest(path: &Path) -> Result<Self, Diagnostic> {
        let bad = |why: String| unavailable(format!("tool manifest {}: {why}", base(path)));
        let text = std::fs::read_to_string(path).map_err(|e| bad(format!("cannot read: {e}")))?;
        let m: Manifest = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
        if m.format != 1 {
            return Err(bad(format!(
                "format {} is not supported, expected 1",
                m.format
            )));
        }
        let mut tools = BTreeMap::new();
        for (name, e) in m.tools {
            if !e.path.is_absolute() {
                return Err(bad(format!("path of `{name}` is not absolute")));
            }
            let digest = digest_file(&e.path).map_err(|err| {
                unavailable(format!(
                    "tool `{name}` cannot be read (binary {}): {err}",
                    base(&e.path)
                ))
            })?;
            if digest != e.blake3 {
                return Err(unavailable(format!(
                    "tool `{name}` (binary {}) does not match its pinned blake3 digest",
                    base(&e.path)
                )));
            }
            tools.insert(
                name,
                ToolIdentity {
                    path: e.path,
                    version: e.version,
                    blake3: e.blake3,
                },
            );
        }
        Ok(Self { tools })
    }
}

impl Runner for ProcessRunner {
    fn identify(&self, tool: Tool) -> Result<ToolIdentity, Diagnostic> {
        let name = manifest_name(tool);
        self.tools.get(name).cloned().ok_or_else(|| {
            unavailable(format!(
                "tool `{name}` is not listed in the tool manifest {TOOLS_VAR}"
            ))
        })
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    /// A manifest in `dir` with the tool `certifaiger` being the file `check` with `body`.
    fn setup(dir: &Path, body: &str) -> PathBuf {
        let script = dir.join("check");
        std::fs::write(&script, body).unwrap();
        let digest = digest_file(&script).unwrap();
        let manifest = dir.join("equiv-tools.json");
        let json = serde_json::json!({
            "format": 1,
            "tools": { "certifaiger": {
                "path": script, "version": "9.9", "blake3": digest, "extra": "ignored" } }
        });
        std::fs::write(&manifest, json.to_string()).unwrap();
        manifest
    }

    fn load(manifest: &Path) -> Result<ProcessRunner, Diagnostic> {
        ProcessRunner::from_manifest(manifest)
    }

    #[test]
    fn missing_manifest_is_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let e = load(&d.path().join("none.json")).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert!(
            e.message
                .starts_with("tool manifest none.json: cannot read")
        );
    }

    // The only test that touches the process environment.
    #[test]
    fn unset_variable_is_eqv0008() {
        if std::env::var_os(TOOLS_VAR).is_some() {
            // Under `nix develop .#synth` the variable is set: the test is about the
            // unset case, so run the check on a child that has it removed.
            let exe = std::env::current_exe().unwrap();
            let out = std::process::Command::new(exe)
                .args(["--exact", "equiv::runner::tests::unset_variable_is_eqv0008"])
                .env_remove(TOOLS_VAR)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success(), "{text}");
            // The child must have run this test, and only it.
            assert!(text.contains("1 passed"), "{text}");
            return;
        }
        let e = ProcessRunner::from_env().unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert_eq!(
            e.message,
            "no tool manifest: set SC_EQUIV_TOOLS to an equiv-tools.json"
        );
    }

    #[test]
    fn hash_mismatch_is_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let m = setup(d.path(), "exit 0");
        let mut s = std::fs::read_to_string(d.path().join("check")).unwrap();
        s.push_str("# changed\n");
        std::fs::write(d.path().join("check"), s).unwrap();
        let e = load(&m).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert_eq!(
            e.message,
            "tool `certifaiger` (binary check) does not match its pinned blake3 digest"
        );
    }

    #[test]
    fn identify_reports_the_pin_and_unlisted_tools_are_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let r = load(&setup(d.path(), "exit 0")).unwrap();
        let id = r.identify(Tool::Certifaiger).unwrap();
        assert_eq!(id.version, "9.9");
        assert_eq!(id.blake3, digest_file(&id.path).unwrap());
        let empty = d.path().join("empty.json");
        std::fs::write(&empty, r#"{"format":1,"tools":{}}"#).unwrap();
        let e = load(&empty)
            .unwrap()
            .identify(Tool::Certifaiger)
            .unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert_eq!(
            e.message,
            "tool `certifaiger` is not listed in the tool manifest SC_EQUIV_TOOLS"
        );
    }
}
