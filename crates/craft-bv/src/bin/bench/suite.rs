//! `bench gen DIR [--seed N]`: writes the suite.

use std::path::Path;

use craft_bv::print::script;

use crate::args::Args;
use crate::families::{build, suite};

pub(crate) fn main(args: &[String]) -> Result<bool, String> {
    let a = Args::new(args, &["seed"])?;
    let [dir] = &a.plain[..] else {
        return Err("usage: bench gen DIR [--seed N]".into());
    };
    let seed: u64 = a.num("seed", 1)?;
    let entries = suite();
    write_suite(Path::new(dir), seed)?;
    println!("{} files, seed {seed}, in {dir}", entries.len());
    Ok(true)
}

/// Writes the suite of a seed into `dir`.
pub(crate) fn write_suite(dir: &Path, seed: u64) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for e in suite() {
        let f = build(&e, seed);
        let text = script(&f.b.a, &f.b.asserts, f.status);
        let path = dir.join(format!("{}.smt2", e.name));
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}
