//! The store of result files: objects `results/<sha256>.json.zst`, the zstd text of a file
//! named by the SHA-256 of the uncompressed text, so an object never changes.
//!
//! Read side: [`Store::object`] gives the text of an entry's object from the cache
//! (`<user cache folder>/siliconcraft/bench-results/`, shared by all worktrees), or fetches it
//! first, from a folder or over HTTPS with `curl` (the dev shell has it, `xtask` runs it to
//! fetch the example kit too; no HTTP crate is added). A download goes to a temporary file of
//! the cache folder and is renamed when its checksum is right, so two builds that fetch at once
//! do not see a half file. The checksum is checked on every read of the cache too; a cache file
//! that fails is removed and fetched again.
//!
//! Write side: [`push`] compresses a file and puts it in a folder or, with `rclone`, in a bucket;
//! an object that exists is not written again. [`verify`] reads an object back from the store and
//! checks it against its entry.
//!
//! The size of an entry is a limit for the read of the decompressed text, never a size to
//! allocate.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use super::{Entry, is_sha256};
use crate::object_io;

/// The environment variable that replaces the address of the configuration file.
pub(crate) const ADDRESS_ENV: &str = "SC_RESULT_STORE";

/// The environment variable that replaces the cache folder.
pub(crate) const CACHE_ENV: &str = "SC_RESULT_CACHE";

/// The key prefix of the objects.
const OBJECTS: &str = "results";

/// The suffix of an object.
const OBJECT_SUFFIX: &str = ".json.zst";

/// Seconds `curl` may take for one object.
const FETCH_SECONDS: &str = "600";

/// Where the objects are read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Address {
    /// An `https://` base address, without the final slash.
    Url(String),
    /// A folder with a `results/` folder in it.
    Dir(PathBuf),
}

impl Address {
    /// Parses an address: `https://...` (plain `http://` only for the loopback address, for
    /// tests of a local server), or a folder.
    ///
    /// # Errors
    /// An empty address, or `http://` for another host.
    pub(crate) fn parse(s: &str) -> Result<Address> {
        let s = s.trim();
        if s.is_empty() {
            bail!("the address is empty");
        }
        if s.starts_with("https://") {
            return Ok(Address::Url(s.trim_end_matches('/').to_owned()));
        }
        if s.starts_with("http://") {
            let rest = s.trim_start_matches("http://");
            let host = rest.split(['/', ':']).next().unwrap_or_default();
            if host == "127.0.0.1" || host == "localhost" {
                return Ok(Address::Url(s.trim_end_matches('/').to_owned()));
            }
            bail!("`{s}` is plain http; use https");
        }
        Ok(Address::Dir(PathBuf::from(s)))
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Address::Url(u) => f.write_str(u),
            Address::Dir(d) => write!(f, "{}", d.display()),
        }
    }
}

/// The name of the object of a text with this SHA-256.
pub(crate) fn object_name(sha256: &str) -> String {
    format!("{sha256}{OBJECT_SUFFIX}")
}

/// The store: where to read, and the cache.
#[derive(Debug, Clone)]
pub(crate) struct Store {
    pub address: Address,
    pub cache: PathBuf,
}

/// The cache folder: `SC_RESULT_CACHE`, else the user cache folder.
fn default_cache() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os(CACHE_ENV).filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let base = match std::env::var_os("XDG_CACHE_HOME").filter(|p| !p.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(
            std::env::var_os("HOME")
                .context("no HOME for the cache folder; set SC_RESULT_CACHE")?,
        )
        .join(".cache"),
    };
    Ok(base.join("siliconcraft/bench-results"))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    address: String,
}

impl Store {
    /// The store of the workspace at `root`: the address of `SC_RESULT_STORE`, else of
    /// `bench/result-store.toml`.
    ///
    /// # Errors
    /// No address (empty in the file and not set), or an address that does not parse.
    pub(crate) fn from_config(root: &Path) -> Result<Store> {
        Store::from_parts(root, std::env::var(ADDRESS_ENV).ok(), default_cache()?)
    }

    /// [`Store::from_config`] with the value of the environment variable and the cache folder
    /// given.
    pub(crate) fn from_parts(
        root: &Path,
        env_address: Option<String>,
        cache: PathBuf,
    ) -> Result<Store> {
        let text = match env_address {
            Some(v) if !v.trim().is_empty() => v,
            _ => {
                let file = root.join(super::CONFIG);
                let t = std::fs::read_to_string(&file)
                    .with_context(|| format!("cannot read {}", file.display()))?;
                let c: Config = toml::from_str(&t)
                    .with_context(|| format!("{} does not read", file.display()))?;
                if c.address.trim().is_empty() {
                    bail!(
                        "the result store has no address: set `address` in {} or the \
                         variable {ADDRESS_ENV} (an https address or a folder)",
                        super::CONFIG
                    );
                }
                c.address
            }
        };
        Ok(Store {
            address: Address::parse(&text).with_context(|| {
                format!(
                    "the address of the result store ({ADDRESS_ENV} or {})",
                    super::CONFIG
                )
            })?,
            cache,
        })
    }

