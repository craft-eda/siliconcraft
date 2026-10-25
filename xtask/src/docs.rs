//! The documentation site in `docs/site` (Starlight). The pages under
//! `reference/` are generated from repository files and code, never edited by
//! hand, and ignored by git.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Arg, Command, Subcommand};

use crate::{cmd, labels};

#[derive(Subcommand, Clone, Copy, Default)]
pub enum Action {
    /// Write the generated reference pages (the default).
    #[default]
    Generate,
    /// Generate, install packages from the lock file and build the static site.
    Build,
    /// Generate and start the development server.
    Serve,
}

/// Astro sends usage data unless told not to.
const NO_TELEMETRY: &[(&str, &str)] = &[("ASTRO_TELEMETRY_DISABLED", "1")];

pub fn run(root: &Path, action: Action, cli: &Command) -> Result<()> {
    generate(root, cli)?;
    let site = site_dir(root);
    let site = site.to_string_lossy();
    match action {
        Action::Generate => Ok(()),
        Action::Build => {
            cmd::run(
                "pnpm",
                &[
                    "--dir",
                    &site,
                    "install",
                    "--frozen-lockfile",
                    "--prefer-offline",
                ],
            )?;
            cmd::run_with("pnpm", &["--dir", &site, "build"], None, NO_TELEMETRY)
        }
        Action::Serve => {
            cmd::run(
                "pnpm",
                &[
                    "--dir",
                    &site,
                    "install",
                    "--frozen-lockfile",
                    "--prefer-offline",
                ],
            )?;
            cmd::run_with("pnpm", &["--dir", &site, "dev"], None, NO_TELEMETRY)
        }
    }
}

fn site_dir(root: &Path) -> PathBuf {
    root.join("docs/site")
}

