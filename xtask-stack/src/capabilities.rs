//! The capability matrix `docs/capabilities.toml` and its generated page `/overview/capabilities/`.
//! Each row has a status pill; the issue numbers are data for the maintainers and never appear on
//! the page.

use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The statuses, in the order of the page.
const STATUSES: [(&str, &str, &str); 4] = [
    (
        "done",
        "done",
        "Merged: the crate or command exists on <code>main</code>.",
    ),
    (
        "in-progress",
        "in progress",
        "Work has started and is not merged.",
    ),
    (
        "planned",
        "planned",
        "An issue describes the work; nothing is merged.",
    ),
    ("missing", "missing", "Not covered yet."),
];

#[derive(Debug, Deserialize)]
struct File {
    capability: Vec<Capability>,
}

/// One row of the matrix.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub area: String,
    pub name: String,
    pub need: String,
    /// The open-source tool that covers it, or `none`; data only.
    pub reference: String,
    pub status: String,
    pub issues: Vec<u32>,
    pub note: Option<String>,
    /// True when no published technique describes the capability and the design would be our
    /// own; the page marks the row.
    #[serde(default)]
    pub own: bool,
}

/// Parses and checks the matrix: known statuses, an issue on every row that is not `done`, no
/// issue reference or em dash in the text that the page shows.
pub fn parse(text: &str) -> Result<Vec<Capability>> {
    let file: File = toml::from_str(text).context("docs/capabilities.toml is not valid")?;
    let mut errors = Vec::new();
    for c in &file.capability {
        if !STATUSES.iter().any(|s| s.0 == c.status) {
            errors.push(format!(
                "`{}`: unknown status `{}` (done, in-progress, planned, missing)",
                c.name, c.status
            ));
        }
        if c.reference.trim().is_empty() {
            errors.push(format!(
                "`{}` has an empty `reference`; write `none`",
                c.name
            ));
        }
        if c.status != "done" && c.issues.is_empty() {
            errors.push(format!("`{}` is `{}` and names no issue", c.name, c.status));
        }
        for s in [&c.area, &c.name, &c.need]
            .into_iter()
            .chain(c.note.as_ref())
        {
            if s.contains('\u{2014}') {
                errors.push(format!("`{}` contains an em dash", c.name));
            }
            if has_issue_ref(s) {
                errors.push(format!(
                    "`{}` names an issue in its text; issues go in `issues`",
                    c.name
                ));
            }
        }
        if let Some(note) = &c.note
            && let Some(word) = not_current_state(note)
        {
            errors.push(format!(
                "`{}`: the note says `{word}`; a note states the current state only, with no \
                 plans, process or references to other lists",
                c.name
            ));
        }
    }
    if !errors.is_empty() {
        bail!("docs/capabilities.toml:\n  {}", errors.join("\n  "));
    }
    Ok(file.capability)
}

/// The first word or phrase of `note` that describes plans, process or a reference elsewhere
/// rather than the current state: `.scratch`, `plan`, `plans`, `in review`, `not yet`,
/// `pending`, `in scope`, `see`, `todo`. Words match whole and ignore case.
fn not_current_state(note: &str) -> Option<&'static str> {
    const BANNED: [&str; 8] = [
        "plan",
        "plans",
        "in review",
        "not yet",
        "pending",
        "in scope",
        "see",
        "todo",
    ];
    if note.contains(".scratch") {
        return Some(".scratch");
    }
    let words: Vec<String> = note
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    BANNED.into_iter().find(|phrase| {
        let phrase: Vec<&str> = phrase.split(' ').collect();
        words
            .windows(phrase.len())
            .any(|w| w.iter().zip(&phrase).all(|(a, b)| a == b))
    })
}

/// `#` followed by a digit, or a link to an issue.
fn has_issue_ref(s: &str) -> bool {
    s.contains("/issues")
        || s.as_bytes()
            .windows(2)
            .any(|w| w[0] == b'#' && w[1].is_ascii_digit())
}

fn label(status: &str) -> &'static str {
    STATUSES.iter().find(|s| s.0 == status).map_or("", |s| s.1)
}

fn pill(status: &str) -> String {
    format!(
        "<span class=\"cap-pill cap-{status}\" data-level=\"{status}\">{}</span>",
        label(status)
    )
}

