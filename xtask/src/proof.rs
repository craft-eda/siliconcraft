//! The formally proved crates ([`CRATES`]): the translation of `src/proved.rs` to Lean by Charon and
//! Aeneas, the check of the proof by Lean, and the digests that tie both to the source.
//!
//! [`check`] needs no tool and runs in `cargo xtask ci --light`. It compares the files of each crate
//! with its digests, which [`Action::Prove`] writes after the proof held, so a change of the source,
//! the translation, the proof or a pin without a new proof fails there. The other two need the shell
//! `.#proof` and run each night.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};

/// A crate with a formally proved module `src/proved.rs` and its Lean package in `lean/`.
#[derive(Debug, PartialEq, Eq)]
pub struct Proof {
    /// The crate, and the name of its folder.
    name: &'static str,
    /// The Lean library. Its folder has the translation `Proved.lean` and the theorems
    /// `Theorems.lean`.
    library: &'static str,
    /// The namespace of the translation. Two translations that one proof uses need two names.
    namespace: &'static str,
    /// The proved crates whose Lean package this one uses. Their files are files of this proof too.
    uses: &'static [&'static str],
}

/// The proved crates.
const CRATES: &[Proof] = &[
    Proof {
        name: "craft-lrat",
        library: "ScLrat",
        namespace: "proved",
        uses: &[],
    },
    Proof {
        name: "craft-blast",
        library: "ScBlast",
        namespace: "blast",
        uses: &["craft-lrat"],
    },
];

/// The pins of Aeneas with Charon, and of Lean, for all crates.
const PINS: &[&str] = &["nix/aeneas.nix", "nix/lean-aeneas.nix"];

/// The packages that the Lean packages of all crates use, Mathlib among them: `packagesDir` in their
/// `lakefile.toml`.
const PACKAGES: &str = "target/lean-packages";

impl Proof {
    /// The crates of [`Self::uses`].
    fn used(&self) -> impl Iterator<Item = &'static Self> {
        CRATES.iter().filter(|c| self.uses.contains(&c.name))
    }

    /// The Lake package.
    fn lean(&self) -> String {
        format!("crates/{}/lean", self.name)
    }

    /// The proved source, in its folder.
    fn source(&self) -> String {
        format!("crates/{}/src/proved.rs", self.name)
    }

    /// The translation of it.
    fn translation(&self) -> String {
        format!("{}/{}/Proved.lean", self.lean(), self.library)
    }

    /// One line for each file of [`inputs`]: its blake3 digest, two spaces and its path.
    fn digests(&self) -> String {
        format!("{}/proved.b3", self.lean())
    }

    /// The files of the proof that are not Lean sources.
    fn fixed(&self) -> Vec<String> {
        let lean = self.lean();
        let own = ["lakefile.toml", "lake-manifest.json", "lean-toolchain"];
        std::iter::once(self.source())
            .chain(own.iter().map(|f| format!("{lean}/{f}")))
            .chain(PINS.iter().map(|f| (*f).to_owned()))
            .collect()
    }
}

/// The commands. Both need `./dev .#proof`.
#[derive(Clone, Subcommand)]
pub enum Action {
    /// Translate `src/proved.rs` to Lean and compare the result with the translation in the
    /// repository.
    Extract(Options),
    /// Check the proof with Lean, and that the digests of its files are current.
    Prove(Options),
}

#[derive(Clone, Args)]
pub struct Options {
    /// Write the translation, and with `prove` the digests when the proof holds.
    #[arg(long)]
    write: bool,
    /// One crate instead of all proved ones.
    #[arg(value_name = "CRATE")]
    name: Option<String>,
}

/// The crates that the command is for.
fn select(name: Option<&str>) -> Result<Vec<&'static Proof>> {
    let found: Vec<_> = CRATES
        .iter()
        .filter(|c| name.is_none_or(|n| n == c.name))
        .collect();
    if found.is_empty() {
        let names: Vec<&str> = CRATES.iter().map(|c| c.name).collect();
        bail!(
            "`{}` is not a proved crate; these are: {}",
            name.unwrap_or_default(),
            names.join(", ")
        );
    }
    Ok(found)
}

