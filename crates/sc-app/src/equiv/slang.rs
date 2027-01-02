//! The equivalence run of the slang worker: slang's own AST JSON of a recorded request bundle.
//!
//! The worker is the one the synthesis frontend runs, started through `craft_worker::run` on the
//! exact bytes of the `bundle.json` of the checked frontend run, so both read the design with
//! the same settings. The `fc-equiv` crates receive only the JSON bytes and the hash of the
//! bundle; they never read our exchange.

use craft_api::diag::Diagnostic;
use craft_frontend::slang::ast_json;
use craft_worker::WorkerEnv;

/// The AST JSON of one bundle and the hash of the bundle that produced it.
#[derive(Clone, Debug, PartialEq)]
pub struct SlangAst {
    /// The bytes that slang's AST serializer wrote.
    pub json: Vec<u8>,
    /// `blake3:<hex>` of the bundle bytes the worker was given.
    pub bundle_hash: String,
    /// The note of the file sandbox (`RTL0436`) when the worker ran under seccomp, else empty.
    pub notes: Vec<Diagnostic>,
}

/// `blake3:<hex>` of the bytes of a bundle.
#[must_use]
pub fn bundle_hash(bundle: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(bundle).to_hex())
}

/// Runs the worker in its `--ast-json` mode on `bundle`, the exact bytes of the recorded
/// `bundle.json`. The bytes are not parsed or rewritten here.
///
/// # Errors
///
/// The diagnostic of the runner or of a failed worker, as [`craft_frontend::slang::ast_json`].
pub fn run(env: &WorkerEnv<'_>, bundle: &[u8]) -> Result<SlangAst, Diagnostic> {
    let done = ast_json(env, bundle)?;
    Ok(SlangAst {
        json: done.json,
        bundle_hash: bundle_hash(bundle),
        notes: done.diags,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    use craft_kernel::Job;
    use craft_worker::{Limits, Workers};

    /// A worker that copies `bundle.json` to the file named by `--ast-json`, so a test sees the
    /// bytes the worker got. It checks the arguments the runner passes. The worker runs with a
    /// cleared environment, so the script carries the PATH of the test.
    fn script() -> String {
        let path = std::env::var("PATH").unwrap_or_default();
        format!(
            "#!/bin/sh\n\
            export PATH='{path}'\n\
            [ \"$1\" = --request ] && [ \"$2\" = bundle.json ] && [ \"$3\" = --ast-json ] || exit 2\n\
            [ \"$5 $6\" = \"--sandbox-report sandbox.txt\" ] || exit 2\n\
            cp bundle.json \"$4\"\n\
            echo landlock > sandbox.txt\n"
        )
    }

    fn workers(dir: &Path) -> Workers {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("fake-slang.sh");
        std::fs::write(&bin, script()).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let digest = blake3::hash(&std::fs::read(&bin).unwrap())
            .to_hex()
            .to_string();
        let manifest = dir.join("workers.json");
        let text = serde_json::json!({
            "format": 1,
            "workers": {"slang": {"path": bin, "version": "fake", "blake3": digest}}
        })
        .to_string();
        std::fs::write(&manifest, text).unwrap();
        Workers::from_manifest(&manifest).unwrap()
    }

    fn run_on(bundle: &[u8]) -> SlangAst {
        let dir = tempfile::tempdir().unwrap();
        let w = workers(dir.path());
        let scratch = dir.path().join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        let job = Job::default();
        let env = WorkerEnv {
            workers: &w,
            job: &job,
            scratch: &scratch,
            limits: Limits {
                hang_guard: Duration::from_secs(20),
            },
        };
        run(&env, bundle).unwrap()
    }

    /// Bytes that no canonical writer would produce: a pretty-printed, unordered object with a
    /// trailing newline. The fake worker copies what it finds in `bundle.json`.
    const ODD: &[u8] = b"{\n  \"z\": 1,\n  \"a\": [ 2 ]\n}\n";

    #[test]
    fn recorded_bundle_bytes_are_run_unchanged() {
        let ast = run_on(ODD);
        assert_eq!(ast.json, ODD);
    }

    #[test]
    fn bundle_hash_returned() {
        let ast = run_on(ODD);
        assert_eq!(ast.bundle_hash, bundle_hash(ODD));
        assert_eq!(
            ast.bundle_hash,
            format!("blake3:{}", blake3::hash(ODD).to_hex())
        );
        // One changed byte is another hash.
        assert_ne!(ast.bundle_hash, run_on(b"{}").bundle_hash);
    }
}
