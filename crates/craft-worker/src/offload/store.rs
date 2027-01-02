//! The content-addressed store of the far side: `<root>/cas/<blake3 hex>`.
//!
//! A file is sent only when the store lacks it. It is written under a temporary name, checked
//! against its hash on the far side and then renamed, so a name in the store always holds the
//! content of its hash (an engine writes its outputs the same way).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_api::diag::Diagnostic;

use crate::codes;
use crate::offload::job::Hash;
use crate::offload::transport::Transport;

/// The store of a host.
#[derive(Clone, Debug)]
pub struct Store {
    dir: String,
}

/// What [`Store::ensure`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Staged {
    /// The hashes that were sent, in the order given.
    pub sent: Vec<String>,
    /// The hashes the store already had.
    pub present: Vec<String>,
    /// The bytes sent.
    pub bytes_sent: u64,
}

/// The script that lists which of the hashes `$2...` are in the store `$1` (and makes the
/// store when it is missing): `sh -c LIST sh <dir> <hash>...`.
const LIST: &str = r#"d=$1; shift; mkdir -p "$d" && cd "$d" || exit 1; for h in "$@"; do if [ -f "$h" ]; then echo "$h"; fi; done"#;

/// A token for temporary names and job folders that no other process makes, on this host or
/// another one that shares the store: 16 hex digits of the blake3 hash of the host name, the
/// process id, the time in nanoseconds and a counter of this process.
#[allow(
    clippy::disallowed_methods,
    reason = "the time only makes the token unique, it is no result"
)]
pub(crate) fn nonce() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let mut h = blake3::Hasher::new();
    h.update(host.as_bytes());
    h.update(&std::process::id().to_le_bytes());
    h.update(&nanos.to_le_bytes());
    h.update(&NEXT.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    h.finalize().to_hex()[..16].to_owned()
}

/// The blake3 hash and the size of a file, read in blocks of 1 MiB
/// (`craft_core::digest::blake3_file`).
///
/// # Errors
///
/// The error of the operating system when the file cannot be read.
pub fn hash_file(path: &Path) -> std::io::Result<(Hash, u64)> {
    craft_core::digest::blake3_file(path).map(|(h, n)| (Hash::from_bytes(h), n))
}

impl Store {
    /// The store under the remote root `root`.
    #[must_use]
    pub fn new(root: &str) -> Store {
        Store {
            dir: format!("{}/cas", root.trim_end_matches('/')),
        }
    }

    /// The directory of the store on the far side.
    #[must_use]
    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// The path of the object `h` on the far side.
    #[must_use]
    pub fn path(&self, h: &Hash) -> String {
        format!("{}/{}", self.dir, h.to_hex())
    }

    /// Makes sure the store holds every file of `files` (hash, local path) and every object of
    /// `required`: one listing on the far side, then each missing file is sent, checked there and
    /// renamed into place. Nothing is sent for `required`.
    ///
    /// # Errors
    ///
    /// `WRK0222` when an object of `required` is missing, `WRK0207` when a copy does not match
    /// its hash (the copy is removed), and the errors of the transport.
    pub fn ensure(
        &self,
        t: &dyn Transport,
        files: &[(Hash, &Path)],
        required: &[Hash],
    ) -> Result<Staged, Diagnostic> {
        let mut seen = BTreeSet::new();
        let unique: Vec<(String, &Hash, &Path)> = files
            .iter()
            .filter(|(h, _)| seen.insert(*h.as_bytes()))
            .map(|(h, p)| (h.to_hex().to_string(), h, *p))
            .collect();
        let req_hex: Vec<String> = required
            .iter()
            .filter(|h| seen.insert(*h.as_bytes()))
            .map(|h| h.to_hex().to_string())
            .collect();
        let mut argv: Vec<&str> = vec!["sh", "-c", LIST, "sh", self.dir.as_str()];
        argv.extend(unique.iter().map(|(hex, _, _)| hex.as_str()));
        argv.extend(req_hex.iter().map(String::as_str));
        let out = t.exec(&argv)?;
        if !out.success() || out.truncated {
            return Err(Diagnostic::new(
                codes::OFFLOAD_TRANSPORT,
                format!(
                    "listing the store {} on {} failed: {}",
                    self.dir,
                    t.describe(),
                    out.stderr_tail().trim()
                ),
            ));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let have: BTreeSet<&str> = text.lines().map(str::trim).collect();
        let mut staged = Staged::default();
        for hex in &req_hex {
            if !have.contains(hex.as_str()) {
                return Err(Diagnostic::new(
                    codes::OFFLOAD_NOT_IN_STORE,
                    format!(
                        "the store {} on {} has no object {hex}; it was there when the request was prepared",
                        self.dir,
                        t.describe()
                    ),
                ));
            }
            staged.present.push(hex.clone());
        }
        for (hex, h, local) in &unique {
            if have.contains(hex.as_str()) {
                staged.present.push(hex.clone());
                continue;
            }
            let bytes = std::fs::metadata(local)
                .map_err(|e| {
                    Diagnostic::new(
                        codes::OFFLOAD_BAD_REQUEST,
                        format!("input {}: {e}", local.display()),
                    )
                })?
                .len();
            let tmp = format!("{}/.tmp-{hex}-{}", self.dir, nonce());
            t.put(local, &tmp)?;
            // The local file is hashed again after the copy: a file that changed after it was
            // hashed would otherwise go into the store under the old hash.
            let same_local = hash_file(local).is_ok_and(|(g, n)| g == **h && n == bytes);
            if !same_local || !t.verify(local, &tmp, h)? {
                let _ = t.exec(&["rm", "-f", "--", &tmp]);
                return Err(Diagnostic::new(
                    codes::OFFLOAD_STAGING_MISMATCH,
                    format!(
                        "the copy of {} on {} does not match blake3 {hex}{}; it was removed",
                        local.display(),
                        t.describe(),
                        if same_local {
                            ""
                        } else {
                            " (the local file changed after it was hashed)"
                        }
                    ),
                ));
            }
            let final_path = format!("{}/{hex}", self.dir);
            let mv = t.exec(&["mv", "-f", "--", &tmp, &final_path])?;
            if !mv.success() {
                return Err(Diagnostic::new(
                    codes::OFFLOAD_TRANSPORT,
                    format!(
                        "renaming {tmp} into the store failed: {}",
                        mv.stderr_tail().trim()
                    ),
                ));
            }
            staged.sent.push(hex.clone());
            staged.bytes_sent += bytes;
        }
        Ok(staged)
    }
}

#[cfg(test)]
mod tests {
    use super::nonce;

    #[test]
    fn tokens_differ_and_are_16_hex_digits() {
        let a: Vec<String> = (0..1000).map(|_| nonce()).collect();
        let mut b = a.clone();
        b.sort_unstable();
        b.dedup();
        assert_eq!(b.len(), a.len());
        assert!(
            a.iter()
                .all(|t| t.len() == 16 && t.bytes().all(|c| c.is_ascii_hexdigit()))
        );
    }
}
