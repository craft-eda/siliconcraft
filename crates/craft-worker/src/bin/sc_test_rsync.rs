//! A stand-in for `rsync` in the tests of the ssh transport. It reads the arguments the
//! transport gives (`-s`, `-e <shell>`, `-L`, `--chmod=...`, `-c`, `-n`, `--out-format=%n`,
//! `--max-size=<bytes>`, `--`, source, destination), where one of the two paths is
//! `<user>@<hex of a local folder>:<path>` and the other a local path, and acts on this
//! machine as rsync would:
//!
//! - it reads the `-e` argument with the rules of rsync (words split on spaces; single or
//!   double quotes keep a word together, a doubled quote inside them is one quote; a backslash
//!   is no escape) and records the words;
//! - a local path is taken from the working folder, as rsync does, so a relative path names a
//!   file under `/` for the transport, which starts its tools there;
//! - without `-L` a source that is a link is skipped ("skipping non-regular file"), as rsync
//!   without `-l` does; with `-L` the file it points to is copied;
//! - `--max-size` skips a larger source; `-c -n` compares the two files and prints the name
//!   of the source when they differ, else nothing;
//! - a target whose user is `down` exits with 255, as rsync does when ssh cannot connect.
//!
//! Each call appends one JSON line to `<folder>/rsync.log`: its arguments, working folder and
//! the words of `-e`.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut shell = None;
    let (mut follow, mut checksum, mut dry, mut max) = (false, false, false, None);
    let mut i = 0;
    while i < args.len() && args[i] != "--" {
        match args[i].as_str() {
            "-e" => {
                i += 1;
                shell = args.get(i).cloned();
            }
            "-L" => follow = true,
            "-c" => checksum = true,
            "-n" => dry = true,
            "-s" | "--out-format=%n" => {}
            a if a.starts_with("--chmod=") => {}
            a if a.starts_with("--max-size=") => max = a["--max-size=".len()..].parse::<u64>().ok(),
            a => {
                eprintln!("sc-test-rsync: unknown argument `{a}`");
                return ExitCode::from(1);
            }
        }
        i += 1;
    }
    let (Some(src), Some(dst)) = (args.get(i + 1), args.get(i + 2)) else {
        eprintln!("sc-test-rsync: a source and a destination after `--` are needed");
        return ExitCode::from(1);
    };
    let (src_remote, dst_remote) = (remote(src), remote(dst));
    let Some((user, dir)) = src_remote
        .as_ref()
        .or(dst_remote.as_ref())
        .map(|r| (r.0.clone(), r.1.clone()))
    else {
        eprintln!("sc-test-rsync: neither path is remote");
        return ExitCode::from(1);
    };
    if user == "down" {
        eprintln!("ssh: connect to host port 22: Connection refused");
        eprintln!("rsync: connection unexpectedly closed (0 bytes received so far) [sender]");
        return ExitCode::from(255);
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let words = shell.as_deref().map(rsync_words).unwrap_or_default();
    let line =
        serde_json::json!({ "argv": args, "cwd": cwd.display().to_string(), "shell": words });
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{dir}/rsync.log"))
    {
        let _ = writeln!(f, "{line}");
    }
    let local = |p: &str| cwd.join(p);
    let src_path: PathBuf = src_remote.map_or_else(|| local(src), |r| PathBuf::from(r.2));
    let dst_path: PathBuf = dst_remote.map_or_else(|| local(dst), |r| PathBuf::from(r.2));
    let meta = std::fs::symlink_metadata(&src_path);
    let Ok(meta) = meta else {
        eprintln!(
            "rsync: link_stat \"{}\" failed: No such file or directory (2)",
            src_path.display()
        );
        return ExitCode::from(23);
    };
    if meta.file_type().is_symlink() && !follow {
        println!("skipping non-regular file \"{}\"", src_path.display());
        return ExitCode::SUCCESS;
    }
    let size = std::fs::metadata(&src_path).map_or(0, |m| m.len());
    if max.is_some_and(|m| size > m) {
        return ExitCode::SUCCESS;
    }
    if checksum && dry {
        let same = std::fs::read(&src_path).ok() == std::fs::read(&dst_path).ok();
        if !same {
            println!(
                "{}",
                src_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            );
        }
        return ExitCode::SUCCESS;
    }
    match std::fs::copy(&src_path, &dst_path) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rsync: open \"{}\" failed: {e}", dst_path.display());
            ExitCode::from(23)
        }
    }
}

/// `(user, folder, path)` of a remote path `user@<hex folder>:path`: the part before the first
/// `:` has no `/`, as rsync reads a remote path.
fn remote(p: &str) -> Option<(String, String, String)> {
    let (head, path) = p.split_once(':')?;
    if head.contains('/') {
        return None;
    }
    let (user, host) = head.split_once('@')?;
    Some((
        user.to_owned(),
        unhex(host).unwrap_or_default(),
        path.to_owned(),
    ))
}

/// The words of an `-e` argument as rsync reads it.
fn rsync_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' => {
                if started {
                    words.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            '\'' | '"' => {
                started = true;
                while let Some(d) = chars.next() {
                    if d == c {
                        if chars.peek() == Some(&c) {
                            chars.next();
                            cur.push(c);
                        } else {
                            break;
                        }
                    } else {
                        cur.push(d);
                    }
                }
            }
            _ => {
                started = true;
                cur.push(c);
            }
        }
    }
    if started {
        words.push(cur);
    }
    words
}

fn unhex(s: &str) -> Option<String> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}
