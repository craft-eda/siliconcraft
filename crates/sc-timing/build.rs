//! Locates the FLUTE lookup tables for `include_bytes!`.
//!
//! `SC_FLUTE_TABLES` names a folder with `POWV9.dat` and `POST9.dat`. `nix develop` sets it to
//! the pinned fetch of `nix/flute-tables.nix`. The tables are never committed. This script
//! fails the build with a message if the variable or a file is missing, so no build ever has
//! empty tables.

use std::path::PathBuf;
use std::process::ExitCode;

const VAR: &str = "SC_FLUTE_TABLES";
const FILES: [(&str, &str); 2] = [
    ("POWV9.dat", "SC_FLUTE_POWV_PATH"),
    ("POST9.dat", "SC_FLUTE_POST_PATH"),
];

fn main() -> ExitCode {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed={VAR}");
    let Some(dir) = std::env::var_os(VAR) else {
        eprintln!(
            "error: {VAR} is not set. It names the folder with the FLUTE tables POWV9.dat and \
             POST9.dat (nix/flute-tables.nix). Build inside `nix develop`."
        );
        return ExitCode::FAILURE;
    };
    for (file, key) in FILES {
        let path = PathBuf::from(&dir).join(file);
        let Some(path_str) = path.to_str() else {
            eprintln!("error: {} is not valid UTF-8", path.display());
            return ExitCode::FAILURE;
        };
        match std::fs::metadata(&path) {
            Ok(m) if m.is_file() && m.len() > 0 => {}
            Ok(_) => {
                eprintln!("error: {path_str} is empty or not a file");
                return ExitCode::FAILURE;
            }
            Err(e) => {
                eprintln!("error: cannot read {path_str} ({VAR}): {e}");
                return ExitCode::FAILURE;
            }
        }
        println!("cargo:rerun-if-changed={path_str}");
        println!("cargo:rustc-env={key}={path_str}");
    }
    ExitCode::SUCCESS
}
