//! The `filelist.f` of a PULP variant and the `rtl.read` job made from it.
//!
//! A file list line is a source path, `+incdir+DIR[+DIR...]` or `+define+NAME[=VALUE][+...]`;
//! paths are relative to the variant directory. Any other option is an error, so a new
//! package with a new option is seen. `rtl.read` reads only the files it is given, so the
//! headers are the files that the sources reach by `` `include ``, found in the directory of
//! the including file and then in the include directories.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::corpus::Job;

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

/// The `rtl.read` and `synth.elaborate` job of a variant: its files under the root `PULP` (the
/// package `pkg`), one compilation unit, the top of the manifest.
pub(crate) fn job(pkg: &Path, list: &FileList, top: &str) -> Result<Job> {
    Ok(Job {
        sources: list.sources.clone(),
        headers: headers(list)?,
        include_dirs: list.include_dirs.clone(),
        defines: list.defines.clone(),
        roots: vec![format!("PULP={}", pkg.display())],
        unit: "single".to_owned(),
        top: vec![top.to_owned()],
        parameters: Vec::new(),
        library: None,
        knobs: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
