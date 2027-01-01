//! The formal proof of `crates/sc-lrat`: the translation of `src/proved.rs` to Lean by Charon and
//! Aeneas, the check of the proof by Lean, and the digests that tie both to the source.
//!
//! [`check`] needs no tool and runs in `cargo xtask ci --light`. It compares the files with the
//! digests in [`DIGESTS`], which [`Action::Prove`] writes after the proof held, so a change of the
//! source, the translation, the proof or a pin without a new proof fails there. The other two need
//! the shell `.#proof` and run each night.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;

/// The Lake package.
const LEAN: &str = "crates/sc-lrat/lean";
/// The proved source, in its folder.
const SOURCE: &str = "crates/sc-lrat/src/proved.rs";
/// The translation of it.
const TRANSLATION: &str = "crates/sc-lrat/lean/ScLrat/Proved.lean";
/// One line for each file of [`inputs`]: its blake3 digest, two spaces and its path.
const DIGESTS: &str = "crates/sc-lrat/lean/proved.b3";
/// The files of the proof that are not Lean sources.
const FIXED: &[&str] = &[
    SOURCE,
    "crates/sc-lrat/lean/lakefile.toml",
    "crates/sc-lrat/lean/lake-manifest.json",
    "crates/sc-lrat/lean/lean-toolchain",
    "nix/aeneas.nix",
    "nix/lean-aeneas.nix",
];

/// The commands. Both need `./dev .#proof`.
#[derive(Clone, Copy, Subcommand)]
pub enum Action {
    /// Translate `crates/sc-lrat/src/proved.rs` to Lean and compare the result with the
    /// translation in the repository.
    Extract {
        /// Write the translation instead.
        #[arg(long)]
        write: bool,
    },
    /// Check the proof of `sc-lrat` with Lean, and that the digests of its files are current.
    Prove {
        /// Write the translation first, and the digests when the proof holds.
        #[arg(long)]
        write: bool,
    },
}

/// Runs a command.
pub fn run(root: &Path, action: Action) -> Result<()> {
    match action {
        Action::Extract { write } => extract(root, write),
        Action::Prove { write } => {
            if write {
                extract(root, true)?;
            }
            prove(root)?;
            if write {
                fs::write(root.join(DIGESTS), render(&digests(root)?))?;
                eprintln!("lrat: wrote {DIGESTS}");
                return Ok(());
            }
            check(root)
        }
    }
}

/// The step of `cargo xtask ci`: the files of the proof have the digests of the last proof.
pub fn check(root: &Path) -> Result<()> {
    let found = digests(root)?;
    let text = fs::read_to_string(root.join(DIGESTS)).with_context(|| format!("read {DIGESTS}"))?;
    let changed = differences(&parse(&text)?, &found);
    ensure!(
        changed.is_empty(),
        "the proof of sc-lrat was not checked for these files: {}\nrun `./dev .#proof cargo xtask \
         lrat prove --write` and commit the result",
        changed.join(", ")
    );
    eprintln!("lrat: {} files as they were proved", found.len());
    Ok(())
}

/// The files that the proof rests on: [`FIXED`] and every Lean file of the package.
fn inputs(root: &Path) -> Result<Vec<String>> {
    let mut files: Vec<String> = FIXED.iter().map(|f| (*f).to_owned()).collect();
    let mut folders = vec![LEAN.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(root.join(&folder)).with_context(|| format!("read {folder}"))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = format!("{folder}/{name}");
            if entry.file_type()?.is_dir() {
                // The dependencies and the output of Lake. Their commits are in the manifest.
                if name != ".lake" {
                    folders.push(path);
                }
            } else if Path::new(&name).extension().is_some_and(|e| e == "lean") {
                files.push(path);
            }
        }
    }
    Ok(files)
}

/// The digest of each input by its path.
fn digests(root: &Path) -> Result<BTreeMap<String, String>> {
    inputs(root)?
        .into_iter()
        .map(|f| {
            let bytes = fs::read(root.join(&f)).with_context(|| format!("read {f}"))?;
            Ok((f, blake3::hash(&bytes).to_hex().to_string()))
        })
        .collect()
}

fn render(digests: &BTreeMap<String, String>) -> String {
    digests.iter().fold(String::new(), |mut s, (f, d)| {
        let _ = writeln!(s, "{d}  {f}");
        s
    })
}

