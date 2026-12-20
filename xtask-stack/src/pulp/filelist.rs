//! The `filelist.f` of a PULP variant and the `read` job made from it.
//!
//! A file list line is a source path, `+incdir+DIR[+DIR...]` or `+define+NAME[=VALUE][+...]`;
//! paths are relative to the variant directory. Any other option is an error, so a new
//! package with a new option is seen. `read` reads only the files it is given, so the
//! headers are the files that the sources reach by `` `include ``, found in the directory of
//! the including file and then in the include directories.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::corpus::Job;

/// The file of the replaced sources, relative to the repository root.
pub(crate) const REPLACE: &str = "bench/corpus/pulp-replace.toml";

/// The folder of the copies, relative to the repository root; the root `CORPUS` of `read`.
pub(crate) const CORPUS_DIR: &str = "bench/corpus";

/// The replaced sources, read at build time.
const REPLACE_TOML: &str = include_str!("../../../bench/corpus/pulp-replace.toml");

/// The file of the replaced sources.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReplaceFile {
    pub(super) replace: Vec<Replace>,
    #[serde(default)]
    pub(super) derived: Vec<Derived>,
}

/// A corpus variant that the package does not have: a variant of the package read with copies
/// of its own (`[[replace]]` entries of this id).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Derived {
    /// `design.variant` of the new variant.
    pub id: String,
    /// The variant of the package it is made from.
    pub base: String,
    /// The description of the manifest.
    pub description: String,
    /// Definitions the flow makes blocks (`design.block`) after `elaborate`; the variant then
    /// runs synthesis only. Without blocks the variant needs `[[replace]]` entries.
    #[serde(default)]
    pub blocks: Vec<String>,
}

/// One source of a variant read from a copy.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Replace {
    /// `design.variant`.
    pub variant: String,
    /// The source in the file list, relative to the package root.
    pub source: String,
    /// The SHA-256 of the source the copy was made from, in hex.
    pub sha256: String,
    /// The copy, relative to `bench/corpus`.
    pub with: String,
    /// Why.
    pub reason: String,
}

/// The replaced sources of the repository.
pub(crate) fn replacements() -> Result<Vec<Replace>> {
    let f: ReplaceFile = toml::from_str(REPLACE_TOML).with_context(|| format!("bad {REPLACE}"))?;
    Ok(f.replace)
}

/// The derived variants of the repository. Each has at least one copy of its own.
///
/// # Errors
/// The file does not parse, or a derived variant has no `[[replace]]` entry.
pub(crate) fn derived() -> Result<Vec<Derived>> {
    let f: ReplaceFile = toml::from_str(REPLACE_TOML).with_context(|| format!("bad {REPLACE}"))?;
    for d in &f.derived {
        if d.blocks.is_empty() && !f.replace.iter().any(|r| r.variant == d.id) {
            bail!(
                "{REPLACE}: derived variant {} has no [[replace]] entry and no blocks",
                d.id
            );
        }
    }
    Ok(f.derived)
}

/// `bytes` as lower case hexadecimal.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Puts the copies of `entries` for the variant `id` in place of their sources in `list`. The
/// package is `pkg`, the copies are under `corpus`. Returns whether a source was replaced.
///
/// # Errors
/// The file list has no such source, or the source has another SHA-256 than the entry.
pub(crate) fn replace_sources(
    list: &mut FileList,
    entries: &[Replace],
    pkg: &Path,
    corpus: &Path,
    id: &str,
) -> Result<bool> {
    replace_sources_of(REPLACE, list, entries, pkg, corpus, id)
}

