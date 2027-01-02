//! Owner-checked local discovery of a served run directory. The PID is explanatory metadata, never
//! authority: the files are trusted by owner, mode, kind and identity, and a live server by the
//! lock it holds and the socket that answers.

use std::fs::{self, File, Metadata};
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::diag::{Code, Diagnostic};
use sc_app::codes::{SERVE_BUSY, SERVE_IO, SERVE_RUN_DIR, SERVE_SESSION_FILE};
use serde::{Deserialize, Serialize};

/// The largest `session.json` a reader accepts.
pub const DISCOVERY_BYTES: u64 = 4096;
const SOCKET: &str = "session.sock";
const RECORD: &str = "session.json";
const LOCK: &str = "session.lock";
/// The version of the record.
pub const SCHEMA: u32 = 1;

/// What `session.json` says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discovery {
    /// The record version, [`SCHEMA`].
    pub schema: u32,
    /// The socket file name inside the run directory, always `session.sock`.
    pub socket: String,
    /// The content id (hex) of the pyramid and of the design that the server serves.
    pub content_id: String,
    /// The process id of the server (informational).
    pub pid: u32,
}

fn fail(code: Code, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, message.into())
}

fn io(e: impl std::fmt::Display) -> Diagnostic {
    fail(SERVE_IO, e.to_string())
}

fn owner_uid(m: &Metadata, expected: u32) -> Result<(), Diagnostic> {
    if m.uid() != expected {
        return Err(fail(SERVE_SESSION_FILE, "session file has a foreign owner"));
    }
    Ok(())
}

fn owner(m: &Metadata) -> Result<(), Diagnostic> {
    owner_uid(m, rustix::process::geteuid().as_raw())
}