fn generate(root: &Path, cli: &Command) -> Result<()> {
    let out = site_dir(root).join("src/content/docs/reference");
    std::fs::create_dir_all(&out).with_context(|| format!("cannot create {}", out.display()))?;
    let read = |rel: &str| {
        std::fs::read_to_string(root.join(rel)).with_context(|| format!("cannot read {rel}"))
    };
    let pages = [
        ("glossary.md", glossary_page(&read("GLOSSARY.md")?)),
        ("commands.md", commands_page(cli)),
        ("labels.md", labels_page(&read(".github/labels.tsv")?)?),
    ];
    for (name, text) in pages {
        let path = out.join(name);
        std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

/// The front matter and the note that start every generated page.
fn header(title: &str, source: &str) -> String {
    format!(
        "---\ntitle: {title}\n---\n\nThis page is generated from `{source}`. Do not edit it.\n\n"
    )
}

/// The glossary page: `GLOSSARY.md` without its top-level heading.
fn glossary_page(text: &str) -> String {
    let body = text
        .lines()
        .skip_while(|l| l.starts_with("# ") || l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    format!("{}{body}\n", header("Glossary", "GLOSSARY.md"))
}

/// The command reference, rendered from the clap command tree.
fn commands_page(cli: &Command) -> String {
    let mut out = header("Command reference", "xtask/src");
    if let Some(about) = cli.get_about() {
        let _ = writeln!(out, "{about}\n");
    }
    out.push_str("Run every command as `cargo xtask <command>`.\n\n");
    for sub in cli.get_subcommands().filter(|s| s.get_name() != "help") {
        render_command(&mut out, sub, "cargo xtask", 2);
    }
    out
}

fn render_command(out: &mut String, cmd: &Command, prefix: &str, depth: usize) {
    let path = format!("{prefix} {}", cmd.get_name());
    let hashes = "#".repeat(depth.min(6));
    let _ = writeln!(out, "{hashes} `{path}`\n");
    if let Some(about) = cmd.get_about() {
        let _ = writeln!(out, "{about}\n");
    }
    let args: Vec<&Arg> = cmd
        .get_arguments()
        .filter(|a| !matches!(a.get_id().as_str(), "help" | "version"))
        .collect();
    if !args.is_empty() {
        out.push_str("Arguments:\n\n");
        for arg in args {
            let help = arg.get_help().map(ToString::to_string).unwrap_or_default();
            let _ = writeln!(out, "- `{}`: {help}", arg_label(arg));
        }
        out.push('\n');
    }
    for sub in cmd.get_subcommands().filter(|s| s.get_name() != "help") {
        render_command(out, sub, &path, depth + 1);
    }
}

fn arg_label(arg: &Arg) -> String {
    let value = arg
        .get_value_names()
        .and_then(|v| v.first())
        .map_or_else(|| arg.get_id().as_str().to_uppercase(), ToString::to_string);
    if arg.is_positional() {
        return format!("<{value}>");
    }
    let mut parts = Vec::new();
    if let Some(s) = arg.get_short() {
        parts.push(format!("-{s}"));
    }
    if let Some(l) = arg.get_long() {
        parts.push(format!("--{l}"));
    }
    let mut label = parts.join(", ");
    if arg.get_action().takes_values() {
        let _ = write!(label, " <{value}>");
    }
    label
}

/// Escapes text for a Markdown table cell that may hold inline HTML.
fn escape(text: &str) -> String {
    text.replace('|', "\\|").replace('<', "&lt;")
}

/// The label table with a colour swatch per row.
fn labels_page(text: &str) -> Result<String> {
    let mut out = header("Labels", ".github/labels.tsv");
    out.push_str("| Label | Colour | Description |\n|---|---|---|\n");
    for l in labels::parse(text)? {
        let _ = writeln!(
            out,
            "| `{}` | <span style=\"display:inline-block;width:1em;height:1em;vertical-align:middle;border:1px solid #888;border-radius:3px;background:#{}\"></span> `{}` | {} |",
            l.name,
            l.color,
            l.color,
            escape(&l.description)
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};

    use super::*;

    #[derive(Parser)]
    #[command(about = "Demo tool")]
    struct Demo {
        #[command(subcommand)]
        command: Sub,
    }

    #[derive(Subcommand)]
    enum Sub {
        /// Sync things.
        Sync {
            /// Also delete extras.
            #[arg(long)]
            prune: bool,
            /// Where to look.
            #[arg(short, long)]
            dir: Option<String>,
            /// Input file.
            file: String,
        },
        /// Manage a thing.
        Thing {
            #[command(subcommand)]
            action: Inner,
        },
    }

    #[derive(Subcommand)]
    enum Inner {
        /// Start it.
        Start,
    }

    #[test]
    fn glossary_drops_title_and_adds_front_matter() {
        let page = glossary_page("# Glossary\n\nIntro.\n\n| A | B |\n|---|---|\n| x | y |\n");
        assert!(page.starts_with("---\ntitle: Glossary\n---\n"));
        assert!(page.contains("generated from `GLOSSARY.md`"));
        assert!(!page.contains("\n# Glossary"));
        assert!(page.contains("Intro.\n\n| A | B |\n|---|---|\n| x | y |\n"));
    }

    #[test]
    fn commands_cover_subcommands_and_arguments() {
        let page = commands_page(&Demo::command());
        assert!(page.starts_with("---\ntitle: Command reference\n---\n"));
        assert!(page.contains("Demo tool"));
        assert!(page.contains("## `cargo xtask sync`"));
        assert!(page.contains("Sync things"));
        assert!(page.contains("- `--prune`: Also delete extras"));
        assert!(page.contains("- `-d, --dir <DIR>`: Where to look"));
        assert!(page.contains("- `<FILE>`: Input file"));
        assert!(page.contains("### `cargo xtask thing start`"));
        assert!(!page.contains("`--help`"));
    }

    #[test]
    fn labels_have_swatches() {
        let page = labels_page("# h\nA-db\tf7e101\tArea: a | b\n").unwrap_or_default();
        assert!(page.starts_with("---\ntitle: Labels\n---\n"));
        assert!(page.contains("`A-db`"));
        assert!(page.contains("background:#f7e101"));
        assert!(page.contains("Area: a \\| b"));
        let page = labels_page("A-db\tf7e101\tuses <b>\n").unwrap_or_default();
        assert!(page.contains("uses &lt;b>"));
    }

    #[test]
    fn labels_page_rejects_bad_input() {
        assert!(labels_page("A-db\tzzz\tx\n").is_err());
    }
}
