//! The reference tools of the harness: the binary of a tool from its environment variable of
//! `nix develop .#ref`, and a Tcl script run by `OpenSTA` or `OpenROAD`. They are only ever run
//! as separate processes, never linked.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The binary of `tool`, from its environment variable.
pub(crate) fn binary(name: &str, var: &str, rel: &str) -> Result<PathBuf> {
    let root = std::env::var_os(var)
        .with_context(|| format!("{var} is not set (run inside `nix develop .#ref`)"))?;
    let bin = Path::new(&root).join(rel);
    if !bin.is_file() {
        bail!("{name}: {} does not exist", bin.display());
    }
    Ok(bin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_variable_is_named() {
        let e = binary("OpenSTA", "SC_NO_SUCH_TOOL_VARIABLE", "bin/sta")
            .unwrap_err()
            .to_string();
        assert!(e.contains("SC_NO_SUCH_TOOL_VARIABLE is not set"), "{e}");
    }
}