    /// The path of the object in the cache.
    pub(crate) fn cached(&self, sha256: &str) -> PathBuf {
        self.cache.join(object_name(sha256))
    }

    /// The text of the object of an entry, checked against its checksum and size.
    ///
    /// # Errors
    /// A wrong checksum or size, a missing object, no network, an unreadable cache. Each message
    /// says which, and what to run.
    pub(crate) fn object(&self, e: &Entry) -> Result<String> {
        if !is_sha256(&e.sha256) {
            bail!("the entry has no valid sha256");
        }
        let cached = self.cached(&e.sha256);
        if cached.is_file() {
            match read_checked(&cached, e) {
                Ok(t) => return Ok(t),
                Err(err) => {
                    eprintln!(
                        "note: the cache file {} is not the object ({err:#}); fetching it again",
                        cached.display()
                    );
                    let _ = std::fs::remove_file(&cached);
                }
            }
        }
        self.fetch_text(e)
    }

    /// Fetches the object of an entry into the cache, when it is not there with the right
    /// checksum.
    ///
    /// # Errors
    /// As [`Store::object`].
    pub(crate) fn fetch(&self, e: &Entry) -> Result<()> {
        let cached = self.cached(&e.sha256);
        if cached.is_file() && read_checked(&cached, e).is_ok() {
            return Ok(());
        }
        self.fetch_text(e).map(|_| ())
    }

    /// Downloads the object into a temporary file of the cache folder (a name no other process
    /// or host uses; removed when the download fails), checks it and moves it into place. The
    /// text is the one checked, so a cache file removed by another process meanwhile does not
    /// matter.
    fn fetch_text(&self, e: &Entry) -> Result<String> {
        let cached = self.cached(&e.sha256);
        std::fs::create_dir_all(&self.cache)
            .with_context(|| format!("cannot make the cache folder {}", self.cache.display()))?;
        let tmp = tempfile::Builder::new()
            .prefix(".tmp-")
            .tempfile_in(&self.cache)
            .with_context(|| format!("cannot write in {}", self.cache.display()))?;
        self.download(e, tmp.path())?;
        let text = read_checked(tmp.path(), e).with_context(|| {
            format!(
                "the object {} of {} is not the file the entry names",
                object_name(&e.sha256),
                self.address
            )
        })?;
        tmp.persist(&cached)
            .map_err(|err| err.error)
            .with_context(|| format!("cannot move the object to {}", cached.display()))?;
        Ok(text)
    }

    fn missing(&self, e: &Entry) -> anyhow::Error {
        anyhow::anyhow!(
            "the object {} is not in the store {}; push the file with \
             `cargo xtask bench results push <file>` (to the store that holds it), or point \
             {ADDRESS_ENV} at a store that has it",
            object_name(&e.sha256),
            self.address
        )
    }

    fn download(&self, e: &Entry, tmp: &Path) -> Result<()> {
        let name = object_name(&e.sha256);
        match &self.address {
            Address::Dir(d) => {
                let src = d.join(OBJECTS).join(&name);
                match std::fs::copy(&src, tmp) {
                    Ok(_) => Ok(()),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(self.missing(e)),
                    Err(err) => Err(err).with_context(|| format!("cannot read {}", src.display())),
                }
            }
            Address::Url(base) => {
                let url = format!("{base}/{OBJECTS}/{name}");
                let out = Command::new("curl")
                    .args([
                        "--silent",
                        "--show-error",
                        "--location",
                        "--retry",
                        "3",
                        "--connect-timeout",
                        "20",
                        "--max-time",
                        FETCH_SECONDS,
                        "--write-out",
                        "%{http_code}",
                        "--output",
                    ])
                    .arg(tmp)
                    .arg(&url)
                    .output()
                    .context("cannot run curl (the dev shell has it)")?;
                if !out.status.success() {
                    bail!(
                        "cannot reach {url}: no network or no route ({}); the docs build needs \
                         the object {name}, or run `cargo xtask bench results fetch` where \
                         the network is up and build with the cache",
                        String::from_utf8_lossy(&out.stderr).trim()
                    );
                }
                match String::from_utf8_lossy(&out.stdout).trim() {
                    "200" => Ok(()),
                    "404" | "403" => Err(self.missing(e)),
                    code => bail!("{url}: the server answered {code}"),
                }
            }
        }
    }
}