/// [`replace_sources`] for the table `file` (the name in the messages).
///
/// # Errors
/// As [`replace_sources`].
pub(crate) fn replace_sources_of(
    file: &str,
    list: &mut FileList,
    entries: &[Replace],
    pkg: &Path,
    corpus: &Path,
    id: &str,
) -> Result<bool> {
    let mut replaced = false;
    for r in entries.iter().filter(|r| r.variant == id) {
        let from = join_clean(pkg, &r.source);
        let Some(slot) = list.sources.iter_mut().find(|s| **s == from) else {
            bail!("{file}: {id}: the file list has no {}", r.source);
        };
        let bytes =
            std::fs::read(&from).with_context(|| format!("cannot read {}", from.display()))?;
        let got: String = hex(&Sha256::digest(&bytes));
        if got != r.sha256 {
            bail!(
                "{file}: {id}: {} has the SHA-256 {got}, the copy {} was made from {}; compare the copy with the new source",
                r.source,
                r.with,
                r.sha256
            );
        }
        println!(
            "{id}: {} read from bench/corpus/{}: {}",
            r.source, r.with, r.reason
        );
        *slot = corpus.join(&r.with);
        replaced = true;
    }
    Ok(replaced)
}

/// A parsed file list.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct FileList {
    pub sources: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    pub defines: Vec<String>,
}

/// `base/rel` with `.` and `..` resolved without touching the file system.
pub(crate) fn join_clean(base: &Path, rel: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for c in base.join(rel).components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Parses `text`, the file list of the variant directory `dir`.
pub(crate) fn parse(text: &str, dir: &Path) -> Result<FileList> {
    let mut f = FileList::default();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("+incdir+") {
            for d in rest.split('+').filter(|d| !d.is_empty()) {
                f.include_dirs.push(join_clean(dir, d));
            }
        } else if let Some(rest) = line.strip_prefix("+define+") {
            for d in rest.split('+').filter(|d| !d.is_empty()) {
                f.defines.push(d.to_owned());
            }
        } else if line.starts_with('+') || line.starts_with('-') {
            bail!("filelist.f line {}: unknown option {line:?}", n + 1);
        } else if line.contains(char::is_whitespace) {
            bail!("filelist.f line {}: {line:?} is not one path", n + 1);
        } else {
            f.sources.push(join_clean(dir, line));
        }
    }
    if f.sources.is_empty() {
        bail!("filelist.f has no source");
    }
    Ok(f)
}

/// The names of the `` `include "NAME" `` directives of `text`.
pub(crate) fn includes(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut rest = line;
        while let Some(i) = rest.find("`include") {
            rest = rest[i + "`include".len()..].trim_start();
            let Some(r) = rest.strip_prefix('"') else {
                continue;
            };
            if let Some(end) = r.find('"') {
                out.push(r[..end].to_owned());
                rest = &r[end..];
            }
        }
    }
    out
}

