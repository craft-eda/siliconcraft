//! What the commands that copy files to an object store share: the zstd compression of a file,
//! the SHA-256 of a file and the S3 access and the `rclone` process (`bench upload`, `bench rows`, `bench results`).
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

/// The S3 access of the benchmark buckets (Cloudflare R2), read from the environment:
/// `R2_ACCOUNT_ID` (the endpoint is `https://<id>.r2.cloudflarestorage.com`; `R2_ENDPOINT`
/// replaces the whole endpoint, for a local S3 server), `R2_ACCESS_KEY_ID` and
/// `R2_SECRET_ACCESS_KEY`. The values reach `rclone` through its environment, never through its
/// arguments, so no message of ours names the account.
#[derive(Clone)]
pub(crate) struct R2 {
    endpoint: String,
    key_id: String,
    secret_key: String,
}

impl R2 {
    /// The access from the environment.
    ///
    /// # Errors
    /// A variable that is not set; the message names it.
    pub(crate) fn from_env() -> Result<R2> {
        R2::from_vars(&|name| std::env::var(name).ok())
    }

    /// The access from the variables `get` gives (the environment, or a table in a test).
    ///
    /// # Errors
    /// A variable that is not set or empty; the message names it.
    pub(crate) fn from_vars(get: &dyn Fn(&str) -> Option<String>) -> Result<R2> {
        let need = |name: &str| match get(name) {
            Some(v) if !v.is_empty() => Ok(v),
            _ => bail!("{name} is not set"),
        };
        let endpoint = match get("R2_ENDPOINT") {
            Some(v) if !v.is_empty() => v,
            _ => format!(
                "https://{}.r2.cloudflarestorage.com",
                need("R2_ACCOUNT_ID")?
            ),
        };
        Ok(R2 {
            endpoint,
            key_id: need("R2_ACCESS_KEY_ID")?,
            secret_key: need("R2_SECRET_ACCESS_KEY")?,
        })
    }

    /// The access for a command with `--optional`: without the variables (a fork, a run with no
    /// secrets) that flag turns the failure into a notice line and `None`; the step goes on and
    /// copies nothing. Without the flag a missing variable is the error.
    ///
    /// # Errors
    /// A missing variable and no `optional`.
    pub(crate) fn or_notice(
        what: &str,
        optional: bool,
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Option<R2>> {
        match R2::from_vars(get) {
            Ok(r) => Ok(Some(r)),
            Err(e) if optional => {
                println!("::notice::{what}: nothing is copied to the bucket, {e:#}.");
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// Runs `rclone` with the arguments. The remote of an argument is `:s3:<bucket>/<key>`: the
    /// provider, endpoint, region and credentials are the `RCLONE_S3_*` variables.
    ///
    /// # Errors
    /// `rclone` is missing, or it exits with a failure; the message holds the exit status only.
    pub(crate) fn rclone(&self, args: &[String]) -> Result<()> {
        let status = self
            .command(args)
            .status()
            .context("cannot run rclone (it comes from `nix develop .#nightly`)")?;
        if !status.success() {
            bail!("rclone failed: {status}");
        }
        Ok(())
    }

    /// Runs `rclone` with the arguments and returns what it printed. A failure holds the exit
    /// status only.
    ///
    /// # Errors
    /// `rclone` is missing, or it exits with a failure.
    pub(crate) fn rclone_output(&self, args: &[String]) -> Result<String> {
        let out = self
            .command(args)
            .stderr(std::process::Stdio::inherit())
            .output()
            .context("cannot run rclone (it comes from `nix develop .#nightly`)")?;
        if !out.status.success() {
            bail!("rclone failed: {}", out.status);
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn command(&self, args: &[String]) -> Command {
        let mut c = Command::new("rclone");
        c.args(args)
            .env("RCLONE_S3_PROVIDER", "Cloudflare")
            .env("RCLONE_S3_ENDPOINT", &self.endpoint)
            .env("RCLONE_S3_REGION", "auto")
            .env("RCLONE_S3_NO_CHECK_BUCKET", "true")
            .env("RCLONE_S3_ACCESS_KEY_ID", &self.key_id)
            .env("RCLONE_S3_SECRET_ACCESS_KEY", &self.secret_key);
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars<'a>(set: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |n| {
            set.iter()
                .find(|(k, _)| *k == n)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    const ALL: [(&str, &str); 3] = [
        ("R2_ACCOUNT_ID", "acct"),
        ("R2_ACCESS_KEY_ID", "key"),
        ("R2_SECRET_ACCESS_KEY", "secret"),
    ];

    #[test]
    fn the_endpoint_comes_from_the_account_or_the_override() {
        let r = R2::from_vars(&vars(&ALL)).unwrap();
        assert_eq!(r.endpoint, "https://acct.r2.cloudflarestorage.com");
        let mut with = ALL.to_vec();
        with.push(("R2_ENDPOINT", "http://127.0.0.1:1"));
        assert_eq!(
            R2::from_vars(&vars(&with)).unwrap().endpoint,
            "http://127.0.0.1:1"
        );
    }

    #[test]
    fn a_missing_variable_is_named_and_optional_turns_it_into_a_notice() {
        for (missing, (name, _)) in ALL.iter().enumerate() {
            let some: Vec<(&str, &str)> = ALL
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != missing)
                .map(|(_, p)| *p)
                .collect();
            let err = R2::or_notice("The rows", false, &vars(&some))
                .err()
                .unwrap();
            assert_eq!(format!("{err:#}"), format!("{name} is not set"));
            // With the flag: no error and no access.
            assert!(
                R2::or_notice("The rows", true, &vars(&some))
                    .unwrap()
                    .is_none()
            );
        }
        // An empty value is a missing one.
        let empty = [
            ("R2_ACCOUNT_ID", ""),
            ("R2_ACCESS_KEY_ID", "k"),
            ("R2_SECRET_ACCESS_KEY", "s"),
        ];
        assert!(R2::from_vars(&vars(&empty)).is_err());
        assert!(R2::or_notice("x", false, &vars(&ALL)).unwrap().is_some());
    }
}
