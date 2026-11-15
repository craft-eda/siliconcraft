//! With the feature `highlight`, copies the highlight query that the crate
//! `tree-sitter-systemverilog` ships (`queries/highlights.scm`) into `OUT_DIR`, because the
//! crate does not export it as a constant. The crate is found with `cargo metadata`, so the
//! query is always the one of the version in `Cargo.lock`. Without the feature it does nothing.

use std::path::PathBuf;
use std::process::Command;

fn main() -> Result<(), String> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.lock");
    if std::env::var_os("CARGO_FEATURE_HIGHLIGHT").is_none() {
        return Ok(());
    }
    let var = |name: &str| std::env::var_os(name).ok_or_else(|| format!("{name} is not set"));
    let cargo = var("CARGO")?;
    let manifest = PathBuf::from(var("CARGO_MANIFEST_DIR")?).join("Cargo.toml");
    let out = Command::new(cargo)
        .args([
            "metadata",
            "--format-version=1",
            "--offline",
            "--locked",
            "--all-features",
        ])
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("cannot read the output of cargo metadata: {e}"))?;
    let dir = meta["packages"]
        .as_array()
        .and_then(|p| p.iter().find(|p| p["name"] == "tree-sitter-systemverilog"))
        .and_then(|p| p["manifest_path"].as_str())
        .and_then(|m| PathBuf::from(m).parent().map(PathBuf::from))
        .ok_or("the package tree-sitter-systemverilog is not in the metadata")?;
    let query = dir.join("queries").join("highlights.scm");
    println!("cargo:rerun-if-changed={}", query.display());
    let to = PathBuf::from(var("OUT_DIR")?).join("highlights.scm");
    std::fs::copy(&query, &to).map_err(|e| format!("cannot copy {}: {e}", query.display()))?;
    Ok(())
}
