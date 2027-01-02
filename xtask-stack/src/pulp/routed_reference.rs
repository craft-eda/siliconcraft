//! The committed reference run of a routed `ibex.minimal` (`bench/reference/ibex-routed/`):
//! the routed DEF, the netlist, the SDC and the `OpenRCX` SPEF of the reference flow, kept
//! compressed. The checks of corners, parasitics and power read them as plain files.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// The folder of the reference run in the repository, from the root of `xtask-stack`.
const FOLDER: &str = "../bench/reference/ibex-routed";

/// The files of the reference run. A name with the suffix `.zst` is stored compressed.
const FILES: [&str; 4] = [
    "routed.def.zst",
    "netlist.v.zst",
    "flow.sdc",
    "routed-openrcx.spef.zst",
];

/// Decompresses the reference run into a new temporary folder and returns it; the plain files
/// have the names without `.zst`. The folder is removed when the returned value is dropped.
///
/// # Errors
/// A stored file that is missing or is not valid zstd data, or a folder that cannot be made.
pub(crate) fn bench_reference_ibex_routed() -> Result<tempfile::TempDir> {
    let from = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR")
            .context("CARGO_MANIFEST_DIR is not set (run under cargo)")?,
    )
    .join(FOLDER);
    let to = tempfile::Builder::new()
        .prefix("ibex-routed-")
        .tempdir()
        .context("cannot make a temporary folder")?;
    for name in FILES {
        let src = from.join(name);
        let file =
            std::fs::File::open(&src).with_context(|| format!("cannot read {}", src.display()))?;
        let stored = name.strip_suffix(".zst");
        let plain = to.path().join(stored.unwrap_or(name));
        let dst = std::fs::File::create(&plain)
            .with_context(|| format!("cannot write {}", plain.display()))?;
        if stored.is_some() {
            zstd::stream::copy_decode(std::io::BufReader::new(file), dst)
                .with_context(|| format!("cannot decompress {}", src.display()))?;
        } else {
            std::io::copy(
                &mut std::io::BufReader::new(file),
                &mut std::io::BufWriter::new(dst),
            )?;
        }
    }
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_db::Db;
    use sc_io::def::{self, LoadOptions};

    /// The instances of the netlist and the routed nets of the DEF, as the README gives them.
    const INSTS: u32 = 39098;
    const ROUTED_NETS: usize = 16021;

    /// The folder goes away with its value, so a test run leaves nothing behind.
    #[test]
    fn the_folder_is_removed_with_its_value() {
        let folder = bench_reference_ibex_routed().unwrap();
        let path = folder.path().to_owned();
        assert!(path.join("routed.def").is_file());
        drop(folder);
        assert!(!path.exists(), "{} is left behind", path.display());
    }

    /// The routed reference run reads with our Verilog and DEF readers without an error, and
    /// the DEF routes the number of nets the README states.
    #[test]
    fn ibex_routed_reference_reads() {
        let folder = bench_reference_ibex_routed().unwrap();
        let dir = folder.path();
        let libs = crate::timing::design::sky130().unwrap();
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libs).unwrap();
        let _ = t.commit("libs");

        let text = std::fs::read(dir.join("netlist.v")).unwrap();
        let (netlist, nd) = craft_verilog::read(&text, "netlist.v").unwrap();
        assert!(
            nd.iter()
                .all(|d| d.severity() != craft_api::diag::Severity::Error),
            "{nd:#?}"
        );
        let mut t = db.begin();
        let (summary, ld) =
            sc_io::verilog::load(&[netlist], Some("ibex_minimal_synth"), &mut t).unwrap();
        assert!(
            ld.iter()
                .all(|d| d.severity() != craft_api::diag::Severity::Error),
            "{ld:#?}"
        );
        let _ = t.commit("read_verilog");
        assert_eq!(summary.insts, INSTS, "instances of the netlist");

        let text = std::fs::read(dir.join("routed.def")).unwrap();
        let (mut parsed, rd) = sc_def::read(&text, "routed.def").unwrap();
        assert!(
            rd.iter()
                .all(|d| d.severity() != craft_api::diag::Severity::Error),
            "{rd:#?}"
        );
        let routed = parsed
            .nets
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|n| !n.wiring.is_empty())
            .count();
        let mut t = db.begin();
        let (_, dd) = def::load(
            &mut parsed,
            LoadOptions {
                require_placed: true,
                file_nets_win: false,
                skip_unknown_site_rows: false,
                scratch: None,
            },
            &mut t,
        )
        .unwrap();
        assert!(
            dd.iter()
                .all(|d| d.severity() != craft_api::diag::Severity::Error),
            "{dd:#?}"
        );
        let _ = t.commit("read_def");
        assert_eq!(routed, ROUTED_NETS, "routed nets of the DEF");
        assert_eq!(
            parsed.components.len(),
            INSTS as usize,
            "components of the DEF"
        );
    }
}
