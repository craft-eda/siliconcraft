//! The documentation site in `docs/site` (Starlight). The pages under
//! `reference/` are generated from repository files and code, never edited by
//! hand, and ignored by git.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Arg, Command, Subcommand};
use sc_db::checkpoint::format::{
    ALIGN, CHUNK_ROWS, ElemKind, FieldDoc, HEADER_FIELDS, HEADER_LEN, MANIFEST_FIELDS,
    SCHEMA_VERSION, SECTION_FIELDS,
};
use sc_db::checkpoint::sections::SECTIONS;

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
        ("checkpoint-format.md", checkpoint_page()),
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

/// The checkpoint format reference, rendered from the format tables in `sc-db`.
fn checkpoint_page() -> String {
    let mut out = header("Checkpoint format", "crates/sc-db/src/checkpoint");
    let _ = write!(
        out,
        "Schema version: {SCHEMA_VERSION}\n\n\
A checkpoint is one file: a {HEADER_LEN}-byte header, the section data, then the manifest. \
All numbers are little-endian. Each section starts at a multiple of {ALIGN} bytes, so it can \
be mapped and read in place. A section is split into chunks of {CHUNK_ROWS} elements, and \
every chunk has its own blake3 hash.\n\n\
Three hashes protect a file. The chunk hash covers the bytes of one chunk. The manifest hash, \
stored in the header, covers the whole manifest, so it covers every chunk hash. The checkpoint \
hash, stored first in the manifest, names the input of the step that made the file. It covers \
the input checkpoint hash, the command and step path, the schema version and the semantic \
knobs, but not the tool version.\n\n\
The reader checks the header and the manifest when it opens a file. It checks each chunk \
against its hash the first time the chunk is read. A bad chunk gives an error that names the \
section and the chunk. A bad manifest names the manifest. A wrong magic gives a \
not-a-checkpoint error. Another schema version gives a version error that names both versions. \
Any other bad header or padding byte gives a malformed-file error.\n\n\
A file that this session did not write is copied first, and the copy is mapped. Later changes \
to the original cannot change what the session reads.\n\n\
A checkpoint keeps IDs exactly as they are, with no compaction. It stores the full names \
column and the high-water marks. It does not store absolute epochs, generation counters, undo \
history or library tables.\n\n\
A file with an older schema version is rejected with a hint to run `db.migrate`. A file with a \
newer version is rejected.\n\n"
    );
    fields_table(&mut out, "Header", HEADER_FIELDS);
    fields_table(&mut out, "Manifest", MANIFEST_FIELDS);
    fields_table(&mut out, "Section entry", SECTION_FIELDS);
    out.push_str("## Element type codes\n\n| Code | Element type |\n|---|---|\n");
    for k in ElemKind::ALL {
        let _ = writeln!(out, "| {} | `{}` |", k as u8, escape(k.name()));
    }
    out.push('\n');
    out.push_str(
        "## Sections\n\nThe manifest lists these sections, sorted by name.\n\n\
| Name | Element type | Size in bytes | Reason |\n|---|---|---|---|\n",
    );
    for s in SECTIONS {
        let _ = writeln!(
            out,
            "| `{}` | `{}` | {} | {} |",
            s.name,
            escape(s.kind.name()),
            s.kind.size(),
            escape(s.doc)
        );
    }
    out
}

fn fields_table(out: &mut String, title: &str, fields: &[FieldDoc]) {
    let _ = write!(
        out,
        "## {title}\n\n| Name | Type | Description |\n|---|---|---|\n"
    );
    for f in fields {
        let _ = writeln!(
            out,
            "| `{}` | `{}` | {} |",
            f.name,
            escape(f.ty),
            escape(f.doc)
        );
    }
    out.push('\n');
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

    #[test]
    fn checkpoint_page_lists_every_section_and_field() {
        let page = checkpoint_page();
        assert!(page.starts_with("---\ntitle: Checkpoint format\n---\n"));
        assert!(page.contains("Schema version: 1"));
        for s in SECTIONS {
            assert!(page.contains(&format!("`{}`", s.name)), "{}", s.name);
        }
        for f in HEADER_FIELDS
            .iter()
            .chain(MANIFEST_FIELDS)
            .chain(SECTION_FIELDS)
        {
            assert!(page.contains(&format!("`{}`", f.name)), "{}", f.name);
        }
        assert!(page.contains(
            "A bad chunk gives an error that names the section and the chunk. A bad manifest names the manifest. A wrong magic gives a not-a-checkpoint error. Another schema version gives a version error that names both versions. Any other bad header or padding byte gives a malformed-file error."
        ));
        assert!(page.contains("| 1 | `u8` |"));
        assert!(page.contains("| 6 | `[i32; 2]` |"));
        assert!(page.contains("| `insts.master` | `[u32; 2]` | 8 |"));
    }
}
