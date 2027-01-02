//! Lint table check: the lint tables of the crates with an unsafe exception (craft-mmap,
//! craft-alloc-probe for the counting allocator of reader tests, and sc-gpu for the device calls)
//! equal the workspace table, except for that exception.

use std::path::Path;

use anyhow::{Context, Result, bail};
use toml::{Table, Value};

/// Lints that these crates set on top of the workspace table, because they hold audited
/// `unsafe` blocks. All must be `deny`.
const EXTRA: [(&str, &str); 3] = [
    ("rust", "unsafe_op_in_unsafe_fn"),
    ("clippy", "undocumented_unsafe_blocks"),
    ("clippy", "multiple_unsafe_ops_per_block"),
];

/// The crates with the unsafe exception.
const CRATES: [&str; 3] = ["craft-mmap", "craft-alloc-probe", "sc-gpu"];

pub fn check(root: &Path) -> Result<()> {
    test_targets(root)?;
    let workspace = read(&root.join("Cargo.toml"))?;
    let workspace_lints = workspace
        .get("workspace")
        .and_then(|w| w.get("lints"))
        .and_then(Value::as_table)
        .context("Cargo.toml has no [workspace.lints]")?;
    let mut total = 0;
    for name in CRATES {
        let krate = read(&root.join(format!("crates/{name}/Cargo.toml")))?;
        let krate_lints = krate
            .get("lints")
            .and_then(Value::as_table)
            .with_context(|| format!("crates/{name}/Cargo.toml has no [lints] table"))?;
        let drift = drift(name, workspace_lints, krate_lints);
        for d in &drift {
            eprintln!("lints: {d}");
        }
        total += drift.len();
    }
    if total > 0 {
        bail!("{total} lint table difference(s)");
    }
    eprintln!("lints: ok");
    Ok(())
}

/// A crate with `autotests = false` must name every integration test source in a `[[test]]`
/// entry: each `tests/*.rs` and each `tests/<dir>/main.rs`. A file that no entry names is never
/// built, so its tests would silently not run.
pub fn test_targets(root: &Path) -> Result<()> {
    let mut missing = Vec::new();
    let mut dirs = vec![
        root.join("xtask"),
        root.join("xtask-cloud"),
        root.join("xtask-stack"),
    ];
    if let Ok(rd) = std::fs::read_dir(root.join("crates")) {
        dirs.extend(rd.filter_map(Result::ok).map(|e| e.path()));
    }
    dirs.sort();
    for dir in dirs {
        missing.extend(unnamed_tests(&dir)?);
    }
    for m in &missing {
        eprintln!("tests: {m} is not named by a [[test]] entry (autotests = false)");
    }
    if !missing.is_empty() {
        bail!("{} test file(s) without a [[test]] entry", missing.len());
    }
    eprintln!("tests: ok");
    Ok(())
}

/// The test sources of the package in `dir` that no `[[test]]` path names; empty when the
/// package keeps `autotests` on or has no manifest.
fn unnamed_tests(dir: &Path) -> Result<Vec<String>> {
    let manifest = dir.join("Cargo.toml");
    if !manifest.is_file() {
        return Ok(Vec::new());
    }
    let table = read(&manifest)?;
    let off = table
        .get("package")
        .and_then(|p| p.get("autotests"))
        .and_then(Value::as_bool)
        == Some(false);
    if !off {
        return Ok(Vec::new());
    }
    let named: Vec<std::path::PathBuf> = table
        .get("test")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("path").and_then(Value::as_str))
        .map(|p| dir.join(p))
        .collect();
    let mut sources = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir.join("tests")) else {
        return Ok(Vec::new());
    };
    for entry in rd {
        let path = entry?.path();
        if path.is_file() && path.extension().is_some_and(|e| e == "rs") {
            sources.push(path);
        } else if path.join("main.rs").is_file() {
            sources.push(path.join("main.rs"));
        }
    }
    sources.sort();
    Ok(sources
        .into_iter()
        .filter(|s| !named.contains(s))
        .map(|s| s.display().to_string())
        .collect())
}

