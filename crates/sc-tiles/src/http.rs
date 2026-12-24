//! A small blocking HTTP/1.1 client with keep-alive over TCP or a Unix socket.
//!
//! Used by `tile-route`. It reads `content-length` bodies only and caps their size; it never
//! allocates by the announced length.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

/// The connections a tile client keeps to one server: the fetch threads of the workstation, the
/// idle connections it keeps for reuse and the default of `tile-route`.
pub const CLIENT_CONNECTIONS: usize = 16;

/// Longest status or header line the client reads.
const MAX_LINE: u64 = 8192;
/// Most header lines of a reply.
const MAX_HEADERS: usize = 128;

/// `read_line` that fails on a line longer than [`MAX_LINE`] instead of growing without bound.
fn read_line_capped(r: &mut impl BufRead, line: &mut String) -> io::Result<usize> {
    let n = Read::take(&mut *r, MAX_LINE).read_line(line)?;
    if n as u64 == MAX_LINE && !line.ends_with('\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a line of the reply is too long",
        ));
    }
    Ok(n)
}

/// Largest body the client accepts.
pub const MAX_BODY: u64 = 64 << 20;

/// Where the server is.
#[derive(Clone, Debug)]
pub enum Target {
    /// `host:port` of an `http://` URL.
    Tcp(String),
    /// A Unix socket path (`unix:/path`).
    Unix(PathBuf),
}

impl Target {
    /// Parses `http://host:port[/]` or `unix:/path`.
    ///
    /// # Errors
    /// `InvalidInput` for any other form.
    pub fn parse(s: &str) -> io::Result<Target> {
        if let Some(p) = s.strip_prefix("unix:") {
            return Ok(Target::Unix(PathBuf::from(p)));
        }
        if let Some(rest) = s.strip_prefix("http://") {
            return Ok(Target::Tcp(rest.trim_end_matches('/').to_owned()));
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected http://host:port or unix:/path",
        ))
    }
}

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// One keep-alive connection.
pub struct Conn {
    io: BufReader<Box<dyn Stream>>,
}

/// A reply.
#[derive(Debug)]
pub struct Reply {
    /// Status code.
    pub status: u16,
    /// Body.
    pub body: Vec<u8>,
}

impl Conn {
    /// Connects to `target`.
    ///
    /// # Errors
    /// The connect error.
    pub fn connect(target: &Target) -> io::Result<Conn> {
        let s: Box<dyn Stream> = match target {
            Target::Tcp(a) => {
                let s = TcpStream::connect(a)?;
                s.set_nodelay(true)?;
                Box::new(s)
            }
            #[cfg(unix)]
            Target::Unix(p) => Box::new(UnixStream::connect(p)?),
            #[cfg(not(unix))]
            Target::Unix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Unix sockets are not available on this target",
                ));
            }
        };
        Ok(Conn {
            io: BufReader::new(s),
        })
    }

    /// `GET path`.
    ///
    /// # Errors
    /// An I/O error, or `InvalidData` for a reply the client does not understand.
    pub fn get(&mut self, path: &str) -> io::Result<Reply> {
        self.request("GET", path, None)
    }

    /// `POST path` with a JSON body.
    ///
    /// # Errors
    /// An I/O error, or `InvalidData` for a reply the client does not understand.
    pub fn post(&mut self, path: &str, body: &[u8]) -> io::Result<Reply> {
        self.request("POST", path, Some(body))
    }

    fn request(&mut self, method: &str, path: &str, body: Option<&[u8]>) -> io::Result<Reply> {
        let io = self.io.get_mut();
        match body {
            None => write!(
                io,
                "{method} {path} HTTP/1.1\r\nHost: tiles\r\nAccept: */*\r\n\r\n"
            )?,
            Some(b) => {
                write!(
                    io,
                    "{method} {path} HTTP/1.1\r\nHost: tiles\r\nAccept: */*\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                    b.len()
                )?;
                io.write_all(b)?;
            }
        }
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_owned());
        let mut line = String::new();
        read_line_capped(&mut self.io, &mut line)?;
        let status: u16 = line
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| bad("bad status line"))?;
        let mut len: Option<u64> = None;
        for count in 0.. {
            if count > MAX_HEADERS {
                return Err(bad("too many headers"));
            }
            line.clear();
            if read_line_capped(&mut self.io, &mut line)? == 0 {
                return Err(bad("connection closed in headers"));
            }
            let l = line.trim_end();
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().ok();
                } else if k.eq_ignore_ascii_case("transfer-encoding") {
                    return Err(bad("chunked replies are not supported"));
                }
            }
        }
        // These replies have no body, whatever the headers say.
        let len = if matches!(status, 204 | 304) || (100..200).contains(&status) {
            0
        } else {
            len.ok_or_else(|| bad("no content-length"))?
        };
        if len > MAX_BODY {
            return Err(bad("body too large"));
        }
        let mut body = Vec::new();
        (&mut self.io).take(len).read_to_end(&mut body)?;
        if body.len() as u64 != len {
            return Err(bad("short body"));
        }
        Ok(Reply { status, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_line_over_the_cap_is_an_error_and_a_line_at_the_cap_is_not() {
        let mut ok = String::new();
        let line = format!("{}\n", "a".repeat(8000));
        assert_eq!(
            read_line_capped(&mut io::Cursor::new(line.as_bytes()), &mut ok).unwrap(),
            8001
        );
        let long = "b".repeat(20_000);
        let mut text = String::new();
        let e = read_line_capped(&mut io::Cursor::new(long.as_bytes()), &mut text).unwrap_err();
        assert!(e.to_string().contains("too long"), "{e}");
        assert!(text.len() <= 8192, "nothing past the cap is kept");
    }
}