fn parse(text: &str) -> Result<BTreeMap<String, String>> {
    text.lines()
        .map(|l| {
            let (d, f) = l
                .split_once("  ")
                .with_context(|| format!("{DIGESTS}: no digest and path in `{l}`"))?;
            Ok((f.to_owned(), d.to_owned()))
        })
        .collect()
}

/// The paths with another digest, or in one table only.
fn differences(
    recorded: &BTreeMap<String, String>,
    found: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut v: Vec<String> = recorded
        .keys()
        .chain(found.keys())
        .filter(|f| recorded.get(*f) != found.get(*f))
        .cloned()
        .collect();
    v.sort();
    v.dedup();
    v
}

/// The folder of a tool, from the variable that the shell `.#proof` sets.
fn tool(variable: &str) -> Result<PathBuf> {
    let Some(path) = std::env::var_os(variable) else {
        bail!("{variable} is not set: run this command with `./dev .#proof`");
    };
    Ok(PathBuf::from(path).join("bin"))
}

fn succeed(what: &str, command: &mut Command) -> Result<()> {
    let status = command.status().with_context(|| format!("start {what}"))?;
    ensure!(status.success(), "{what} failed ({status})");
    Ok(())
}

/// Translates the source, and writes the translation or compares it with the one in the tree.
fn extract(root: &Path, write: bool) -> Result<()> {
    let bin = tool("SC_AENEAS")?;
    let out = tempfile::tempdir()?;
    let llbc = out.path().join("proved.llbc");
    // The file is a crate of its own here, so the translation shows that it uses nothing else of
    // `sc-lrat`. It runs in the folder of the file: the path is in the comments of the result.
    succeed(
        "charon",
        Command::new(bin.join("charon"))
            .current_dir(root.join(SOURCE).parent().unwrap_or(root))
            .args(["rustc", "--preset=aeneas", "--dest-file"])
            .arg(&llbc)
            .args(["--", "--crate-type", "lib", "--crate-name", "proved"])
            .args(["--edition", "2024", "proved.rs"]),
    )?;
    succeed(
        "aeneas",
        Command::new(bin.join("aeneas"))
            .args(["-backend", "lean", "-loops-no-rec", "-no-progress-bar"])
            .args(["-warnings-as-errors", "-dest"])
            .arg(out.path())
            .arg(&llbc),
    )?;
    let new = fs::read_to_string(out.path().join("Proved.lean"))?;
    no_axiom(&new)?;
    let path = root.join(TRANSLATION);
    if write {
        if fs::read_to_string(&path).ok().as_deref() != Some(&new) {
            fs::write(&path, new)?;
            eprintln!("lrat: wrote {TRANSLATION}");
        }
        return Ok(());
    }
    ensure!(
        fs::read_to_string(&path)? == new,
        "{TRANSLATION} is not the translation of {SOURCE}: run `./dev .#proof cargo xtask lrat \
         prove --write`"
    );
    eprintln!("lrat: {TRANSLATION} is the translation of {SOURCE}");
    Ok(())
}

/// A library function without a model is an `axiom` in the translation.
fn no_axiom(translation: &str) -> Result<()> {
    if let Some(line) = translation.lines().find(|l| l.starts_with("axiom ")) {
        bail!("{SOURCE} uses something that Aeneas has no model of: `{line}`");
    }
    Ok(())
}

/// The folders that git must not look above when Lake runs it. Lake runs git in the folder of each
/// package. Without this, a package folder that is no repository of its own makes git find
/// ours, and Lake sets the address of its `origin`.
fn git_ceiling(lean: &Path) -> Result<std::ffi::OsString> {
    let above = lean.parent().context("the Lean package has no parent")?;
    Ok(std::env::join_paths([
        above.to_path_buf(),
        lean.join(".lake/packages"),
    ])?)
}

