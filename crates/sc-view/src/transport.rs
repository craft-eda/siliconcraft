//! Local byte relay and an explicit process transport. No database or dispatcher.
use crate::error::{ErrorKind, ViewError};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::{fd::AsFd, unix::net::UnixStream},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
};

fn invalid(message: &str) -> ViewError {
    ViewError::new(ErrorKind::InvalidParams, message)
}
fn unavailable(error: impl std::fmt::Display) -> ViewError {
    ViewError::new(ErrorKind::Unavailable, error.to_string())
}

/// Executable and literal argv, with exactly one whole `{run}` argument.
/// `{host}` is optional. The default SSH command quotes all remote words.
#[derive(Debug, Clone)]
pub struct RemoteTransport {
    argv: Vec<String>,
    ssh: bool,
}
impl RemoteTransport {
    #[must_use]
    pub fn ssh() -> Self {
        Self {
            argv: vec![],
            ssh: true,
        }
    }
    /// # Errors
    /// Rejects empty executables, NULs, and malformed or repeated placeholders.
    pub fn new(argv: Vec<String>) -> Result<Self, ViewError> {
        if argv.is_empty()
            || argv[0].is_empty()
            || argv.iter().any(|arg| arg.contains('\0'))
            || argv.iter().filter(|arg| *arg == "{run}").count() != 1
            || argv.iter().filter(|arg| *arg == "{host}").count() > 1
            || argv[0].contains(['{', '}'])
            || argv
                .iter()
                .any(|arg| arg != "{run}" && arg != "{host}" && arg.contains(['{', '}']))
        {
            return Err(invalid(
                "transport requires one whole {run} placeholder and optional {host} placeholder",
            ));
        }
        Ok(Self { argv, ssh: false })
    }
    /// # Errors
    /// Rejects option-like, whitespace-bearing or metacharacter hosts, NULs and empty paths.
    pub fn argv(&self, host: &str, run: &str) -> Result<Vec<String>, ViewError> {
        if host.is_empty()
            || host.starts_with('-')
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-@:%[]".contains(&c))
        {
            return Err(invalid("invalid transport host"));
        }
        if run.is_empty() || run.contains('\0') {
            return Err(invalid("invalid transport run path"));
        }
        if self.ssh {
            return Ok(vec![
                "ssh".into(),
                host.into(),
                format!(
                    "{} {} {} {}",
                    quote("sc"),
                    quote("rpc-proxy"),
                    quote("--"),
                    quote(run)
                ),
            ]);
        }
        Ok(self
            .argv
            .iter()
            .map(|arg| match arg.as_str() {
                "{run}" => run.into(),
                "{host}" => host.into(),
                _ => arg.clone(),
            })
            .collect())
    }
    /// Start with piped protocol streams and inherited diagnostic stderr.
    /// # Errors
    /// Reports invalid arguments or process creation failure.
    pub fn spawn(&self, host: &str, run: &str) -> Result<RemoteProcess, ViewError> {
        let argv = self.argv(host, run)?;
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(unavailable)?;
        let input = child.stdin.take();
        let output = child
            .stdout
            .take()
            .ok_or_else(|| unavailable("transport stdout unavailable"))?;
        Ok(RemoteProcess {
            child,
            input,
            output,
        })
    }
}
fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\"'\"'"))
}

/// Owns the process lifetime. Dropping closes input and terminates/reaps the child.
pub struct RemoteProcess {
    child: Child,
    pub input: Option<ChildStdin>,
    pub output: ChildStdout,
}
impl RemoteProcess {
    /// Close protocol input and reap the child.
    /// # Errors
    /// Reports a process wait failure. A nonzero exit remains an explicit status.
    pub fn wait(&mut self) -> Result<ExitStatus, ViewError> {
        self.input.take();
        self.child.wait().map_err(unavailable)
    }
}
impl Drop for RemoteProcess {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Relay a descriptor-backed input to a socket, and socket output to a writer.
/// Uses fixed 8 KiB storage and no input thread. Socket EOF returns even if input stays open.
/// Input EOF closes the connection after already buffered output is drained by the peer.
/// Input must read its descriptor without an additional userspace buffer.
/// # Errors
/// Reports read, write, polling or shutdown failures.
pub fn relay<I: Read + AsFd, O: Write>(
    mut input: I,
    mut output: O,
    mut socket: UnixStream,
) -> Result<(), ViewError> {
    use rustix::event::{PollFd, PollFlags, poll};
    socket.set_nonblocking(true).map_err(unavailable)?;
    let mut pending = [0; 8192];
    let mut used = 0;
    let mut sent = 0;
    let mut eof = false;
    let mut bytes = [0; 8192];
    loop {
        let events = PollFlags::IN
            | if sent < used {
                PollFlags::OUT
            } else {
                PollFlags::empty()
            };
        let (input_ready, socket_ready) = {
            let monitor_input = !eof && sent == used;
            let mut fds = [
                PollFd::new(
                    &input,
                    if !eof && sent == used {
                        PollFlags::IN
                    } else {
                        PollFlags::empty()
                    },
                ),
                PollFd::new(&socket, events),
            ];
            let monitored = if monitor_input {
                &mut fds[..]
            } else {
                &mut fds[1..]
            };
            match poll(monitored, None) {
                Ok(_) => (),
                Err(e) if e == rustix::io::Errno::INTR => continue,
                Err(e) => return Err(unavailable(e)),
            }
            (
                if monitor_input {
                    fds[0].revents()
                } else {
                    PollFlags::empty()
                },
                fds[1].revents(),
            )
        };
        if socket_ready.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
            match socket.read(&mut bytes) {
                Ok(0) => {
                    output.flush().map_err(unavailable)?;
                    return Ok(());
                }
                Ok(n) => {
                    output
                        .write_all(&bytes[..n])
                        .and_then(|()| output.flush())
                        .map_err(unavailable)?;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(unavailable(e)),
            }
        }
        if !eof
            && sent == used
            && input_ready.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
        {
            used = input.read(&mut pending).map_err(unavailable)?;
            sent = 0;
            if used == 0 {
                eof = true;
                socket.shutdown(Shutdown::Write).map_err(unavailable)?;
            }
        }
        if sent < used {
            match socket.write(&pending[sent..used]) {
                Ok(0) => return Err(unavailable("relay socket closed during output")),
                Ok(n) => sent += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(unavailable(e)),
            }
        }
    }
}
