//! Owner-checked local discovery. PID is explanatory metadata, never authority.
use sc_view::{
    SessionId, Validate,
    error::{ErrorKind, ViewError},
    limits::Limits,
    request::Version,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, Metadata},
    io::{Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::Duration,
};

pub(crate) const DISCOVERY_BYTES: u64 = 4096;
const SOCKET: &str = "session.sock";
const RECORD: &str = "session.json";
pub(crate) fn error(kind: ErrorKind, message: impl Into<String>) -> ViewError {
    ViewError::new(kind, message)
}
pub(crate) fn io_error(e: impl std::fmt::Display) -> ViewError {
    error(ErrorKind::Unavailable, e.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discovery {
    pub schema: u32,
    pub protocol: Version,
    pub session: SessionId,
    pub socket: String,
    pub pid: u32,
}

fn owner(metadata: &Metadata) -> Result<(), ViewError> {
    owner_uid(metadata, rustix::process::geteuid().as_raw())
}
fn owner_uid(metadata: &Metadata, expected: u32) -> Result<(), ViewError> {
    if metadata.uid() != expected {
        return Err(error(
            ErrorKind::InvalidParams,
            "session file has foreign owner",
        ));
    }
    Ok(())
}

fn private(metadata: &Metadata) -> Result<(), ViewError> {
    owner(metadata)?;
    if metadata.mode() & 0o777 != 0o600 {
        return Err(error(
            ErrorKind::InvalidParams,
            "session file mode must be 0600",
        ));
    }
    Ok(())
}
fn same(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// Directory descriptor pins ownership and identity throughout publication.
pub(crate) struct RunDirectory {
    path: PathBuf,
    file: File,
}
impl RunDirectory {
    pub(crate) fn open(path: &Path) -> Result<Self, ViewError> {
        let metadata = fs::symlink_metadata(path).map_err(io_error)?;
        if metadata.file_type().is_symlink() {
            return Err(error(
                ErrorKind::InvalidParams,
                "run directory is a symlink",
            ));
        }
        let path = fs::canonicalize(path).map_err(io_error)?;
        let file: File = rustix::fs::open(
            &path,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(io_error)?
        .into();
        let dir = Self { path, file };
        dir.check()?;
        Ok(dir)
    }
    pub(crate) fn check(&self) -> Result<(), ViewError> {
        let m = self.file.metadata().map_err(io_error)?;
        owner(&m)?;
        if m.mode() & 0o022 != 0 {
            return Err(error(
                ErrorKind::InvalidParams,
                "run directory is writable by another user",
            ));
        }
        let current = fs::symlink_metadata(&self.path).map_err(io_error)?;
        if !same(&m, &current) || !current.is_dir() {
            return Err(error(
                ErrorKind::Unavailable,
                "run directory identity changed",
            ));
        }
        Ok(())
    }
    fn metadata(&self, name: &str) -> Result<Option<Metadata>, ViewError> {
        self.check()?;
        match fs::symlink_metadata(self.path.join(name)) {
            Ok(m) => {
                if m.file_type().is_symlink() {
                    return Err(error(
                        ErrorKind::InvalidParams,
                        format!("{name} is a symlink"),
                    ));
                }
                owner(&m)?;
                Ok(Some(m))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(e)),
        }
    }
    fn open_file(&self, name: &str, create: bool) -> Result<File, ViewError> {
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
            .map_err(io_error)?
            .into();
        let m = file.metadata().map_err(io_error)?;
        private(&m)?;
        if !m.is_file() || m.nlink() != 1 {
            return Err(error(
                ErrorKind::InvalidParams,
                "session metadata must be a singly linked regular file",
            ));
        }
        let current = self
            .metadata(name)?
            .ok_or_else(|| io_error("session file disappeared"))?;
        if !same(&m, &current) {
            return Err(io_error("session file identity changed"));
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

pub(crate) struct Publication {
    dir: RunDirectory,
    _lock: File,
    socket: Option<Metadata>,
    record: Option<Metadata>,
    socket_handle: Option<UnixListener>,
    record_handle: Option<File>,
}
impl Publication {
    pub(crate) fn bind(run: &Path) -> Result<(Self, UnixListener), ViewError> {
        let dir = RunDirectory::open(run)?;
        let lock = dir.open_file("session.lock", true)?;
        lock.try_lock()
            .map_err(|e| error(ErrorKind::Busy, format!("session lock unavailable: {e}")))?;
        // The lock path must still name the held inode after acquiring it.
        if !dir
            .metadata("session.lock")?
            .is_some_and(|m| lock.metadata().is_ok_and(|held| same(&m, &held)))
        {
            return Err(io_error("session lock identity changed"));
        }
        let guard = Self {
            dir,
            _lock: lock,
            socket: None,
            record: None,
            socket_handle: None,
            record_handle: None,
        };
        if let Some(m) = guard.dir.metadata(RECORD)? {
            private(&m)?;
            if !m.is_file() || m.nlink() != 1 {
                return Err(error(
                    ErrorKind::InvalidParams,
                    "discovery must be a singly linked file",
                ));
            }
        }
        if let Some(m) = guard.dir.metadata(SOCKET)? {
            private(&m)?;
            if !m.file_type().is_socket() {
                return Err(error(
                    ErrorKind::InvalidParams,
                    "session socket is not a socket",
                ));
            }
            match UnixStream::connect(guard.dir.path.join(SOCKET)) {
                Ok(_) => return Err(error(ErrorKind::Busy, "live socket already exists")),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                    guard.dir.remove(SOCKET, &m);
                }
                Err(e) => return Err(io_error(e)),
            }
        }
        guard.dir.check()?;
        // Bind inside a private directory so the socket never has permissive mode
        // while visible at its published name, regardless of the process umask.
        let staging = tempfile::tempdir_in(&guard.dir.path).map_err(io_error)?;
        let staged_socket = staging.path().join("s");
        let listener = UnixListener::bind(&staged_socket).map_err(io_error)?;
        fs::set_permissions(&staged_socket, fs::Permissions::from_mode(0o600)).map_err(io_error)?;
        guard.dir.check()?;
        let staged_relative = staged_socket
            .strip_prefix(&guard.dir.path)
            .map_err(io_error)?;
        publish_socket(&guard.dir.file, staged_relative)?;
        let mut guard = guard;
        guard.socket_handle = Some(listener.try_clone().map_err(io_error)?);
        guard.socket = guard.dir.metadata(SOCKET)?;
        guard.dir.check()?;
        listener.set_nonblocking(true).map_err(io_error)?;
        Ok((guard, listener))
    }
    pub(crate) fn publish(&mut self, session: SessionId) -> Result<(), ViewError> {
        self.dir.check()?;
        let record = Discovery {
            schema: 1,
            protocol: Version::CURRENT,
            session,
            socket: SOCKET.into(),
            pid: std::process::id(),
        };
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir.path).map_err(io_error)?;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(io_error)?;
        serde_json::to_writer(&mut temp, &record).map_err(io_error)?;
        temp.flush()
            .and_then(|()| temp.as_file().sync_all())
            .map_err(io_error)?;
        self.dir.check()?;
        self.dir.metadata(RECORD)?;
        let name = temp
            .path()
            .file_name()
            .ok_or_else(|| io_error("temporary discovery has no name"))?;
        let held = temp.as_file().metadata().map_err(io_error)?;
        if !self
            .dir
            .metadata(
                name.to_str()
                    .ok_or_else(|| io_error("temporary discovery name is not UTF-8"))?,
            )?
            .is_some_and(|m| same(&m, &held))
        {
            return Err(io_error("temporary discovery identity changed"));
        }
        rustix::fs::renameat(&self.dir.file, name, &self.dir.file, RECORD).map_err(io_error)?;
        self.record = Some(held);
        self.record_handle = Some(temp.into_file());
        self.dir.check()
    }
}
#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
fn publish_socket(directory: &File, staged: &Path) -> Result<(), ViewError> {
    rustix::fs::renameat_with(
        directory,
        staged,
        directory,
        SOCKET,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(io_error)
}
#[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
fn publish_socket(_directory: &File, _staged: &Path) -> Result<(), ViewError> {
    Err(io_error(
        "atomic exclusive socket publication is unavailable on this platform",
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

pub(crate) fn read(run: &Path) -> Result<(Discovery, UnixStream), ViewError> {
    let dir = RunDirectory::open(run)?;
    let file = dir.open_file(RECORD, false)?;
    let mut bytes = Vec::new();
    file.take(DISCOVERY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > DISCOVERY_BYTES {
        return Err(error(
            ErrorKind::ResourceExhausted,
            "discovery exceeds 4096 bytes",
        ));
    }
    let record: Discovery = serde_json::from_slice(&bytes)
        .map_err(|e| error(ErrorKind::InvalidParams, e.to_string()))?;
    if record.schema != 1 || record.protocol != Version::CURRENT {
        return Err(error(
            ErrorKind::IncompatibleProtocol,
            "unsupported discovery schema or protocol",
        ));
    }
    if record.socket != SOCKET {
        return Err(error(
            ErrorKind::InvalidParams,
            "discovery socket must be session.sock",
        ));
    }
    let socket = dir
        .metadata(SOCKET)?
        .ok_or_else(|| io_error("stale discovery: socket is missing"))?;
    private(&socket)?;
    if !socket.file_type().is_socket() {
        return Err(error(
            ErrorKind::InvalidParams,
            "session socket is not a socket",
        ));
    }
    let stream = UnixStream::connect(dir.path.join(SOCKET))
        .map_err(|e| io_error(format!("stale discovery: {e}")))?;
    let lock = dir.open_file("session.lock", false).map_err(|mut error| {
        if error.kind == ErrorKind::Unavailable {
            error.message.insert_str(0, "stale discovery: ");
        }
        error
    })?;
    match lock.try_lock() {
        Ok(()) => return Err(io_error("stale discovery: session lock is not held")),
        Err(fs::TryLockError::WouldBlock) => (),
        Err(fs::TryLockError::Error(e)) => return Err(io_error(e)),
    }
    dir.check()?;
    if !dir.metadata(SOCKET)?.is_some_and(|m| same(&m, &socket)) {
        return Err(io_error("session socket identity changed"));
    }
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(io_error)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(io_error)?;
    Ok((record, stream))
}

/// Validate discovery with a separate framed hello probe. No client IDs are consumed.
/// # Errors
/// Returns typed ownership, schema, stale discovery and session mismatch errors.
pub fn discover(run: &Path) -> Result<Discovery, ViewError> {
    use sc_view::frame::{Frame, FrameKind, encode_frame};
    let (record, mut stream) = read(run)?;
    let request = Frame {kind: FrameKind::Json, request_id: 1, payload: br#"{"jsonrpc":"2.0","id":"1","method":"hello","params":{"version":{"major":1,"minor":10}}}"#.to_vec()};
    stream
        .write_all(&encode_frame(&request, &Limits::default())?)
        .map_err(io_error)?;
    let reply = super::serving::read_frame(&mut stream)?;
    verify_hello(&reply, record.session, 1)?;
    Ok(record)
}

pub(crate) fn verify_hello(
    frame: &sc_view::frame::Frame,
    session: SessionId,
    id: u64,
) -> Result<(), ViewError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Reply {
        jsonrpc: String,
        id: String,
        result: sc_view::response::HelloResponse,
    }
    let reply: Reply = serde_json::from_slice(&frame.payload).map_err(|e| {
        error(
            ErrorKind::InvalidRequest,
            format!("invalid hello response: {e}"),
        )
    })?;
    if frame.kind != sc_view::frame::FrameKind::Json
        || frame.request_id != id
        || reply.jsonrpc != "2.0"
        || reply.id != id.to_string()
    {
        return Err(error(
            ErrorKind::InvalidRequest,
            "hello response ID mismatch",
        ));
    }
    reply.result.version.validate(&Limits::default())?;
    if reply.result.status.session != session
        || reply
            .result
            .status
            .key
            .is_some_and(|key| key.session != session)
    {
        return Err(error(ErrorKind::StaleView, "discovery session mismatch"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "filesystem fixtures")]
    use super::*;
    #[test]
    fn filesystem_owner_check_uses_uid_instead_of_pid_or_mode() {
        let dir = tempfile::tempdir().unwrap();
        let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        let metadata = file.as_file().metadata().unwrap();
        owner_uid(&metadata, metadata.uid()).unwrap();
        let error = owner_uid(&metadata, metadata.uid().wrapping_add(1)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert_eq!(error.message, "session file has foreign owner");
        // A real root-owned directory proves the production effective-UID path
        // when the test process is unprivileged; no chown or elevated test is needed.
        let root = fs::metadata("/").unwrap();
        if root.uid() != rustix::process::geteuid().as_raw() {
            assert_eq!(
                owner(&root).unwrap_err().message,
                "session file has foreign owner"
            );
        }
    }
    #[test]
    fn cleanup_does_not_follow_a_replaced_run_directory() {
        let outer = tempfile::tempdir().unwrap();
        let run = outer.path().join("run");
        fs::create_dir(&run).unwrap();
        let (mut publication, _listener) = Publication::bind(&run).unwrap();
        publication.publish(SessionId([1; 16])).unwrap();
        let old = outer.path().join("renamed");
        fs::rename(&run, &old).unwrap();
        fs::create_dir(&run).unwrap();
        fs::write(run.join(RECORD), b"replacement").unwrap();
        drop(publication);
        assert_eq!(fs::read(run.join(RECORD)).unwrap(), b"replacement");
        assert!(old.join(RECORD).exists());
    }
    #[test]
    fn exclusive_socket_publication_preserves_a_destination_that_appeared() {
        let dir = tempfile::tempdir().unwrap();
        let directory = RunDirectory::open(dir.path()).unwrap();
        let staging = dir.path().join("staged");
        let _staged = UnixListener::bind(&staging).unwrap();
        let _live = UnixListener::bind(dir.path().join(SOCKET)).unwrap();
        let error = publish_socket(&directory.file, Path::new("staged")).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unavailable);
        assert!(UnixStream::connect(dir.path().join(SOCKET)).is_ok());
        assert!(staging.exists());
    }
}
