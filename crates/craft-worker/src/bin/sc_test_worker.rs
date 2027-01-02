//! A small worker for the tests of `craft-worker`. It uses only the standard library.

use std::io::{Read, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("echo") => {
            let mut buf = Vec::new();
            if std::io::stdin().read_to_end(&mut buf).is_err() {
                return ExitCode::from(2);
            }
            if std::io::stdout().write_all(&buf).is_err() {
                return ExitCode::from(2);
            }
            if let Ok(text) = std::fs::read("in.txt")
                && std::fs::write("out.txt", text).is_err()
            {
                return ExitCode::from(2);
            }
            ExitCode::SUCCESS
        }
        Some("budget") => budget(&args[1..]),
        Some("hang") => {
            if std::fs::write("pid.txt", std::process::id().to_string()).is_err() {
                return ExitCode::from(2);
            }
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        Some("sleep") => loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        },
        Some("hang-child") => {
            let Ok(exe) = std::env::current_exe() else {
                return ExitCode::from(2);
            };
            let Ok(child) = std::process::Command::new(exe).arg("sleep").spawn() else {
                return ExitCode::from(2);
            };
            if std::fs::write("child.txt", child.id().to_string()).is_err()
                || std::fs::write("pid.txt", std::process::id().to_string()).is_err()
            {
                return ExitCode::from(2);
            }
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        Some("crash") => {
            eprintln!("worker is about to crash");
            std::process::abort();
        }
        Some("paths-crash") => {
            // Prints the working directory and an absolute file path under it, then crashes.
            if let Ok(cwd) = std::env::current_dir() {
                eprintln!("cwd {}", cwd.display());
                eprintln!("file {}", cwd.join("data.txt").display());
            }
            std::process::abort();
        }
        Some("exit") => {
            let code = args.get(1).and_then(|s| s.parse::<u8>().ok()).unwrap_or(1);
            ExitCode::from(code)
        }
        Some("env") => {
            let mut vars: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
            vars.sort();
            for v in vars {
                println!("{v}");
            }
            ExitCode::SUCCESS
        }
        Some("version") => {
            println!("test-worker 1");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("unknown mode");
            ExitCode::from(2)
        }
    }
}

/// `budget --conflicts N --work K`: prints `conflicts=N` and exits 10 when `K > N`.
fn budget(args: &[String]) -> ExitCode {
    let mut conflicts: Option<u64> = None;
    let mut work: u64 = 0;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let value = it.next().and_then(|s| s.parse::<u64>().ok());
        match (a.as_str(), value) {
            ("--conflicts", Some(v)) => conflicts = Some(v),
            ("--work", Some(v)) => work = v,
            _ => return ExitCode::from(2),
        }
    }
    let Some(n) = conflicts else {
        return ExitCode::from(2);
    };
    println!("conflicts={n}");
    if work > n {
        ExitCode::from(10)
    } else {
        ExitCode::SUCCESS
    }
}