/// Builds the Lean package. The axioms of each theorem are checked in `ScLrat/Theorems.lean`.
fn prove(root: &Path) -> Result<()> {
    let bin = tool("SC_AENEAS_LEAN")?;
    let lean = root.join(LEAN);
    let ceiling = git_ceiling(&lean)?;
    let lake = |args: &[&str]| {
        let mut c = Command::new(bin.join("lake"));
        let mut path = bin.clone().into_os_string();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        // With `CI` the Lean library of Aeneas does not compile its tactics to machine code.
        c.current_dir(&lean)
            .args(args)
            .env("PATH", path)
            .env("CI", "1")
            .env("GIT_CEILING_DIRECTORIES", &ceiling);
        c
    };
    // Mathlib as its project built it. Without this, Lake builds it, which takes hours.
    if !lean.join(".lake/packages/mathlib/.lake/build/lib").is_dir() {
        succeed("lake exe cache get", &mut lake(&["exe", "cache", "get"]))?;
    }
    succeed("lake build", &mut lake(&["build"]))?;
    // Lake gives the olean of a file that did not change. The theorems are checked again each time.
    succeed("lean", &mut lake(&["env", "lean", "ScLrat/Theorems.lean"]))?;
    eprintln!("lrat: the theorems of {LEAN}/ScLrat/Theorems.lean hold");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Git in a folder of the Lean package finds no repository around it, but one of its own.
    #[test]
    fn lake_does_not_reach_our_repository() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let lean = root.join(LEAN);
        let package = lean.join(".lake/packages/p");
        fs::create_dir_all(&package).unwrap();
        let git = |at: &Path, args: &[&str], ceiling: bool| {
            let mut c = Command::new("git");
            c.current_dir(at).args(args).env_remove("GIT_DIR");
            if ceiling {
                c.env("GIT_CEILING_DIRECTORIES", git_ceiling(&lean).unwrap());
            }
            c.output().unwrap().status.success()
        };
        let find = ["rev-parse", "--show-toplevel"];
        assert!(git(&root, &["init", "-q"], false));
        for at in [&lean, &package] {
            assert!(git(at, &find, false), "{}", at.display());
            assert!(!git(at, &find, true), "{}", at.display());
        }
        assert!(git(&package, &["init", "-q"], false));
        assert!(git(&package, &find, true));
    }

    /// A tree with the files of the proof and the digests of them.
    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for f in FIXED
            .iter()
            .copied()
            .chain([TRANSLATION, "crates/sc-lrat/lean/ScLrat.lean"])
        {
            let path = dir.path().join(f);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, f).unwrap();
        }
        fs::create_dir_all(dir.path().join(LEAN).join(".lake/packages")).unwrap();
        fs::write(dir.path().join(LEAN).join(".lake/packages/A.lean"), "").unwrap();
        fs::write(
            dir.path().join(DIGESTS),
            render(&digests(dir.path()).unwrap()),
        )
        .unwrap();
        dir
    }

    fn refusal(dir: &tempfile::TempDir) -> String {
        format!("{:#}", check(dir.path()).unwrap_err())
    }

    #[test]
    fn files_as_they_were_proved_pass() {
        let dir = tree();
        check(dir.path()).unwrap();
        // What Lake makes is not part of it.
        fs::write(dir.path().join(LEAN).join(".lake/packages/A.lean"), "x").unwrap();
        check(dir.path()).unwrap();
    }

    #[test]
    fn a_changed_file_fails() {
        for f in FIXED.iter().copied().chain([TRANSLATION]) {
            let dir = tree();
            fs::write(dir.path().join(f), "another").unwrap();
            assert!(refusal(&dir).contains(f), "{f}");
        }
    }

    #[test]
    fn a_new_or_a_deleted_lean_file_fails() {
        let dir = tree();
        fs::write(dir.path().join(LEAN).join("ScLrat/New.lean"), "").unwrap();
        assert!(refusal(&dir).contains("ScLrat/New.lean"));
        let dir = tree();
        fs::remove_file(dir.path().join(TRANSLATION)).unwrap();
        assert!(refusal(&dir).contains(TRANSLATION));
    }

    #[test]
    fn digests_that_are_missing_or_broken_fail() {
        let dir = tree();
        fs::write(dir.path().join(DIGESTS), "no digest\n").unwrap();
        assert!(refusal(&dir).contains("no digest and path"));
        fs::write(dir.path().join(DIGESTS), "").unwrap();
        assert!(refusal(&dir).contains(SOURCE));
        fs::remove_file(dir.path().join(DIGESTS)).unwrap();
        assert!(refusal(&dir).contains(DIGESTS));
    }

    #[test]
    fn an_axiom_in_the_translation_fails() {
        no_axiom("def a := 1\n/-- axiom b -/\n").unwrap();
        let e = no_axiom("def a := 1\naxiom b\n").unwrap_err();
        assert!(e.to_string().contains("axiom b"));
    }
}
