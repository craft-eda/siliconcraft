//! The workstation in the browser: `cargo xtask web`.
//!
//! One folder for a static host: the wasm bundle of `sc-ui` (built for `wasm32-unknown-unknown`,
//! bound to the page by the `wasm-bindgen` command line tool of the dev shell), `index.html`, and
//! one folder per design that `sc-ui --export-web` wrote from a checkpoint. The page picks the
//! design with `?design=NAME`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::cmd;

/// The page and the configuration of its static host, below the repository root.
const PAGE: &str = "crates/sc-ui/web";
/// The files of [`PAGE`]: the page, and what a Cloudflare Workers build of the folder reads.
const PAGE_FILES: [&str; 3] = ["index.html", "wrangler.jsonc", ".assetsignore"];
/// The target of the browser build.
const TARGET: &str = "wasm32-unknown-unknown";

/// What `cargo xtask web` does.
#[derive(Debug, clap::Args)]
pub struct Options {
    /// The folder to write.
    #[arg(long, default_value = "target/web")]
    pub out: PathBuf,
    /// A design to export, as NAME=CHECKPOINT (repeat for more).
    #[arg(long = "design", value_parser = parse_design)]
    pub designs: Vec<(String, PathBuf)>,
    /// Only check that the browser build compiles.
    #[arg(long)]
    pub check: bool,
}

/// Reads `NAME=CHECKPOINT`.
///
/// # Errors
/// The text has no `=`, or the name is not made of letters, digits, `-` and `_`.
pub fn parse_design(text: &str) -> Result<(String, PathBuf)> {
    let (name, path) = text
        .split_once('=')
        .with_context(|| format!("`{text}`: expected NAME=CHECKPOINT"))?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("`{name}`: a design name is letters, digits, - and _");
    }
    Ok((name.to_owned(), PathBuf::from(path)))
}

/// The version of the crate `name` that `Cargo.lock` pins.
///
/// # Errors
/// The lock file has no such package.
pub fn locked_version(lock: &str, name: &str) -> Result<String> {
    let mut lines = lock.lines();
    while let Some(l) = lines.next() {
        if l == format!("name = \"{name}\"") {
            let v = lines.next().unwrap_or_default();
            if let Some(v) = v.strip_prefix("version = \"") {
                return Ok(v.trim_end_matches('"').to_owned());
            }
        }
    }
    bail!("Cargo.lock has no package {name}")
}

/// Whether `bytes` hold the text `text`.
fn holds(bytes: &[u8], text: &str) -> bool {
    !text.is_empty() && bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

/// Builds the wasm bundle and binds it to the page, in `app` below `out`.
fn build_app(root: &Path, out: &Path) -> Result<()> {
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).context("Cargo.lock")?;
    let want = locked_version(&lock, "wasm-bindgen")?;
    let have = cmd::output("wasm-bindgen", &["--version"])
        .context("wasm-bindgen is part of the dev shell: run this in `nix develop`")?;
    if have.trim() != format!("wasm-bindgen {want}") {
        bail!(
            "`wasm-bindgen --version` says `{}`, Cargo.lock pins {want}: the command line tool and the crate must be one version",
            have.trim()
        );
    }
    // The folder is public: the messages of a panic name source files, without the folders of
    // this machine.
    let home = std::env::var("HOME").context("HOME")?;
    let cargo_home = std::env::var("CARGO_HOME").unwrap_or_else(|_| format!("{home}/.cargo"));
    let flags = format!(
        "--remap-path-prefix={cargo_home}=cargo --remap-path-prefix={}=siliconcraft",
        root.display()
    );
    cmd::run_with(
        "cargo",
        &[
            "build",
            "--release",
            "--target",
            TARGET,
            "-p",
            "sc-ui",
            "--bin",
            "sc-ui",
        ],
        None,
        &[("CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS", &flags)],
    )?;
    std::fs::create_dir_all(out)?;
    let wasm = root.join(format!("target/{TARGET}/release/sc-ui.wasm"));
    let app = out.join("app");
    cmd::run(
        "wasm-bindgen",
        &[
            "--target",
            "web",
            "--no-typescript",
            "--out-dir",
            &app.display().to_string(),
            &wasm.display().to_string(),
        ],
    )?;
    let bundle = std::fs::read(app.join("sc-ui_bg.wasm")).context("sc-ui_bg.wasm")?;
    for place in [&home, &cargo_home, &root.display().to_string()] {
        if holds(&bundle, place) {
            bail!("the bundle names the folder {place} of this machine");
        }
    }
    Ok(())
}

/// Runs the command.
///
/// # Errors
/// A build, the binding or an export fails, or `wasm-bindgen` is not the version of the lock.
pub fn run(root: &Path, o: &Options) -> Result<()> {
    if o.check {
        return cmd::run(
            "cargo",
            &[
                "check", "--target", TARGET, "-p", "sc-ui", "--bins", "--lib",
            ],
        );
    }
    build_app(root, &o.out)?;
    for f in PAGE_FILES {
        std::fs::copy(root.join(PAGE).join(f), o.out.join(f)).context(f)?;
    }
    if !o.designs.is_empty() {
        // The title says which commit the page and the design are from.
        let commit = cmd::output("git", &["show", "-s", "--format=%h · %cs", "HEAD"])?;
        cmd::run(
            "cargo",
            &[
                "build",
                "--release",
                "-p",
                "sc-ui",
                "-p",
                "siliconcraft",
                "--bin",
                "sc-ui",
                "--bin",
                "siliconcraft",
            ],
        )?;
        let bin = root.join("target/release");
        for (name, checkpoint) in &o.designs {
            let dir = o.out.join(name);
            // A folder of an earlier export would leave files that no index lists.
            if dir.exists() {
                std::fs::remove_dir_all(&dir).with_context(|| dir.display().to_string())?;
            }
            // The export starts `siliconcraft serve` itself.
            cmd::run_with(
                &bin.join("sc-ui").display().to_string(),
                &[
                    "--local",
                    &checkpoint.display().to_string(),
                    "--export-web",
                    &dir.display().to_string(),
                    "--title",
                    &format!("{name} · {}", commit.trim()),
                ],
                None,
                &[("SC_BIN", &bin.join("siliconcraft").display().to_string())],
            )?;
        }
    }
    eprintln!("web: {}", o.out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_design_is_a_name_and_a_checkpoint() {
        assert_eq!(
            parse_design("ibex=/a/b.sckpt").unwrap(),
            ("ibex".to_owned(), PathBuf::from("/a/b.sckpt"))
        );
        assert!(parse_design("ibex").is_err());
        assert!(parse_design("../x=/a").is_err());
        assert!(parse_design("=/a").is_err());
    }

    #[test]
    fn a_folder_is_found_anywhere_in_the_bundle() {
        assert!(holds(b"\0asm/home/me/x.rs\0", "/home/me"));
        assert!(!holds(b"\0asm cargo/registry/x.rs", "/home/me"));
        assert!(!holds(b"abc", ""));
    }

    #[test]
    fn the_locked_version_is_the_line_after_the_name() {
        let lock = "[[package]]\nname = \"wasm-bindgen-shared\"\nversion = \"0.2.1\"\n\n[[package]]\nname = \"wasm-bindgen\"\nversion = \"0.2.129\"\n";
        assert_eq!(locked_version(lock, "wasm-bindgen").unwrap(), "0.2.129");
        assert!(locked_version(lock, "nothing").is_err());
    }
}