/// Runs a command.
pub fn run(root: &Path, action: &Action) -> Result<()> {
    match action {
        Action::Extract(o) => {
            for c in select(o.name.as_deref())? {
                extract(root, c, o.write)?;
            }
        }
        Action::Prove(o) => {
            for c in select(o.name.as_deref())? {
                if o.write {
                    extract(root, c, true)?;
                }
                prove(root, c)?;
                if o.write {
                    let path = c.digests();
                    fs::write(root.join(&path), render(&digests(root, c)?))?;
                    eprintln!("proof: wrote {path}");
                } else {
                    check_crate(root, c)?;
                }
            }
        }
    }
    Ok(())
}

/// The step of `cargo xtask ci`: the files of each proof have the digests of the last proof.
pub fn check(root: &Path) -> Result<()> {
    CRATES.iter().try_for_each(|c| check_crate(root, c))
}

fn check_crate(root: &Path, c: &Proof) -> Result<()> {
    let found = digests(root, c)?;
    let path = c.digests();
    let text = fs::read_to_string(root.join(&path)).with_context(|| format!("read {path}"))?;
    let changed = differences(&parse(&path, &text)?, &found);
    ensure!(
        changed.is_empty(),
        "the proof of {0} was not checked for these files: {1}\nrun `./dev .#proof cargo xtask \
         proof prove --write {0}` and commit the result",
        c.name,
        changed.join(", ")
    );
    eprintln!(
        "proof: {}: {} files as they were proved",
        c.name,
        found.len()
    );
    Ok(())
}

/// The files that the proof rests on: [`Proof::fixed`] and every Lean file of the package.
fn inputs(root: &Path, c: &Proof) -> Result<Vec<String>> {
    let mut files = c.fixed();
    let mut folders = vec![c.lean()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(root.join(&folder)).with_context(|| format!("read {folder}"))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = format!("{folder}/{name}");
            if entry.file_type()?.is_dir() {
                // The output of Lake.
                if name != ".lake" {
                    folders.push(path);
                }
            } else if Path::new(&name).extension().is_some_and(|e| e == "lean") {
                files.push(path);
            }
        }
    }
    for used in c.used() {
        files.extend(inputs(root, used)?);
    }
    Ok(files)
}