/// The decompressed text of the object file `path`, if its size and SHA-256 are the entry's.
fn read_checked(path: &Path, e: &Entry) -> Result<String> {
    let f = std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let dec = zstd::stream::read::Decoder::new(f).context("not a zstd file")?;
    // One byte over the size says "too long" without reading more.
    let mut bytes = Vec::new();
    dec.take(e.size.saturating_add(1))
        .read_to_end(&mut bytes)
        .context("cannot decompress")?;
    if bytes.len() as u64 != e.size {
        bail!(
            "the text has {} bytes{}, the entry says {}",
            bytes.len(),
            if bytes.len() as u64 > e.size {
                " or more"
            } else {
                ""
            },
            e.size
        );
    }
    let got = object_io::hex(&Sha256::digest(&bytes));
    if got != e.sha256 {
        bail!(
            "the SHA-256 of the text is {got}, the entry says {}",
            e.sha256
        );
    }
    String::from_utf8(bytes).context("the text is not UTF-8")
}

/// Where [`push`] puts an object.
#[derive(Debug, Clone)]
pub(crate) enum Dest {
    /// A folder with a `results/` folder in it.
    Dir(PathBuf),
    /// A bucket reached with `rclone`; the access is `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID` and
    /// `R2_SECRET_ACCESS_KEY` (see [`object_io::R2`]).
    Bucket { bucket: String },
}

/// The result of a push.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Pushed {
    pub sha256: String,
    pub size: u64,
    /// False when the object was already there.
    pub sent: bool,
}

/// The remote of an object of a bucket.
fn remote_object(bucket: &str, name: &str) -> String {
    format!(":s3:{bucket}/{OBJECTS}/{name}")
}

/// The `rclone` arguments that copy one object to a bucket and leave one that exists.
pub(crate) fn rclone_args(src: &Path, bucket: &str, name: &str) -> Vec<String> {
    vec![
        "copyto".to_owned(),
        src.to_string_lossy().into_owned(),
        remote_object(bucket, name),
        "--ignore-existing".to_owned(),
    ]
}

/// The `rclone` arguments that copy one object of a bucket to `dst`.
pub(crate) fn readback_args(bucket: &str, name: &str, dst: &Path) -> Vec<String> {
    vec![
        "copyto".to_owned(),
        remote_object(bucket, name),
        dst.to_string_lossy().into_owned(),
    ]
}

/// Copies the object `object` of the store to `to`, as the store holds it (an authenticated read
/// of the bucket, not the public address, which may answer from a cache).
///
/// # Errors
/// A missing object or a failed copy.
pub(crate) fn read_back(store: &Dest, object: &str, to: &Path) -> Result<()> {
    match store {
        Dest::Dir(d) => {
            let src = d.join(OBJECTS).join(object);
            std::fs::copy(&src, to)
                .map(|_| ())
                .with_context(|| format!("cannot read back {}", src.display()))
        }
        Dest::Bucket { bucket } => {
            object_io::R2::from_env()?.rclone(&readback_args(bucket, object, to))
        }
    }
}

/// Reads the object of `e` back with `read` and checks its size and SHA-256 against the entry:
/// the proof that the store holds the file, before anything is deleted.
///
/// # Errors
/// An object that cannot be read back, or that is not the text of the entry.
pub(crate) fn verify(
    dest: &Dest,
    e: &Entry,
    read: &dyn Fn(&Dest, &str, &Path) -> Result<()>,
) -> Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("readback-")
        .tempfile()
        .context("cannot make a temporary file")?;
    let name = object_name(&e.sha256);
    read(dest, &name, tmp.path())?;
    read_checked(tmp.path(), e)
        .with_context(|| format!("the object {name} read back from the store is not the file"))?;
    Ok(())
}

/// Puts the text of `file` in the store as `results/<sha256>.json.zst`. An object that exists is
/// not written again.
///
/// # Errors
/// A file that cannot be read, or a copy that fails.
pub(crate) fn push(file: &Path, dest: &Dest) -> Result<Pushed> {
    let sha256 = object_io::sha256_file(file)?;
    let size = std::fs::metadata(file)
        .with_context(|| format!("cannot read {}", file.display()))?
        .len();
    let name = object_name(&sha256);
    match dest {
        Dest::Dir(d) => {
            let target = d.join(OBJECTS).join(&name);
            if target.is_file() {
                return Ok(Pushed {
                    sha256,
                    size,
                    sent: false,
                });
            }
            let folder = d.join(OBJECTS);
            std::fs::create_dir_all(&folder)
                .with_context(|| format!("cannot make {}", folder.display()))?;
            let tmp = tempfile::Builder::new()
                .prefix(".tmp-")
                .tempfile_in(&folder)
                .with_context(|| format!("cannot write in {}", folder.display()))?;
            object_io::compress(file, tmp.path())?;
            tmp.persist(&target)
                .map_err(|err| err.error)
                .with_context(|| format!("cannot write {}", target.display()))?;
        }
        Dest::Bucket { bucket } => {
            let tmp_dir = tempfile::tempdir().context("cannot make a temporary folder")?;
            let tmp = tmp_dir.path().join(&name);
            object_io::compress(file, &tmp)?;
            object_io::R2::from_env()?.rclone(&rclone_args(&tmp, bucket, &name))?;
        }
    }
    Ok(Pushed {
        sha256,
        size,
        sent: true,
    })
}