fn private(m: &Metadata) -> Result<(), Diagnostic> {
    owner(m)?;
    if m.mode() & 0o777 != 0o600 {
        return Err(fail(SERVE_SESSION_FILE, "session file mode must be 0600"));
    }
    Ok(())
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// A directory descriptor that pins the identity of the run directory.
pub struct RunDirectory {
    path: PathBuf,
    file: File,
}

impl RunDirectory {
    /// Opens `path` and checks owner, mode and kind.
    ///
    /// # Errors
    /// `APP1401` when the directory is a symbolic link, foreign or writable by others.
    pub fn open(path: &Path) -> Result<Self, Diagnostic> {
        let m =
            fs::symlink_metadata(path).map_err(|e| run_dir(&format!("{}: {e}", path.display())))?;
        if m.file_type().is_symlink() {
            return Err(run_dir("the run directory is a symbolic link"));
        }
        let path = fs::canonicalize(path).map_err(|e| run_dir(&e.to_string()))?;
        let file: File = rustix::fs::open(
            &path,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(|e| run_dir(&e.to_string()))?
        .into();
        let dir = Self { path, file };
        dir.check()?;
        Ok(dir)
    }

    /// The canonical path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Checks that the directory is still the one that was opened, and is private.
    ///
    /// # Errors
    /// `APP1401`.
    pub fn check(&self) -> Result<(), Diagnostic> {
        let m = self.file.metadata().map_err(|e| run_dir(&e.to_string()))?;
        if m.uid() != rustix::process::geteuid().as_raw() {
            return Err(run_dir("the run directory has a foreign owner"));
        }
        if m.mode() & 0o022 != 0 {
            return Err(run_dir("the run directory is writable by another user"));
        }
        let now = fs::symlink_metadata(&self.path).map_err(|e| run_dir(&e.to_string()))?;
        if !same(&m, &now) || !now.is_dir() {
            return Err(run_dir("the identity of the run directory changed"));
        }
        Ok(())
    }

    fn metadata(&self, name: &str) -> Result<Option<Metadata>, Diagnostic> {
        self.check()?;
        match fs::symlink_metadata(self.path.join(name)) {
            Ok(m) => {
                if m.file_type().is_symlink() {
                    return Err(fail(
                        SERVE_SESSION_FILE,
                        format!("{name} is a symbolic link"),
                    ));
                }
                owner(&m)?;
                Ok(Some(m))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io(e)),
        }
    }

    fn open_file(&self, name: &str, create: bool) -> Result<File, Diagnostic> {
        use rustix::fs::{Mode, OFlags, openat};
        self.metadata(name)?;
        let flags = OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC
            | if create {
                OFlags::RDWR | OFlags::CREATE
            } else {
                OFlags::RDONLY
            };
        let file: File = openat(&self.file, name, flags, Mode::RUSR | Mode::WUSR)
            .map_err(io)?
            .into();
        let m = file.metadata().map_err(io)?;
        private(&m)?;
        if !m.is_file() || m.nlink() != 1 {
            return Err(fail(
                SERVE_SESSION_FILE,
                format!("{name} must be a regular file with one link"),
            ));
        }
        let now = self
            .metadata(name)?
            .ok_or_else(|| fail(SERVE_SESSION_FILE, format!("{name} disappeared")))?;
        if !same(&m, &now) {
            return Err(fail(
                SERVE_SESSION_FILE,
                format!("the identity of {name} changed"),
            ));
        }
        Ok(file)
    }

    fn remove(&self, name: &str, original: &Metadata) {
        if self.check().is_ok()
            && self
                .metadata(name)
                .ok()
                .flatten()
                .is_some_and(|m| same(&m, original))
        {
            let _ = rustix::fs::unlinkat(&self.file, name, rustix::fs::AtFlags::empty());
        }
    }
}

fn run_dir(message: &str) -> Diagnostic {
    fail(SERVE_RUN_DIR, message)
}

/// The held lock, the socket and the record of one server. Dropping it removes the socket and
/// the record, but only the files it created.
pub struct Publication {
    dir: RunDirectory,
    _lock: File,
    socket: Option<Metadata>,
    record: Option<Metadata>,
    #[allow(dead_code, reason = "held so the record file stays open")]
    record_handle: Option<File>,
}

impl Publication {
    /// Takes the lock of the run directory. Nothing is published yet.
    ///
    /// # Errors
    /// `APP1401`, `APP1403` or `APP1402` when another server holds the lock.
    pub fn lock(run: &Path) -> Result<Self, Diagnostic> {
        let dir = RunDirectory::open(run)?;
        let lock = dir.open_file(LOCK, true)?;
        lock.try_lock()
            .map_err(|e| fail(SERVE_BUSY, format!("the session lock is held: {e}")))?;
        // The lock path must still name the inode that is held.
        if !dir
            .metadata(LOCK)?
            .is_some_and(|m| lock.metadata().is_ok_and(|held| same(&m, &held)))
        {
            return Err(fail(SERVE_SESSION_FILE, "the identity of the lock changed"));
        }
        Ok(Self {
            dir,
            _lock: lock,
            socket: None,
            record: None,
            record_handle: None,
        })
    }

    /// The run directory.
    #[must_use]
    pub fn dir(&self) -> &RunDirectory {
        &self.dir
    }

    /// Binds `session.sock` (mode 0600 from its first visible moment) and returns the listener.
    ///
    /// # Errors
    /// `APP1403` for an old file of the wrong kind or mode, `APP1402` when a live socket exists.
    pub fn bind(&mut self) -> Result<UnixListener, Diagnostic> {
        if let Some(m) = self.dir.metadata(RECORD)? {
            private(&m)?;
            if !m.is_file() || m.nlink() != 1 {
                return Err(fail(
                    SERVE_SESSION_FILE,
                    "session.json must be a regular file with one link",
                ));
            }
        }
        if let Some(m) = self.dir.metadata(SOCKET)? {
            private(&m)?;
            if !m.file_type().is_socket() {
                return Err(fail(SERVE_SESSION_FILE, "session.sock is not a socket"));
            }
            match UnixStream::connect(self.dir.path.join(SOCKET)) {
                Ok(_) => return Err(fail(SERVE_BUSY, "a live socket already exists")),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                    self.dir.remove(SOCKET, &m);
                }
                Err(e) => return Err(io(e)),
            }
        }
        self.dir.check()?;
        // Bind inside a private directory, so the socket is never visible under its name with a
        // permissive mode, whatever the umask is.
        let staging = tempfile::tempdir_in(&self.dir.path).map_err(io)?;
        let staged = staging.path().join("s");
        let listener = UnixListener::bind(&staged).map_err(io)?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600)).map_err(io)?;
        self.dir.check()?;
        let relative = staged.strip_prefix(&self.dir.path).map_err(io)?;
        publish_socket(&self.dir.file, relative)?;
        self.socket = self.dir.metadata(SOCKET)?;
        self.dir.check()?;
        listener.set_nonblocking(true).map_err(io)?;
        Ok(listener)
    }

    /// Writes `session.json` atomically.
    ///
    /// # Errors
    /// `APP1404` or `APP1403`.
    pub fn publish(&mut self, content_id: &str) -> Result<(), Diagnostic> {
        self.dir.check()?;
        let record = Discovery {
            schema: SCHEMA,
            socket: SOCKET.into(),
            content_id: content_id.to_owned(),
            pid: std::process::id(),
        };
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir.path).map_err(io)?;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(io)?;
        serde_json::to_writer(&mut temp, &record).map_err(io)?;
        temp.flush()
            .and_then(|()| temp.as_file().sync_all())
            .map_err(io)?;
        self.dir.check()?;
        self.dir.metadata(RECORD)?;
        let name = temp
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io("the temporary record has no usable name"))?
            .to_owned();
        let held = temp.as_file().metadata().map_err(io)?;
        if !self.dir.metadata(&name)?.is_some_and(|m| same(&m, &held)) {
            return Err(fail(
                SERVE_SESSION_FILE,
                "the identity of the temporary record changed",
            ));
        }
        rustix::fs::renameat(&self.dir.file, name.as_str(), &self.dir.file, RECORD).map_err(io)?;
        self.record = Some(held);
        self.record_handle = Some(temp.into_file());
        self.dir.check()
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
fn publish_socket(directory: &File, staged: &Path) -> Result<(), Diagnostic> {
    rustix::fs::renameat_with(
        directory,
        staged,
        directory,
        SOCKET,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(io)
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
fn publish_socket(_directory: &File, _staged: &Path) -> Result<(), Diagnostic> {
    Err(io(
        "exclusive publication of a socket is not available on this platform",
    ))
}

impl Drop for Publication {
    fn drop(&mut self) {
        if let Some(m) = &self.record {
            self.dir.remove(RECORD, m);
        }
        if let Some(m) = &self.socket {
            self.dir.remove(SOCKET, m);
        }
    }
}

/// Reads `session.json` of a run directory, checks the owner and mode of every file, that the
/// socket answers and that the lock is held, and asks the server for its content id.
///
/// # Errors
/// `APP1401` for the directory, `APP1403` for a file, a stale record or an id that does not match.
pub fn discover(run: &Path) -> Result<Discovery, Diagnostic> {
    let dir = RunDirectory::open(run)?;
    if dir.metadata(RECORD)?.is_none() {
        return Err(fail(
            SERVE_SESSION_FILE,
            "there is no session.json: no server runs here",
        ));
    }
    let file = dir.open_file(RECORD, false)?;
    let mut bytes = Vec::new();
    file.take(DISCOVERY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() as u64 > DISCOVERY_BYTES {
        return Err(fail(
            SERVE_SESSION_FILE,
            "session.json is larger than 4096 bytes",
        ));
    }
    let record: Discovery = serde_json::from_slice(&bytes)
        .map_err(|e| fail(SERVE_SESSION_FILE, format!("session.json: {e}")))?;
    if record.schema != SCHEMA {
        return Err(fail(
            SERVE_SESSION_FILE,
            "session.json has an unknown schema",
        ));
    }
    if record.socket != SOCKET {
        return Err(fail(
            SERVE_SESSION_FILE,
            "session.json must name session.sock",
        ));
    }
    let socket = dir
        .metadata(SOCKET)?
        .ok_or_else(|| fail(SERVE_SESSION_FILE, "stale record: the socket is missing"))?;
    private(&socket)?;
    if !socket.file_type().is_socket() {
        return Err(fail(SERVE_SESSION_FILE, "session.sock is not a socket"));
    }
    let mut stream = UnixStream::connect(dir.path.join(SOCKET))
        .map_err(|e| fail(SERVE_SESSION_FILE, format!("stale record: {e}")))?;
    let lock = dir.open_file(LOCK, false).map_err(|mut d| {
        d.message.insert_str(0, "stale record: ");
        d
    })?;
    match lock.try_lock() {
        Ok(()) => {
            return Err(fail(
                SERVE_SESSION_FILE,
                "stale record: the session lock is not held",
            ));
        }
        Err(fs::TryLockError::WouldBlock) => (),
        Err(fs::TryLockError::Error(e)) => return Err(io(e)),
    }
    dir.check()?;
    if !dir.metadata(SOCKET)?.is_some_and(|m| same(&m, &socket)) {
        return Err(fail(
            SERVE_SESSION_FILE,
            "the identity of the socket changed",
        ));
    }
    let timeout = Some(Duration::from_secs(5));
    stream.set_read_timeout(timeout).map_err(io)?;
    stream.set_write_timeout(timeout).map_err(io)?;
    stream
        .write_all(b"GET /v1/meta HTTP/1.1\r\nHost: session\r\nConnection: close\r\n\r\n")
        .map_err(io)?;
    let mut reply = Vec::new();
    stream.take(1 << 16).read_to_end(&mut reply).map_err(io)?;
    let text = String::from_utf8_lossy(&reply);
    let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    let served = sc_tiles::route::parse_meta(body)
        .ok_or_else(|| fail(SERVE_SESSION_FILE, "the server gave no usable metadata"))?;
    if !served.cid.eq_ignore_ascii_case(&record.content_id) {
        return Err(fail(
            SERVE_SESSION_FILE,
            "the content id of the server is not the one in session.json",
        ));
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_check_uses_the_uid() {
        let dir = tempfile::tempdir().unwrap();
        let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        let m = file.as_file().metadata().unwrap();
        owner_uid(&m, m.uid()).unwrap();
        let e = owner_uid(&m, m.uid().wrapping_add(1)).unwrap_err();
        assert_eq!(e.code().as_str(), SERVE_SESSION_FILE.as_str());
        assert_eq!(e.message, "session file has a foreign owner");
    }
}