fn counts(rows: &[&Capability]) -> [usize; 4] {
    STATUSES.map(|s| rows.iter().filter(|c| c.status == s.0).count())
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('<', "&lt;")
}

/// The page: the definitions of the statuses, the numbers, a filter, then one table per area.
pub fn page(caps: &[Capability], marker: &str) -> String {
    let mut out = format!(
        "---\ntitle: Capabilities\ndescription: What the tool does today, by area.\n---\n\n{marker}\n\n\
This page is generated from `docs/capabilities.toml`. Do not edit it.\n\n\
Each row is a capability that a flow from RTL to a placed and routed design needs, with its status in \
this repository. The change that implements a capability sets its status.\n\n"
    );
    out.push_str("<dl class=\"cov-defs\">\n");
    for (key, _, def) in STATUSES {
        let _ = writeln!(out, "<dt>{}</dt>\n<dd>{def}</dd>", pill(key));
    }
    out.push_str("</dl>\n\n");

    let all: Vec<&Capability> = caps.iter().collect();
    let total = counts(&all);
    let mut bar = format!(
        "<span class=\"cov-bar not-content\" role=\"img\" aria-label=\"{} capabilities:",
        caps.len()
    );
    for (i, (_, word, _)) in STATUSES.iter().enumerate() {
        let _ = write!(bar, " {} {word}{}", total[i], if i < 3 { "," } else { "" });
    }
    bar.push_str("\">");
    for (i, (key, _, _)) in STATUSES.iter().enumerate() {
        if total[i] > 0 {
            let _ = write!(
                bar,
                "<span class=\"cov-seg cap-{key}\" style=\"flex-grow:{}\"></span>",
                total[i]
            );
        }
    }
    bar.push_str("</span>");
    let _ = writeln!(out, "{bar}\n");
    let _ = writeln!(out, "{}\n", summary(caps.len(), &total));

    out.push_str(
        "<div class=\"cov-filter not-content\" data-scope=\"page\" role=\"group\" aria-label=\"Show capabilities by status\"><span>Show:</span> ",
    );
    let _ = write!(
        out,
        "<button type=\"button\" data-filter=\"all\" aria-pressed=\"true\">all <span class=\"cov-n\">{}</span></button>",
        caps.len()
    );
    for (i, (key, word, _)) in STATUSES.iter().enumerate() {
        let _ = write!(
            out,
            " <span aria-hidden=\"true\">\u{b7}</span> <button type=\"button\" data-filter=\"{key}\" aria-pressed=\"false\">{word} <span class=\"cov-n\">{}</span></button>",
            total[i]
        );
    }
    out.push_str("</div>\n\n");

    let mut areas: Vec<&str> = Vec::new();
    for c in caps {
        if !areas.contains(&c.area.as_str()) {
            areas.push(&c.area);
        }
    }
    for area in areas {
        let rows: Vec<&Capability> = caps.iter().filter(|c| c.area == area).collect();
        let _ = writeln!(out, "## {}\n", cell(area));
        let n = counts(&rows);
        let _ = writeln!(
            out,
            "<details class=\"cap-area\">\n<summary>{}</summary>\n",
            summary_with(rows.len(), &n, "span")
        );
        out.push_str("| Capability | Status | Note |\n|---|---|---|\n");
        for c in rows {
            let _ = writeln!(
                out,
                "| {}{}<span class=\"cap-need\">{}</span> | {} | {} |",
                cell(&c.name),
                if c.own {
                    " <span class=\"cap-own\" title=\"Own design: no published technique describes it\">own design</span>"
                } else {
                    ""
                },
                cell(&c.need),
                pill(&c.status),
                cell(c.note.as_deref().unwrap_or(""))
            );
        }
        out.push_str("\n</details>\n\n");
    }
    out
}

/// `n capabilities: done 3 · in progress 1 · ...`, the statuses with no row left out.
fn summary(n: usize, counts: &[usize; 4]) -> String {
    summary_with(n, counts, "p")
}

/// `summary` in the given element: `p` under the bar, `span` in the line of a collapsed area.
fn summary_with(n: usize, counts: &[usize; 4], tag: &str) -> String {
    let mut out = format!("<{tag} class=\"cov-summary not-content\">{n} capabilities");
    let mut first = true;
    for (i, (_, word, _)) in STATUSES.iter().enumerate() {
        if counts[i] == 0 {
            continue;
        }
        out.push_str(if first { ": " } else { " \u{b7} " });
        first = false;
        let _ = write!(out, "{word} <span class=\"cov-n\">{}</span>", counts[i]);
    }
    let _ = write!(out, "</{tag}>");
    out
}