/// The digest of each input by its path.
fn digests(root: &Path, c: &Proof) -> Result<BTreeMap<String, String>> {
    inputs(root, c)?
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

/// Reads the digests of the file `path`.
fn parse(path: &str, text: &str) -> Result<BTreeMap<String, String>> {
    text.lines()
        .map(|l| {
            let (d, f) = l
                .split_once("  ")
                .with_context(|| format!("{path}: no digest and path in `{l}`"))?;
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
fn extract(root: &Path, c: &Proof, write: bool) -> Result<()> {
    let (source, translation) = (c.source(), c.translation());
    let bin = tool("SC_AENEAS")?;
    let out = tempfile::tempdir()?;
    let llbc = out.path().join("proved.llbc");
    // The file is a crate of its own here, so the translation shows that it uses nothing else of
    // the package. It runs in the folder of the file: the path is in the comments of the result.
    succeed(
        "charon",
        Command::new(bin.join("charon"))
            .current_dir(root.join(&source).parent().unwrap_or(root))
            .args(["rustc", "--preset=aeneas", "--dest-file"])
            .arg(&llbc)
            .args(["--", "--crate-type", "lib", "--crate-name", c.namespace])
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
    no_axiom(&source, &new)?;
    let path = root.join(&translation);
    if write {
        if fs::read_to_string(&path).ok().as_deref() != Some(&new) {
            fs::write(&path, new)?;
            eprintln!("proof: wrote {translation}");
        }
        return Ok(());
    }
    ensure!(
        fs::read_to_string(&path)? == new,
        "{translation} is not the translation of {source}: run `./dev .#proof cargo xtask proof \
         prove --write {}`",
        c.name
    );
    eprintln!("proof: {translation} is the translation of {source}");
    Ok(())
}

/// A library function without a model is an `axiom` in the translation.
fn no_axiom(source: &str, translation: &str) -> Result<()> {
    if let Some(line) = translation.lines().find(|l| l.starts_with("axiom ")) {
        bail!("{source} uses something that Aeneas has no model of: `{line}`");
    }
    Ok(())
}

/// The folders that git must not look above when Lake runs it. Lake runs git in the folder of each
/// package. Without this, a package folder that is no repository of its own makes git find
/// ours, and Lake sets the address of its `origin`.
fn git_ceiling(root: &Path, c: &Proof) -> Result<std::ffi::OsString> {
    let names = std::iter::once(c.name).chain(c.uses.iter().copied());
    let above = names.map(|name| root.join("crates").join(name));
    Ok(std::env::join_paths(above.chain([root.join(PACKAGES)]))?)
}

/// Builds the Lean package. The axioms of each theorem are checked in `Theorems.lean`.
fn prove(root: &Path, c: &Proof) -> Result<()> {
    let bin = tool("SC_AENEAS_LEAN")?;
    let lean = root.join(c.lean());
    let ceiling = git_ceiling(root, c)?;
    let lake = |args: &[&str]| {
        let mut lake = Command::new(bin.join("lake"));
        let mut path = bin.clone().into_os_string();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        // With `CI` the Lean library of Aeneas does not compile its tactics to machine code.
        lake.current_dir(&lean)
            .args(args)
            .env("PATH", path)
            .env("CI", "1")
            .env("GIT_CEILING_DIRECTORIES", &ceiling);
        lake
    };
    // Mathlib as its project built it. Without this, Lake builds it, which takes hours.
    if !root.join(PACKAGES).join("mathlib/.lake/build/lib").is_dir() {
        succeed("lake exe cache get", &mut lake(&["exe", "cache", "get"]))?;
        // It puts the small packages that Mathlib uses here, whatever `packagesDir` is. Lake does
        // not look here and builds them in `PACKAGES`.
        let unused = lean.join(".lake/packages");
        if unused.is_dir() {
            fs::remove_dir_all(&unused)?;
        }
    }
    succeed("lake build", &mut lake(&["build"]))?;
    // Lake gives the olean of a file that did not change. The theorems are checked again each time.
    let theorems = format!("{}/Theorems.lean", c.library);
    succeed("lean", &mut lake(&["env", "lean", &theorems]))?;
    eprintln!("proof: the theorems of {}/{theorems} hold", c.lean());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: &Proof = &CRATES[0];

    /// Git in a folder of the Lean package finds no repository around it, but one of its own.
    #[test]
    fn lake_does_not_reach_our_repository() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let lean = root.join(C.lean());
        let package = root.join(PACKAGES).join("p");
        fs::create_dir_all(&lean).unwrap();
        fs::create_dir_all(&package).unwrap();
        let git = |at: &Path, args: &[&str], ceiling: bool| {
            let mut c = Command::new("git");
            c.current_dir(at).args(args).env_remove("GIT_DIR");
            if ceiling {
                c.env("GIT_CEILING_DIRECTORIES", git_ceiling(&root, C).unwrap());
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
        let root = format!("{}/{}.lean", C.lean(), C.library);
        for f in C.fixed().into_iter().chain([C.translation(), root]) {
            let path = dir.path().join(&f);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, f).unwrap();
        }
        fs::create_dir_all(dir.path().join(C.lean()).join(".lake/build")).unwrap();
        fs::write(dir.path().join(C.lean()).join(".lake/build/A.lean"), "").unwrap();
        fs::write(
            dir.path().join(C.digests()),
            render(&digests(dir.path(), C).unwrap()),
        )
        .unwrap();
        dir
    }

    fn refusal(dir: &tempfile::TempDir) -> String {
        format!("{:#}", check_crate(dir.path(), C).unwrap_err())
    }

    #[test]
    fn files_as_they_were_proved_pass() {
        let dir = tree();
        check_crate(dir.path(), C).unwrap();
        // What Lake makes is not part of it.
        fs::write(dir.path().join(C.lean()).join(".lake/build/A.lean"), "x").unwrap();
        check_crate(dir.path(), C).unwrap();
    }

    #[test]
    fn a_changed_file_fails() {
        for f in C.fixed().into_iter().chain([C.translation()]) {
            let dir = tree();
            fs::write(dir.path().join(&f), "another").unwrap();
            assert!(refusal(&dir).contains(&f), "{f}");
        }
    }

    #[test]
    fn a_new_or_a_deleted_lean_file_fails() {
        let dir = tree();
        fs::write(dir.path().join(C.lean()).join("ScLrat/New.lean"), "").unwrap();
        assert!(refusal(&dir).contains("ScLrat/New.lean"));
        let dir = tree();
        fs::remove_file(dir.path().join(C.translation())).unwrap();
        assert!(refusal(&dir).contains(&C.translation()));
    }

    #[test]
    fn digests_that_are_missing_or_broken_fail() {
        let dir = tree();
        fs::write(dir.path().join(C.digests()), "no digest\n").unwrap();
        assert!(refusal(&dir).contains("no digest and path"));
        fs::write(dir.path().join(C.digests()), "").unwrap();
        assert!(refusal(&dir).contains(&C.source()));
        fs::remove_file(dir.path().join(C.digests())).unwrap();
        assert!(refusal(&dir).contains(&C.digests()));
    }

    #[test]
    fn an_axiom_in_the_translation_fails() {
        no_axiom("proved.rs", "def a := 1\n/-- axiom b -/\n").unwrap();
        let e = no_axiom("proved.rs", "def a := 1\naxiom b\n").unwrap_err();
        assert!(e.to_string().contains("axiom b"));
    }

    /// The theorems of a crate rest on the files of the crates it uses.
    #[test]
    fn a_used_crate_is_part_of_the_proof() {
        let root = crate::workspace_root();
        for c in CRATES {
            let files = inputs(&root, c).unwrap();
            for used in c.uses {
                let source = format!("crates/{used}/src/proved.rs");
                assert!(files.contains(&source), "{}", c.name);
            }
            assert_eq!(c.used().count(), c.uses.len(), "{}", c.name);
        }
    }

    #[test]
    fn an_unknown_crate_is_refused_with_the_known_ones() {
        assert_eq!(select(None).unwrap().len(), CRATES.len());
        assert_eq!(select(Some(C.name)).unwrap(), [C]);
        let e = select(Some("craft-db")).unwrap_err().to_string();
        assert!(e.contains("`craft-db`") && e.contains(C.name), "{e}");
    }

    /// The packages are in one folder, so all crates need the same ones, and the same Lean.
    #[test]
    fn all_crates_have_the_same_pins_and_packages() {
        let manifest = std::env::var_os("CARGO_MANIFEST_DIR").unwrap();
        let root = Path::new(&manifest).parent().unwrap();
        let read = |c: &Proof, f: &str| fs::read_to_string(root.join(c.lean()).join(f)).unwrap();
        let packages = |c: &Proof| {
            let mut v: serde_json::Value =
                serde_json::from_str(&read(c, "lake-manifest.json")).unwrap();
            let mut packages = v["packages"].take();
            // A used package of ours has a path and no pin.
            packages
                .as_array_mut()
                .unwrap()
                .retain(|p| p["type"] != "path");
            for p in packages.as_array_mut().unwrap() {
                p.as_object_mut().unwrap().remove("inherited");
            }
            packages
        };
        for c in CRATES {
            assert_eq!(read(c, "lean-toolchain"), read(C, "lean-toolchain"));
            assert_eq!(packages(c), packages(C), "{}", c.name);
            let line = format!("packagesDir = \"../../../{PACKAGES}\"\n");
            assert!(read(c, "lakefile.toml").contains(&line), "{}", c.name);
        }
    }
}
