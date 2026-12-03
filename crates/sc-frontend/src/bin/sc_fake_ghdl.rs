//! A stand-in for the GHDL worker, for tests and CI. It uses only the standard library and
//! `serde_json`.
//!
//! It requires the arguments `--request bundle.json --out exchange.json` and exits with
//! code 2 on anything else. It reads `bundle.json` (`sc-ghdl-request` v1) and looks for
//! sources by logical path:
//! - `sc-fake/exchange.vhd`: its text is written as the exchange and the exit code is 0.
//! - `sc-fake/mode.vhd` with the text `crash`: the process aborts.
//! - `sc-fake/mode.vhd` with the text `exit3`: an empty exchange is written and exit code is 3.
//! - `sc-fake/mode.vhd` with the text `exit4`: exit code is 4 (sandbox unavailable).
//!
//! With none of these, it exits with code 2 and writes nothing.

use std::process::ExitCode;

fn source(request: &serde_json::Value, path: &str) -> Option<String> {
    request
        .get("sources")?
        .as_array()?
        .iter()
        .find(|s| s.get("path").and_then(serde_json::Value::as_str) == Some(path))?
        .get("text")?
        .as_str()
        .map(str::to_owned)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args != ["--request", "bundle.json", "--out", "exchange.json"] {
        eprintln!("sc-fake-ghdl: expected `--request bundle.json --out exchange.json`");
        return ExitCode::from(2);
    }
    let Ok(bytes) = std::fs::read("bundle.json") else {
        eprintln!("sc-fake-ghdl: cannot read bundle.json");
        return ExitCode::from(2);
    };
    let Ok(request) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        eprintln!("sc-fake-ghdl: bundle.json is not JSON");
        return ExitCode::from(2);
    };
    if request.get("format").and_then(serde_json::Value::as_str) != Some("sc-ghdl-request") {
        eprintln!("sc-fake-ghdl: unexpected bundle format");
        return ExitCode::from(2);
    }
    if let Some(text) = source(&request, "sc-fake/exchange.vhd") {
        return match std::fs::write("exchange.json", text) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(2),
        };
    }
    match source(&request, "sc-fake/mode.vhd").as_deref() {
        Some("crash") => std::process::abort(),
        Some("exit3") => {
            let _ = std::fs::write("exchange.json", "");
            eprintln!("sc-fake-ghdl: exit3 mode");
            ExitCode::from(3)
        }
        Some("exit4") => {
            let _ = std::fs::write("exchange.json", "");
            eprintln!("sc-fake-ghdl: exit4 mode");
            ExitCode::from(4)
        }
        _ => {
            eprintln!("sc-fake-ghdl: no exchange source and no mode source");
            ExitCode::from(2)
        }
    }
}