/// Fails if the page shows an issue: a link to the issue tracker or a `#` and a number.
pub fn check_page(page: &str) -> Result<()> {
    if page.contains("github.com") || has_issue_ref(page) {
        bail!("the capability page shows an issue reference");
    }
    Ok(())
}

/// One arithmetic architecture, with the capability it belongs to.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Architecture {
    /// The group of the generated table (final adders, multipliers, ...).
    pub kind: String,
    pub name: String,
    /// The `name` of the capability row this architecture belongs to.
    pub capability: String,
    pub status: String,
    /// Keys of `docs/references.toml`; left out when no entry holds the source.
    #[serde(default)]
    pub source: Vec<String>,
    /// Files that implement it; required for `done`.
    #[serde(default)]
    pub evidence: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ArchFile {
    #[serde(default)]
    architecture: Vec<Architecture>,
}

/// Parses and checks the `[[architecture]]` rows: a known status, a parent that is a capability,
/// source keys that exist in `reference_keys`, no em dash, and for `done` at least one evidence
/// file that exists under `root`.
pub fn parse_architectures(
    text: &str,
    caps: &[Capability],
    reference_keys: &[String],
    root: &std::path::Path,
) -> Result<Vec<Architecture>> {
    let file: ArchFile = toml::from_str(text).context("docs/capabilities.toml is not valid")?;
    let mut errors = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for a in &file.architecture {
        if !seen.insert((a.kind.as_str(), a.name.as_str())) {
            errors.push(format!("architecture `{}` is listed twice", a.name));
        }
        if !STATUSES.iter().any(|s| s.0 == a.status) {
            errors.push(format!(
                "architecture `{}`: unknown status `{}`",
                a.name, a.status
            ));
        }
        if !caps.iter().any(|c| c.name == a.capability) {
            errors.push(format!(
                "architecture `{}`: unknown capability `{}`",
                a.name, a.capability
            ));
        }
        for k in &a.source {
            if !reference_keys.contains(k) {
                errors.push(format!(
                    "architecture `{}`: unknown reference key `{k}`",
                    a.name
                ));
            }
        }
        if a.status == "done" && a.evidence.is_empty() {
            errors.push(format!(
                "architecture `{}` is `done` and names no evidence file",
                a.name
            ));
        }
        for e in &a.evidence {
            if !root.join(e).is_file() {
                errors.push(format!("architecture `{}`: no file `{e}`", a.name));
            }
        }
        if a.kind.contains('\u{2014}') || a.name.contains('\u{2014}') {
            errors.push(format!("architecture `{}` contains an em dash", a.name));
        }
    }
    if !errors.is_empty() {
        bail!("docs/capabilities.toml:\n  {}", errors.join("\n  "));
    }
    Ok(file.architecture)
}

/// The design page that holds the table.
pub const BIT_LOWERING_PAGE: &str =
    "docs/site/src/content/docs/design/frontend-and-synthesis/bit-lowering.md";
pub const ARCH_BEGIN: &str = "<!-- BEGIN architecture table (cargo xtask docs writes it) -->";
pub const ARCH_END: &str = "<!-- END architecture table -->";

/// The table: one block per kind, in order of first appearance, with the columns architecture,
/// status and source.
pub fn architecture_table(archs: &[Architecture]) -> String {
    let mut kinds: Vec<&str> = Vec::new();
    for a in archs {
        if !kinds.contains(&a.kind.as_str()) {
            kinds.push(&a.kind);
        }
    }
    let mut out = String::new();
    for kind in kinds {
        let _ = writeln!(out, "**{}**\n", cell(kind));
        out.push_str("| Architecture | Status | Source |\n|---|---|---|\n");
        for a in archs.iter().filter(|a| a.kind == kind) {
            let source = if a.source.is_empty() {
                String::new()
            } else {
                let keys: Vec<String> = a.source.iter().map(|k| format!("@{k}")).collect();
                format!("[{}]", keys.join("; "))
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} |",
                cell(&a.name),
                label(&a.status),
                source
            );
        }
        out.push('\n');
    }
    out
}

