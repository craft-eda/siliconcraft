//! A stand-in for the slang worker, for tests and CI. It uses only the standard library and
//! `serde_json`.
//!
//! It requires the arguments `--request bundle.json --out exchange.json --sandbox-report
//! sandbox.txt`, optionally followed by `--sandbox seccomp`, and exits with code 2 on anything
//! else. It creates the report of the sandbox, empty, first; when it writes the exchange it
//! writes the report too: `landlock`, or
//! `seccomp` when the arguments ask for it, or the text of the header `sc-fake/sandbox` when the
//! request has one. It reads the request (`bundle.json`) and looks for headers by logical path:
//! - `sc-fake/exchange.json`: its text is written as the exchange and the exit code is 0.
//! - `sc-fake/mode` with the text `crash`: the process aborts.
//! - `sc-fake/mode` with the text `exit3`: an empty exchange is written and the exit code
//!   is 3.
//! - `sc-fake/mode` with the text `exit4`: the exit code is 4, as when the worker cannot deny
//!   itself file access.
//! - `sc-fake/mode` with the text `oversize <n>`: the exchange is a sparse file of `n` zero
//!   bytes, which takes no disk space, the report is `landlock` and the exit code is 0.
//!
//! With none of these, it exits with code 2 and writes no exchange.

use std::process::ExitCode;

fn header(request: &serde_json::Value, path: &str) -> Option<String> {
    request
        .get("headers")?
        .as_array()?
        .iter()
        .find(|h| h.get("path").and_then(serde_json::Value::as_str) == Some(path))?
        .get("text")?
        .as_str()
        .map(str::to_owned)
}

fn main() -> ExitCode {
    // Exactly the arguments that the driver passes.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let base = [
        "--request",
        "bundle.json",
        "--out",
        "exchange.json",
        "--sandbox-report",
        "sandbox.txt",
    ];
    let seccomp = if args == base {
        false
    } else if args.len() == base.len() + 2
        && args[..base.len()] == base
        && args[base.len()..] == ["--sandbox", "seccomp"]
    {
        true
    } else {
        eprintln!(
            "sc-fake-slang: expected `--request bundle.json --out exchange.json --sandbox-report sandbox.txt [--sandbox seccomp]`"
        );
        return ExitCode::from(2);
    };
    // The report exists, empty, before anything else can fail, as the real worker opens it
    // first; the runner requires every declared output, also of a failed job.
    if std::fs::write("sandbox.txt", "").is_err() {
        eprintln!("sc-fake-slang: cannot create sandbox.txt");
        return ExitCode::from(2);
    }
    let Ok(bytes) = std::fs::read("bundle.json") else {
        eprintln!("sc-fake-slang: cannot read bundle.json");
        return ExitCode::from(2);
    };
    let Ok(request) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        eprintln!("sc-fake-slang: bundle.json is not JSON");
        return ExitCode::from(2);
    };
    if let Some(text) = header(&request, "sc-fake/exchange.json") {
        let report = header(&request, "sc-fake/sandbox")
            .unwrap_or_else(|| if seccomp { "seccomp\n" } else { "landlock\n" }.to_owned());
        return match std::fs::write("exchange.json", text)
            .and_then(|()| std::fs::write("sandbox.txt", report))
        {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(2),
        };
    }
    match header(&request, "sc-fake/mode").as_deref() {
        Some("crash") => std::process::abort(),
        Some("exit3") => {
            let _ = std::fs::write("exchange.json", "");
            eprintln!("sc-fake-slang: exit3 mode");
            ExitCode::from(3)
        }
        Some("exit4") => {
            let _ = std::fs::write("exchange.json", "");
            eprintln!("sc-fake-slang: exit4 mode");
            ExitCode::from(4)
        }
        Some(m) if m.starts_with("oversize ") => {
            let Ok(n) = m["oversize ".len()..].parse::<u64>() else {
                return ExitCode::from(2);
            };
            match std::fs::File::create("exchange.json")
                .and_then(|f| f.set_len(n))
                .and_then(|()| std::fs::write("sandbox.txt", "landlock\n"))
            {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::from(2),
            }
        }
        _ => {
            eprintln!("sc-fake-slang: no exchange header and no mode header");
            ExitCode::from(2)
        }
    }
}