/// The text that the manifest folder check looks for, split so that this file does not match.
const COMPILED_MANIFEST_DIR: &str = concat!("env!(\"CARGO_", "MANIFEST_DIR\")");

/// No Rust source in the workspace may use the compile-time manifest folder. A test binary
/// that the build cache restores from a build in another checkout keeps the folder compiled
/// into it, so such a test would read (and bless) the files of that checkout. Tests read `CARGO_MANIFEST_DIR` at run time
/// (`std::env::var`), which cargo and nextest set for the test process. There is no exception.
pub fn manifest_dir(root: &Path) -> Result<()> {
    let mut hits = Vec::new();
    for top in [
        "crates",
        "xtask",
        "xtask-cloud",
        "xtask-stack",
        "workers",
        "fuzz",
        "bench",
    ] {
        rust_files(&root.join(top), &mut hits)?;
    }
    hits.sort();
    for h in &hits {
        eprintln!(
            "manifest dir: {h} uses the compile-time manifest folder; read CARGO_MANIFEST_DIR at run time"
        );
    }
    if !hits.is_empty() {
        bail!(
            "{} file(s) use the compile-time manifest folder",
            hits.len()
        );
    }
    eprintln!("manifest dir: ok");
    Ok(())
}

/// Appends the `.rs` files under `dir` (not `target`) that contain [`COMPILED_MANIFEST_DIR`].
fn rust_files(dir: &Path, hits: &mut Vec<String>) -> Result<()> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in rd {
        let path = entry?.path();
        if path.is_dir() {
            if path
                .file_name()
                .is_some_and(|n| n != "target" && n != "node_modules")
            {
                rust_files(&path, hits)?;
            }
        } else if path.extension().is_some_and(|e| e == "rs")
            && std::fs::read_to_string(&path).is_ok_and(|t| t.contains(COMPILED_MANIFEST_DIR))
        {
            hits.push(path.display().to_string());
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<Table> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    text.parse()
        .with_context(|| format!("invalid {}", path.display()))
}

/// Lists every difference between the two lint tables.
fn drift(crate_name: &str, workspace: &Table, krate: &Table) -> Vec<String> {
    let mut out = Vec::new();
    let empty = Table::new();
    let deny = Value::String("deny".into());
    for group in ["rust", "clippy"] {
        let ws = workspace
            .get(group)
            .and_then(Value::as_table)
            .unwrap_or(&empty);
        let kr = krate.get(group).and_then(Value::as_table).unwrap_or(&empty);
        for (name, want) in ws {
            let want = if (group, name.as_str()) == ("rust", "unsafe_code") {
                &deny
            } else {
                want
            };
            match kr.get(name) {
                None => out.push(format!("{group}.{name} is missing in {crate_name}")),
                Some(got) if got != want => {
                    out.push(format!(
                        "{group}.{name} is {got} in {crate_name}, want {want}"
                    ));
                }
                Some(_) => {}
            }
        }
        for name in kr.keys() {
            if !ws.contains_key(name) && !EXTRA.contains(&(group, name.as_str())) {
                out.push(format!("{group}.{name} is only in {crate_name}"));
            }
        }
        for (_, name) in EXTRA.iter().filter(|(g, _)| *g == group) {
            if kr.get(*name) != Some(&deny) {
                out.push(format!("{group}.{name} must be \"deny\" in {crate_name}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    fn parse(s: &str) -> Table {
        s.parse().unwrap()
    }

    const WS: &str = r#"
        [rust]
        unsafe_code = "forbid"
        unused = { level = "deny", priority = -1 }
        [clippy]
        unwrap_used = "deny"
    "#;
    const GOOD: &str = r#"
        [rust]
        unsafe_code = "deny"
        unsafe_op_in_unsafe_fn = "deny"
        unused = { level = "deny", priority = -1 }
        [clippy]
        unwrap_used = "deny"
        undocumented_unsafe_blocks = "deny"
        multiple_unsafe_ops_per_block = "deny"
    "#;

    #[test]
    fn a_source_with_the_compile_time_manifest_folder_is_found() {
        let tmp = tempfile::tempdir().unwrap();
        let tests = tmp.path().join("crates/c/tests/it");
        std::fs::create_dir_all(&tests).unwrap();
        std::fs::write(
            tests.join("good.rs"),
            "fn f() { std::env::var(\"CARGO_MANIFEST_DIR\"); }\n",
        )
        .unwrap();
        assert!(manifest_dir(tmp.path()).is_ok());
        std::fs::write(
            tests.join("bad.rs"),
            format!("fn f() {{ {COMPILED_MANIFEST_DIR}; }}\n"),
        )
        .unwrap();
        let err = manifest_dir(tmp.path()).unwrap_err();
        assert!(err.to_string().contains("1 file(s)"), "{err}");
    }

    #[test]
    fn the_workspace_has_no_compile_time_manifest_folder() {
        manifest_dir(&crate::workspace_root()).unwrap();
    }

    #[test]
    fn matching_tables_have_no_drift() {
        let d = drift("craft-mmap", &parse(WS), &parse(GOOD));
        assert_eq!(d, Vec::<String>::new());
    }

    #[test]
    fn missing_changed_and_extra_lints_are_reported() {
        let bad = r#"
            [rust]
            unsafe_code = "forbid"
            unsafe_op_in_unsafe_fn = "deny"
            unused = { level = "warn", priority = -1 }
            [clippy]
            todo = "deny"
            undocumented_unsafe_blocks = "deny"
            multiple_unsafe_ops_per_block = "deny"
        "#;
        let d = drift("craft-mmap", &parse(WS), &parse(bad));
        assert_eq!(
            d,
            [
                r#"rust.unsafe_code is "forbid" in craft-mmap, want "deny""#,
                r#"rust.unused is { level = "warn", priority = -1 } in craft-mmap, want { level = "deny", priority = -1 }"#,
                "clippy.unwrap_used is missing in craft-mmap",
                "clippy.todo is only in craft-mmap",
            ]
        );
    }

    #[test]
    fn unsafe_lints_are_required_and_must_deny() {
        let missing = GOOD
            .replace("unsafe_op_in_unsafe_fn = \"deny\"", "")
            .replace(
                "multiple_unsafe_ops_per_block = \"deny\"",
                "multiple_unsafe_ops_per_block = \"warn\"",
            );
        let d = drift("craft-mmap", &parse(WS), &parse(&missing));
        assert_eq!(
            d,
            [
                r#"rust.unsafe_op_in_unsafe_fn must be "deny" in craft-mmap"#,
                r#"clippy.multiple_unsafe_ops_per_block must be "deny" in craft-mmap"#,
            ]
        );
    }

    #[test]
    fn real_tables_match() {
        let root = crate::xtask_dir().join("..");
        check(&root).unwrap();
    }

    fn package(autotests: bool, tests: &[&str], files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut m = String::from("[package]\nname = \"x\"\n");
        if autotests {
            m.push_str("autotests = false\n");
        }
        for t in tests {
            let _ = writeln!(m, "[[test]]\nname = \"t\"\npath = \"{t}\"");
        }
        std::fs::write(dir.path().join("Cargo.toml"), m).unwrap();
        for f in files {
            let p = dir.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        dir
    }

    #[test]
    fn unnamed_test_sources_are_reported_with_their_path() {
        let d = package(
            true,
            &["tests/it/main.rs"],
            &[
                "tests/it/main.rs",
                "tests/it/a.rs",
                "tests/stray.rs",
                "tests/other/main.rs",
            ],
        );
        let got = unnamed_tests(d.path()).unwrap();
        let p = |f: &str| d.path().join(f).display().to_string();
        assert_eq!(got, [p("tests/other/main.rs"), p("tests/stray.rs")]);
    }

    #[test]
    fn named_sources_and_automatic_tests_pass() {
        let d = package(true, &["tests/a.rs"], &["tests/a.rs"]);
        assert_eq!(unnamed_tests(d.path()).unwrap(), Vec::<String>::new());
        let d = package(false, &[], &["tests/a.rs"]);
        assert_eq!(unnamed_tests(d.path()).unwrap(), Vec::<String>::new());
    }
}