/// `page` with the text between the markers replaced by `table`.
pub fn splice_architectures(page: &str, table: &str) -> Result<String> {
    let begin = page
        .find(ARCH_BEGIN)
        .context("the page has no architecture table begin marker")?;
    let end = page
        .find(ARCH_END)
        .context("the page has no architecture table end marker")?;
    if end < begin {
        bail!("the architecture table markers are in the wrong order");
    }
    Ok(format!(
        "{}{ARCH_BEGIN}\n\n{table}{}",
        &page[..begin],
        &page[end..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: &str =
        "[[capability]]\narea = \"A\"\nname = \"N\"\nneed = \"Need\"\nreference = \"r\"\n";

    #[test]
    fn rejects_bad_statuses_missing_issues_and_issue_text() {
        let cases = [
            (
                format!("{ROW}status = \"started\"\nissues = [1]"),
                "unknown status `started`",
            ),
            (
                format!("{ROW}status = \"planned\"\nissues = []"),
                "is `planned` and names no issue",
            ),
            (
                format!("{ROW}status = \"missing\"\nissues = []"),
                "is `missing` and names no issue",
            ),
            (
                format!("{ROW}status = \"done\"\nissues = []\nnote = \"see #12\""),
                "names an issue in its text",
            ),
            (
                format!(
                    "{ROW}status = \"done\"\nissues = []\nnote = \"https://github.com/o/r/issues/3\""
                ),
                "names an issue in its text",
            ),
            (
                format!("{ROW}status = \"done\"\nissues = []\nnote = \"Plan 2026-10-27-m1a\""),
                "the note says `plan`",
            ),
            (
                format!("{ROW}status = \"done\"\nissues = []\nnote = \"x; see exceed list\""),
                "the note says `see`",
            ),
            (
                format!("{ROW}status = \"done\"\nissues = []\nnote = \"borrowing In Review\""),
                "the note says `in review`",
            ),
            (
                format!("{ROW}status = \"done\"\nissues = []\nnote = \"`a.b` not yet registered\""),
                "the note says `not yet`",
            ),
            (
                format!("{ROW}status = \"done\"\nissues = []\nnote = \"in .scratch/refs\""),
                "the note says `.scratch`",
            ),
            (
                format!("{ROW}status = \"done\"\nissues = []\nextra = 1"),
                "not valid",
            ),
        ];
        for (text, what) in cases {
            let err = format!("{:#}", parse(&text).unwrap_err());
            assert!(err.contains(what), "{text}: {err}");
        }
    }

    #[test]
    fn current_state_words_match_whole() {
        for ok in [
            "planned rows",
            "a planar graph",
            "seed values",
            "not today",
            "reviewed",
        ] {
            assert_eq!(not_current_state(ok), None, "{ok}");
        }
    }

    #[test]
    fn page_groups_by_area_and_never_shows_issues() {
        let text = format!(
            "{ROW}status = \"done\"\nissues = [11]\nnote = \"ok\"\n\n\
[[capability]]\narea = \"B\"\nname = \"M\"\nneed = \"x | y\"\nreference = \"r\"\nstatus = \"in-progress\"\nissues = [42, 7]\n\n\
[[capability]]\narea = \"A\"\nname = \"L\"\nneed = \"z\"\nreference = \"r\"\nstatus = \"planned\"\nissues = [9]\n"
        );
        let caps = parse(&text).unwrap();
        let page = page(&caps, "MARK");
        check_page(&page).unwrap();
        for n in ["11", "42", "9"] {
            assert!(!page.contains(&format!("#{n}")), "{page}");
        }
        let a = page.find("## A").unwrap();
        let b = page.find("## B").unwrap();
        assert!(a < b, "areas in order of first appearance");
        let l = page.find("| L<span").unwrap();
        assert!(l < b, "row L belongs to area A");
        assert!(page.contains("x \\| y"), "{page}");
        assert!(page.contains("data-level=\"in-progress\">in progress</span>"));
        assert!(page.contains("3 capabilities: done <span class=\"cov-n\">1</span> \u{b7} in progress <span class=\"cov-n\">1</span> \u{b7} planned <span class=\"cov-n\">1</span></p>"), "{page}");
        assert!(page.contains(
            "data-filter=\"missing\" aria-pressed=\"false\">missing <span class=\"cov-n\">0</span>"
        ));
        assert!(check_page("see #12").is_err());
    }

    #[test]
    fn own_rows_are_marked_and_areas_fold() {
        let text = format!("{ROW}status = \"done\"\nissues = []\nown = true\n");
        let page = page(&parse(&text).unwrap(), "MARK");
        assert!(page.contains("| N <span class=\"cap-own\""), "{page}");
        assert!(
            page.contains("<details class=\"cap-area\">\n<summary><span class=\"cov-summary"),
            "{page}"
        );
        assert!(page.contains("</details>"), "{page}");
        let plain = format!("{ROW}status = \"done\"\nissues = []\n");
        assert!(!super::page(&parse(&plain).unwrap(), "MARK").contains("cap-own\""));
    }

    fn arch_text(extra: &str) -> String {
        format!(
            "{ROW}status = \"planned\"\nissues = [1]\n\n[[architecture]]\nkind = \"K\"\nname = \"X\"\ncapability = \"N\"\n{extra}"
        )
    }

    fn arch_err(extra: &str) -> String {
        let text = arch_text(extra);
        let caps = parse(&text).unwrap();
        let keys = vec!["key1".to_string()];
        format!(
            "{:#}",
            parse_architectures(&text, &caps, &keys, &crate::workspace_root()).unwrap_err()
        )
    }

    #[test]
    fn architecture_rows_reject_bad_data() {
        let root = crate::workspace_root();
        let keys = vec!["key1".to_string()];
        assert!(arch_err("status = \"done\"\n").contains("names no evidence file"));
        assert!(
            arch_err("status = \"done\"\nevidence = [\"nope.rs\"]\n").contains("no file `nope.rs`")
        );
        assert!(
            arch_err("status = \"planned\"\nsource = [\"zzz\"]\n")
                .contains("unknown reference key `zzz`")
        );
        assert!(arch_err("status = \"started\"\n").contains("unknown status"));
        let bad =
            arch_text("status = \"planned\"\n").replace("capability = \"N\"", "capability = \"Q\"");
        let caps = parse(&bad).unwrap();
        let err = parse_architectures(&bad, &caps, &keys, &root).unwrap_err();
        assert!(format!("{err:#}").contains("unknown capability `Q`"));
        let ok = arch_text("status = \"done\"\nevidence = [\"Cargo.toml\"]\nsource = [\"key1\"]\n");
        let caps = parse(&ok).unwrap();
        let archs = parse_architectures(&ok, &caps, &keys, &root).unwrap();
        let table = architecture_table(&archs);
        assert!(table.contains("| X | done | [@key1] |"), "{table}");
    }

    #[test]
    fn splice_replaces_only_the_region() {
        let page = format!("a\n{ARCH_BEGIN}\nold\n{ARCH_END}\nb\n");
        let out = splice_architectures(&page, "new\n").unwrap();
        assert_eq!(out, format!("a\n{ARCH_BEGIN}\n\nnew\n{ARCH_END}\nb\n"));
        assert_eq!(splice_architectures(&out, "new\n").unwrap(), out);
        assert!(splice_architectures("none", "x").is_err());
    }

    #[test]
    fn bit_lowering_table_is_fresh() {
        let root = crate::workspace_root();
        let text = std::fs::read_to_string(root.join("docs/capabilities.toml")).unwrap();
        let caps = parse(&text).unwrap();
        let refs = std::fs::read_to_string(root.join("docs/references.toml")).unwrap();
        let keys: Vec<String> = crate::cite::parse(&refs).unwrap().into_keys().collect();
        let archs = parse_architectures(&text, &caps, &keys, &root).unwrap();
        let page = std::fs::read_to_string(root.join(BIT_LOWERING_PAGE)).unwrap();
        let fresh = splice_architectures(&page, &architecture_table(&archs)).unwrap();
        assert!(
            page == fresh,
            "{BIT_LOWERING_PAGE} is stale; run `cargo xtask docs`"
        );
    }

    #[test]
    fn the_matrix_is_valid() {
        let root = crate::workspace_root();
        let text = std::fs::read_to_string(root.join("docs/capabilities.toml")).unwrap();
        let caps = parse(&text).unwrap();
        check_page(&page(&caps, "MARK")).unwrap();
    }
}
