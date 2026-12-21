//! A stand-in for `ssh` in the tests of the ssh transport: `sc-test-ssh [options] -- <target>
//! <command>`. The target is `<user>@<host>`, and the host is the hex form of a local folder
//! (the "far side" of the test). It appends one JSON line to `<folder>/ssh.log` with its
//! arguments and working folder, then runs the command with `sh -c` on this machine, standard
//! input passed on, and exits with its status. A target whose user is `down` is a host that
//! cannot be reached: exit status 255, as ssh gives.

use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dash) = args.iter().position(|a| a == "--") else {
        eprintln!("sc-test-ssh: no `--` before the target");
        return ExitCode::from(2);
    };
    let (Some(target), Some(command)) = (args.get(dash + 1), args.get(dash + 2)) else {
        eprintln!("sc-test-ssh: a target and one command are needed");
        return ExitCode::from(2);
    };
    if args.len() != dash + 3 {
        eprintln!("sc-test-ssh: more than one command argument");
        return ExitCode::from(2);
    }
    let Some((user, host)) = target.split_once('@') else {
        eprintln!("sc-test-ssh: target `{target}` is not user@host");
        return ExitCode::from(2);
    };
    if user == "down" {
        eprintln!("ssh: connect to host {host} port 22: Connection refused");
        return ExitCode::from(255);
    }
    let Some(dir) = unhex(host) else {
        eprintln!("sc-test-ssh: host `{host}` is not a hex folder name");
        return ExitCode::from(2);
    };
    let cwd = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    let line = serde_json::json!({ "argv": args, "cwd": cwd });
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{dir}/ssh.log"))
    {
        let _ = writeln!(f, "{line}");
    }
    match std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .status()
    {
        Ok(s) => ExitCode::from(u8::try_from(s.code().unwrap_or(1)).unwrap_or(1)),
        Err(e) => {
            eprintln!("sc-test-ssh: cannot run sh: {e}");
            ExitCode::from(1)
        }
    }
}

/// The text of a hex string, `None` when it is not one.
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