/// The headers that the sources reach, transitively, in the order found. A name found in no
/// directory is left to the frontend, which reports it if the directive is active.
pub(crate) fn headers(list: &FileList) -> Result<Vec<PathBuf>> {
    let sources: BTreeSet<&PathBuf> = list.sources.iter().collect();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut out = Vec::new();
    let mut todo: Vec<PathBuf> = list.sources.clone();
    while let Some(file) = todo.pop() {
        let bytes =
            std::fs::read(&file).with_context(|| format!("cannot read {}", file.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        let here = file.parent().map(Path::to_path_buf).unwrap_or_default();
        for name in includes(&text) {
            let found = std::iter::once(&here)
                .chain(&list.include_dirs)
                .map(|d| join_clean(d, &name))
                .find(|p| p.is_file());
            if let Some(p) = found
                && !sources.contains(&p)
                && seen.insert(p.clone())
            {
                out.push(p.clone());
                todo.push(p);
            }
        }
    }
    Ok(out)
}

/// The `read` and `elaborate` job of a variant: its files under the root `PULP` (the
/// package `pkg`), one compilation unit, the top of the manifest.
pub(crate) fn job(pkg: &Path, list: &FileList, top: &str) -> Result<Job> {
    job_of("PULP", pkg, list, top)
}

/// [`job`] with the files under the root `root_name` (the package `pkg`).
pub(crate) fn job_of(root_name: &str, pkg: &Path, list: &FileList, top: &str) -> Result<Job> {
    Ok(Job {
        sources: list.sources.clone(),
        headers: headers(list)?,
        include_dirs: list.include_dirs.clone(),
        defines: list.defines.clone(),
        roots: vec![format!("{root_name}={}", pkg.display())],
        unit: "single".to_owned(),
        top: vec![top.to_owned()],
        parameters: Vec::new(),
        library: None,
        vhdl_library: None,
        knobs: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_source_is_the_copy_and_a_changed_source_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let (pkg, corpus) = (tmp.path().join("pkg"), tmp.path().join("corpus"));
        std::fs::create_dir_all(pkg.join("d/support")).unwrap();
        std::fs::write(pkg.join("d/support/s.sv"), "module s; endmodule\n").unwrap();
        let hash: String = hex(&Sha256::digest(b"module s; endmodule\n"));
        let entry = |sha256: &str, source: &str| Replace {
            variant: "d.v".to_owned(),
            source: source.to_owned(),
            sha256: sha256.to_owned(),
            with: "d-s.sv".to_owned(),
            reason: "r".to_owned(),
        };
        let list = || FileList {
            sources: vec![pkg.join("d/a.sv"), pkg.join("d/support/s.sv")],
            ..FileList::default()
        };
        let mut l = list();
        assert!(
            replace_sources(
                &mut l,
                &[entry(&hash, "d/support/s.sv")],
                &pkg,
                &corpus,
                "d.v"
            )
            .unwrap()
        );
        assert_eq!(l.sources, [pkg.join("d/a.sv"), corpus.join("d-s.sv")]);
        // Another variant keeps the package source.
        let mut l = list();
        assert!(
            !replace_sources(
                &mut l,
                &[entry(&hash, "d/support/s.sv")],
                &pkg,
                &corpus,
                "d.w"
            )
            .unwrap()
        );
        assert_eq!(l, list());
        let e = replace_sources(
            &mut list(),
            &[entry("00", "d/support/s.sv")],
            &pkg,
            &corpus,
            "d.v",
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains(&format!(
                "d.v: d/support/s.sv has the SHA-256 {hash}, the copy d-s.sv was made from 00"
            )),
            "{e}"
        );
        let e = replace_sources(
            &mut list(),
            &[entry(&hash, "d/other.sv")],
            &pkg,
            &corpus,
            "d.v",
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("d.v: the file list has no d/other.sv"), "{e}");
        // The messages name the table the rows come from.
        let e = replace_sources_of(
            "t.toml",
            &mut list(),
            &[entry(&hash, "d/other.sv")],
            &pkg,
            &corpus,
            "d.v",
        )
        .unwrap_err()
        .to_string();
        assert_eq!(e, "t.toml: d.v: the file list has no d/other.sv");
        let e = replace_sources_of(
            "t.toml",
            &mut list(),
            &[entry("00", "d/support/s.sv")],
            &pkg,
            &corpus,
            "d.v",
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.starts_with("t.toml: d.v: d/support/s.sv has the SHA-256"),
            "{e}"
        );
    }

    /// The copy of the CVA6 memory stubs: `tc_sram` of 512 bits is four columns of 128 bits, and
    /// column `k` takes bits `128k` up of the data and the byte enables `16k` up, the enables of
    /// exactly its own bytes.
    #[test]
    fn the_cva6_columns_take_their_own_bytes_and_enables() {
        let r = replacements().unwrap();
        let e = r.iter().find(|r| r.variant == "cva6.default").unwrap();
        let text =
            std::fs::read_to_string(crate::xtask_dir().join("..").join(CORPUS_DIR).join(&e.with))
                .unwrap();
        let split = &text[text.find("module cva6_tc_sram_split512").unwrap()..];
        assert!(split.contains("input  logic [0:0][511:0]           wdata_i,"));
        assert!(split.contains("input  logic [0:0][63:0]            be_i,"));
        assert!(split.contains("output logic [0:0][511:0]           rdata_o"));
        assert_eq!(split.matches("tc_sram_blackbox #(").count(), 4);
        assert_eq!(split.matches(".DataWidth   (32'd128),").count(), 4);
        assert_eq!(split.matches(".ByteWidth   (32'd8),").count(), 4);
        for k in 0..4_u32 {
            let column = &split[split.find(&format!(") i_column{k} (")).unwrap()..];
            let column = &column[..column.find(");").unwrap()];
            let (lo, hi) = (128 * k, 128 * k + 127);
            assert!(
                column.contains(&format!(".wdata_i (wdata_i[0][{hi}:{lo}])")),
                "{column}"
            );
            assert!(
                column.contains(&format!(".rdata_o (rdata_o[0][{hi}:{lo}])")),
                "{column}"
            );
            // 16 enables of 8 bits: the 128 bits of this column and no other.
            let (be_lo, be_hi) = (16 * k, 16 * k + 15);
            assert_eq!((be_hi - be_lo + 1) * 8, hi - lo + 1);
            assert_eq!(be_lo * 8, lo);
            assert!(
                column.contains(&format!(".be_i    (be_i[0][{be_hi}:{be_lo}])")),
                "{column}"
            );
            for shared in ["clk_i", "rst_ni", "req_i", "we_i", "addr_i"] {
                assert!(
                    column.contains(&format!(".{shared:<7} ({shared})")),
                    "{column}"
                );
            }
        }
        // `tc_sram` takes the columns for 512 bits, one port and 8-bit bytes only.
        assert!(text.contains(
            "if (DataWidth == 32'd512 && NumPorts == 32'd1 && ByteWidth == 32'd8) begin : gen_split512"
        ));
        assert!(e.reason.contains("256 x 128"));
    }

    /// The copy of the CVA6 memory stubs of `cva6.narrow`: every `tc_sram` of one port and 8-bit
    /// bytes is columns of 16 bits, column `k` with bits `16k` up of the data and the enables
    /// `2k` and `2k+1`, the enables of exactly its own bytes, padded with zeros above the memory;
    /// clock, reset, request, write enable and address shared.
    #[test]
    fn the_cva6_narrow_columns_take_their_own_bytes_and_enables() {
        let r = replacements().unwrap();
        let e = r.iter().find(|r| r.variant == "cva6.narrow").unwrap();
        assert_eq!(e.source, "cva6/support/tc_sram_stubs.sv");
        let text =
            std::fs::read_to_string(crate::xtask_dir().join("..").join(CORPUS_DIR).join(&e.with))
                .unwrap();
        assert!(
            text.contains("if (NumPorts == 32'd1 && ByteWidth == 32'd8) begin : gen_columns16")
        );
        let split = &text[text.find("module cva6_tc_sram_columns16").unwrap()..];
        assert!(split.contains("parameter int unsigned BeWidth   = (DataWidth + 32'd7) / 32'd8,"));
        assert!(split.contains("parameter int unsigned Columns   = (DataWidth + 32'd15) / 32'd16"));
        // The padded buses: 16 bits and 2 enables a column, zero-extended from the memory.
        assert!(split.contains("typedef logic [16*Columns-1:0] data_pad_t;"));
        assert!(split.contains("typedef logic [2*Columns-1:0]  be_pad_t;"));
        assert!(split.contains("assign wdata_pad  = data_pad_t'(wdata_i[0]);"));
        assert!(split.contains("assign be_pad     = be_pad_t'(be_i[0]);"));
        assert!(split.contains("assign rdata_o[0] = rdata_pad[DataWidth-1:0];"));
        assert_eq!(split.matches("tc_sram_blackbox #(").count(), 1);
        let column = &split[split.find("for (genvar k = 0; k < Columns; k++)").unwrap()..];
        let column = &column[..column.find("  end\n").unwrap()];
        assert!(column.contains(".DataWidth   (32'd16),"), "{column}");
        assert!(column.contains(".ByteWidth   (32'd8),"), "{column}");
        // Two enables of 8 bits each: the 16 bits of this column and no other.
        assert!(
            column.contains(".wdata_i (wdata_pad[16*k +: 16])"),
            "{column}"
        );
        assert!(
            column.contains(".rdata_o (rdata_pad[16*k +: 16])"),
            "{column}"
        );
        assert!(column.contains(".be_i    (be_pad[2*k +: 2])"), "{column}");
        for shared in ["clk_i", "rst_ni", "req_i", "we_i", "addr_i"] {
            assert!(
                column.contains(&format!(".{shared:<7} ({shared})")),
                "{column}"
            );
        }
        // The variant exists only by this copy, made from `cva6.default`.
        let d = derived().unwrap();
        let n = d.iter().find(|d| d.id == "cva6.narrow").unwrap();
        assert_eq!(n.base, "cva6.default");
        assert!(e.reason.contains("256 x 16"));
    }

    #[test]
    fn paths_resolve_against_the_variant_directory() {
        let dir = Path::new("/p/ibex/variants/minimal");
        let f = parse(
            "+incdir+../../main/rtl\n+define+A+B=1\n\n// c\n../../main/rtl/a.sv\nwrap.sv\n",
            dir,
        )
        .unwrap();
        assert_eq!(
            f,
            FileList {
                sources: vec![
                    PathBuf::from("/p/ibex/main/rtl/a.sv"),
                    PathBuf::from("/p/ibex/variants/minimal/wrap.sv")
                ],
                include_dirs: vec![PathBuf::from("/p/ibex/main/rtl")],
                defines: vec!["A".into(), "B=1".into()],
            }
        );
    }

    #[test]
    fn unknown_options_and_empty_lists_are_errors() {
        let dir = Path::new("/p");
        let e = parse("a.sv\n-f other.f\n", dir).unwrap_err();
        assert_eq!(
            e.to_string(),
            "filelist.f line 2: unknown option \"-f other.f\""
        );
        let e = parse("+libext+.v\n", dir).unwrap_err();
        assert_eq!(
            e.to_string(),
            "filelist.f line 1: unknown option \"+libext+.v\""
        );
        let e = parse("a.sv b.sv\n", dir).unwrap_err();
        assert_eq!(
            e.to_string(),
            "filelist.f line 1: \"a.sv b.sv\" is not one path"
        );
        let e = parse("+define+X\n", dir).unwrap_err();
        assert_eq!(e.to_string(), "filelist.f has no source");
    }

    #[test]
    fn includes_are_found_in_directives_only() {
        let text = "`include \"a.svh\"\n// `include \"b.svh\"\n`include `MACRO\n  `include  \"d/e.svh\" `include \"f.svh\"\n";
        // A commented directive is still listed: the reader keeps it only if the file exists.
        assert_eq!(includes(text), ["a.svh", "b.svh", "d/e.svh", "f.svh"]);
    }

    #[test]
    fn headers_follow_includes_transitively_and_skip_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        std::fs::create_dir_all(d.join("inc/sub")).unwrap();
        std::fs::write(
            d.join("top.sv"),
            "`include \"sub/a.svh\"\n`include \"top.sv\"\n`include \"missing.svh\"\n",
        )
        .unwrap();
        std::fs::write(d.join("inc/sub/a.svh"), "`include \"b.svh\"\n").unwrap();
        std::fs::write(d.join("inc/sub/b.svh"), "// leaf\n").unwrap();
        let list = FileList {
            sources: vec![d.join("top.sv")],
            include_dirs: vec![d.join("inc")],
            defines: vec![],
        };
        assert_eq!(
            headers(&list).unwrap(),
            [d.join("inc/sub/a.svh"), d.join("inc/sub/b.svh")]
        );
    }
}
