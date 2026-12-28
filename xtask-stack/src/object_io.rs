//! What the commands that copy files to an object store share: the zstd compression of a file,
//! the SHA-256 of a file and the `rclone` process (`bench upload`, `bench rows`, `bench results`).
//!
//! The compression is the `zstd` crate (the version of `sc-tiles`), streamed: memory is the
//! buffers of the codec, whatever the size of the file. The copy is done by `rclone` (from
//! `nix develop .#nightly`), which takes its credentials from the environment, never from the
//! arguments.

use std::fmt::Write as _;
use std::io::{BufReader, BufWriter, Read as _};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

/// The zstd level: the default of the library, about 3 to 4 times smaller on a log at a speed
/// far above the disk.
pub(crate) const ZSTD_LEVEL: i32 = 3;

/// Writes `abs` compressed with zstd to `out`, streamed: memory is the buffers of the codec,
/// whatever the size of the file. The folder of `out` is made when it is missing.
pub(crate) fn compress(abs: &Path, out: &Path) -> Result<()> {
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("cannot make the folder {}", dir.display()))?;
    }
    let src = std::fs::File::open(abs).with_context(|| format!("cannot open {}", abs.display()))?;
    let dst =
        std::fs::File::create(out).with_context(|| format!("cannot write {}", out.display()))?;
    let mut w = BufWriter::new(dst);
    zstd::stream::copy_encode(BufReader::new(src), &mut w, ZSTD_LEVEL)
        .with_context(|| format!("cannot compress {}", abs.display()))?;
    w.into_inner()
        .map_err(|e| anyhow::anyhow!("cannot write {}: {e}", out.display()))?
        .sync_all()
        .with_context(|| format!("cannot write {}", out.display()))?;
    Ok(())
}

/// The lower-case hex of bytes.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The SHA-256 of a file as 64 hex digits, streamed.
pub(crate) fn sha256_file(path: &Path) -> Result<String> {
    let mut f =
        std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f
            .read(&mut buf)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// Runs `rclone` with the arguments and the S3 credentials in its environment.
pub(crate) fn rclone(
    args: &[String],
    key_id: &str,
    secret_key: &str,
    proxy: Option<&str>,
) -> Result<()> {
    let mut cmd = Command::new("rclone");
    cmd.args(args)
        .env("RCLONE_S3_ACCESS_KEY_ID", key_id)
        .env("RCLONE_S3_SECRET_ACCESS_KEY", secret_key);
    if let Some(p) = proxy {
        cmd.env("HTTP_PROXY", p).env("HTTPS_PROXY", p);
    }
    let status = cmd
        .status()
        .context("cannot run rclone (it comes from `nix develop .#nightly`)")?;
    if !status.success() {
        bail!("rclone failed: {status}");
    }
    Ok(())
}

/// The value of an environment variable that must be set and not empty.
pub(crate) fn credential(name: &str) -> Result<String> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => Ok(v),
        _ => bail!("{name} is not set"),
    }
}
