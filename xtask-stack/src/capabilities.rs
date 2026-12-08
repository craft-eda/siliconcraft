//! The capability matrix `docs/capabilities.toml`, its generated page `/overview/capabilities/`
//! and the data of the guide pages (`docs/site/generated/capabilities.json`). Each row names the
//! guide section that covers it (`page#heading-id`; a developer-only row names a design or
//! contributing page in `docs` instead) and has a status pill; the issue numbers are data for the
//! maintainers and never appear on the page.

use std::fmt::Write as _;
use std::path::Path;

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
    /// The guide section that covers the capability: the path of its page under `guide/` without
    /// extension, `#`, and the id of an H2 or H3 of the page (`synthesis/mapping#registers`).
    /// Required; checked against the pages by `check_guides`.
    pub guide: Option<String>,
    /// For a developer-only capability (benchmark harness, internal format, fuzzer): the page
    /// under `docs/site/src/content/docs/` that explains it, without extension, in `design/` or
    /// `contributing/`, optionally with `#heading-id`. Replaces `guide`: a row has one of the two.
    /// Checked by `check_docs`.
    pub docs: Option<String>,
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

/// Parses and checks the matrix: a `guide` on every row, known statuses, an issue on every row
/// that is not `done`, no issue reference or em dash in the text that the page shows.
pub fn parse(text: &str) -> Result<Vec<Capability>> {
    let file: File = toml::from_str(text).context("docs/capabilities.toml is not valid")?;
    let mut errors = Vec::new();
    for c in &file.capability {
        let has = |f: &Option<String>| f.as_deref().is_some_and(|g| !g.trim().is_empty());
        if has(&c.guide) == has(&c.docs) {
            errors.push(if has(&c.guide) {
                format!("`{}` has both `guide` and `docs`; a row has one", c.name)
            } else {
                format!(
                    "`{}` has no `guide`; write its guide section, such as `synthesis/mapping#registers` \
                     (a developer-only row names a `design/` or `contributing/` page in `docs`)",
                    c.name
                )
            });
        }
        if let Some(d) = c.docs.as_deref()
            && !(d.starts_with("design/") || d.starts_with("contributing/"))
        {
            errors.push(format!(
                "`{}`: `docs` is `{d}`; it names a page under `design/` or `contributing/`",
                c.name
            ));
        }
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
        for s in [&c.name, &c.need].into_iter().chain(c.note.as_ref()) {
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

/// The title of the first group of the guide: the pages at its root, which have no chapter.
pub const ROOT_TITLE: &str = "Basics";

/// One page of the guide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidePage {
    /// The path under `guide/` without extension: `getting-started`, `synthesis/mapping`.
    pub path: String,
    pub title: String,
    /// The `description` of the front matter.
    pub description: String,
    pub order: u32,
    /// The H2 and H3 headings in the order of the page; a row names one of them.
    pub headings: Vec<Heading>,
}

/// An H2 or H3 heading of a guide page with the anchor the site gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// 2 or 3.
    pub level: u8,
    pub id: String,
    pub title: String,
}

/// The H2 and H3 headings of a page (front matter, code and HTML blocks skipped) with their ids.
///
/// The id is what `github-slugger` gives, which is what Astro and so Starlight use: lower case,
/// every character that is not a letter, a digit, `_`, `-` or a space removed, each space a `-`,
/// and a repeat gets `-1`, `-2` and so on. The slugger counts every heading of the page, from H1 to
/// H6, in order. (Non-ASCII marks and symbols that the slugger keeps are dropped here; guide
/// headings are ASCII.) The site test `slugify matches github-slugger` pins the rule to the real
/// slugger, and `starlight-links-validator` checks every link to an id in the build.
pub fn heading_ids(text: &str) -> Vec<Heading> {
    use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
    let body = match text
        .strip_prefix("---\n")
        .and_then(|t| t.split_once("\n---\n"))
    {
        Some((_, body)) => body,
        None => text,
    };
    let mut seen = std::collections::HashMap::new();
    let mut out = Vec::new();
    let mut open: Option<(HeadingLevel, String)> = None;
    for event in Parser::new_ext(body, Options::empty()) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => open = Some((level, String::new())),
            Event::Text(t) | Event::Code(t) => {
                if let Some((_, title)) = &mut open {
                    title.push_str(&t);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, title)) = &mut open {
                    title.push(' ');
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, title)) = open.take() {
                    let id = slug(&title, &mut seen);
                    let level = level as u8;
                    if level == 2 || level == 3 {
                        out.push(Heading { level, id, title });
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The slug of `github-slugger`, with its count of repeats in `seen`.
fn slug(text: &str, seen: &mut std::collections::HashMap<String, u32>) -> String {
    let base: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect();
    let mut id = base.clone();
    while seen.contains_key(&id) {
        let n = seen.entry(base.clone()).or_insert(0);
        *n += 1;
        id = format!("{base}-{n}");
    }
    seen.insert(id.clone(), 0);
    id
}

/// A chapter of the guide: a folder with an `index.mdx`, or the root pages (`dir` empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideChapter {
    pub dir: String,
    /// The `title` of its `index.mdx`; `ROOT_TITLE` for the root.
    pub title: String,
    pub order: u32,
    /// The pages in `sidebar.order`, without the index.
    pub pages: Vec<GuidePage>,
}

fn guide_page(path: &Path, rel: String) -> Result<GuidePage> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let title = xtask::examples::front_key(&text, "title")
        .map(|t| t.trim_matches('"').to_owned())
        .filter(|t| !t.is_empty())
        .with_context(|| format!("{}: no `title` in the front matter", path.display()))?;
    let order = xtask::examples::order_of(&text);
    if order == u32::MAX {
        bail!("{}: no `sidebar.order` in the front matter", path.display());
    }
    let description = xtask::examples::front_key(&text, "description")
        .map(|t| t.trim_matches('"').to_owned())
        .unwrap_or_default();
    Ok(GuidePage {
        path: rel,
        title,
        description,
        order,
        headings: heading_ids(&text),
    })
}

fn is_page(path: &Path) -> bool {
    path.is_file()
        && matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("md" | "mdx")
        )
}

/// Reads the guide folder (`docs/site/src/content/docs/guide`): the root pages first, then the
/// chapters (folders with an `index.mdx`) by their `sidebar.order`; the pages of each by theirs.
/// The index is the one place a chapter title is defined.
pub fn read_guide(dir: &Path) -> Result<Vec<GuideChapter>> {
    let mut root = Vec::new();
    let mut chapters = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let path = entry?.path();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if path.is_dir() {
            let index = path.join("index.mdx");
            if !index.is_file() {
                bail!("{}: a chapter folder needs an index.mdx", path.display());
            }
            let head = guide_page(&index, name.clone())?;
            let mut pages = Vec::new();
            for e in std::fs::read_dir(&path)? {
                let p = e?.path();
                let file = p.file_name().unwrap_or_default().to_string_lossy();
                if is_page(&p) && !file.starts_with("index.") {
                    let stem = p.file_stem().unwrap_or_default().to_string_lossy();
                    pages.push(guide_page(&p, format!("{name}/{stem}"))?);
                }
            }
            pages.sort_by(|a, b| (a.order, &a.path).cmp(&(b.order, &b.path)));
            chapters.push(GuideChapter {
                dir: name,
                title: head.title,
                order: head.order,
                pages,
            });
        } else if is_page(&path) {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            root.push(guide_page(&path, stem.into_owned())?);
        }
    }
    root.sort_by(|a, b| (a.order, &a.path).cmp(&(b.order, &b.path)));
    chapters.sort_by(|a, b| (a.order, &a.dir).cmp(&(b.order, &b.dir)));
    let mut all = vec![GuideChapter {
        dir: String::new(),
        title: ROOT_TITLE.to_owned(),
        order: 0,
        pages: root,
    }];
    all.extend(chapters);
    Ok(all)
}

/// Splits a row's `guide` into the page and the heading id: `synthesis/mapping#registers`.
fn split_guide(g: &str) -> (&str, Option<&str>) {
    match g.split_once('#') {
        Some((page, id)) => (page, Some(id)),
        None => (g, None),
    }
}

/// Fails, naming each row, when a row's `guide` is not `page#id` of an H2 or H3 of a page of
/// `chapters`.
pub fn check_guides(caps: &[Capability], chapters: &[GuideChapter]) -> Result<()> {
    let errors: Vec<String> = caps
        .iter()
        .filter_map(|c| {
            let g = c.guide.as_deref()?;
            let (page, id) = split_guide(g);
            let Some(found) = chapters
                .iter()
                .flat_map(|ch| &ch.pages)
                .find(|p| p.path == page)
            else {
                return Some(format!(
                    "`{}`: `guide` is `{g}`, which names no page under \
                     docs/site/src/content/docs/guide/",
                    c.name
                ));
            };
            let Some(id) = id else {
                let example = found.headings.first().map_or("heading-id", |h| &h.id);
                return Some(format!(
                    "`{}`: `guide` is `{g}`; write the page and a heading id, such as `{page}#{example}`",
                    c.name
                ));
            };
            (!found
                .headings
                .iter()
                .any(|h| matches!(h.level, 2 | 3) && h.id == id))
            .then(|| {
                format!(
                    "`{}`: `guide` is `{g}`, but the page `{page}` has no H2 or H3 with the id `{id}`",
                    c.name
                )
            })
        })
        .collect();
    if !errors.is_empty() {
        bail!("docs/capabilities.toml:\n  {}", errors.join("\n  "));
    }
    Ok(())
}

/// The page of a `docs` value without its heading.
fn docs_page(d: &str) -> &str {
    d.split_once('#').map_or(d, |(page, _)| page)
}

/// The site link of a `docs` value: `design/x/y#id` as `/design/x/y/#id`. The index page of a
/// folder is served at the folder: `contributing/index#checks` is `/contributing/#checks`.
fn docs_link(d: &str) -> String {
    let (page, id) = d.split_once('#').map_or((d, None), |(p, i)| (p, Some(i)));
    let page = page.strip_suffix("/index").unwrap_or(page);
    match id {
        Some(id) => format!("/{page}/#{id}"),
        None => format!("/{page}/"),
    }
}

/// Fails, naming each row, when a row's `docs` names no page under `site_dir/src/content/docs`.
pub fn check_docs(caps: &[Capability], site_dir: &Path) -> Result<()> {
    let base = site_dir.join("src/content/docs");
    let errors: Vec<String> = caps
        .iter()
        .filter_map(|c| {
            let d = c.docs.as_deref()?;
            let page = docs_page(d);
            let found = ["md", "mdx"].iter().any(|e| {
                base.join(format!("{page}.{e}")).is_file()
                    || base.join(page).join(format!("index.{e}")).is_file()
            });
            (!found).then(|| format!("`{}`: `docs` is `{d}`, which names no page", c.name))
        })
        .collect();
    if !errors.is_empty() {
        bail!("docs/capabilities.toml:\n  {}", errors.join("\n  "));
    }
    Ok(())
}

/// The rows of one section (`page#id`), in file order.
fn section_rows<'a>(caps: &'a [Capability], page: &str, id: &str) -> Vec<&'a Capability> {
    let key = format!("{page}#{id}");
    caps.iter()
        .filter(|c| c.guide.as_deref() == Some(key.as_str()))
        .collect()
}

/// The rows of one guide page: by section in the order of the headings, in file order inside a
/// section, each with its section id.
fn page_rows<'a>(caps: &'a [Capability], page: &'a GuidePage) -> Vec<(&'a str, &'a Capability)> {
    page.headings
        .iter()
        .flat_map(|h| {
            section_rows(caps, &page.path, &h.id)
                .into_iter()
                .map(move |c| (h.id.as_str(), c))
        })
        .collect()
}

fn row_json(c: &Capability) -> serde_json::Value {
    serde_json::json!({
        "name": c.name,
        "need": c.need,
        "status": c.status,
        "note": c.note,
        "own": c.own,
    })
}

/// The data of the guide pages: per page, in chapter and page order, its description and its H2
/// and H3 sections in the order of the page, each with its own rows in file order. Every page
/// and every section is listed, with no rows when none covers it.
pub fn guide_json(caps: &[Capability], chapters: &[GuideChapter]) -> Result<String> {
    let pages: Vec<serde_json::Value> = chapters
        .iter()
        .flat_map(|ch| &ch.pages)
        .map(|p| {
            let sections: Vec<serde_json::Value> = p
                .headings
                .iter()
                .map(|h| {
                    let rows: Vec<serde_json::Value> = section_rows(caps, &p.path, &h.id)
                        .into_iter()
                        .map(row_json)
                        .collect();
                    serde_json::json!({
                        "id": h.id,
                        "level": h.level,
                        "title": h.title,
                        "rows": rows,
                    })
                })
                .collect();
            serde_json::json!({
                "page": p.path,
                "title": p.title,
                "description": p.description,
                "sections": sections,
            })
        })
        .collect();
    Ok(serde_json::to_string_pretty(&serde_json::json!({ "pages": pages }))? + "\n")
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

/// The page: the definitions of the statuses, the numbers, a filter, then one table per guide
/// chapter, in chapter order, with the rows in page order. A row's name links to its page.
pub fn page(caps: &[Capability], chapters: &[GuideChapter], marker: &str) -> String {
    let mut out = format!(
        "---\ntitle: Capabilities\ndescription: What the tool does today, by chapter of the guide.\n---\n\n{marker}\n\n\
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

    for ch in chapters {
        let rows: Vec<(&GuidePage, &str, &Capability)> = ch
            .pages
            .iter()
            .flat_map(|p| {
                page_rows(caps, p)
                    .into_iter()
                    .map(move |(id, c)| (p, id, c))
            })
            .collect();
        if rows.is_empty() {
            continue;
        }
        let _ = writeln!(out, "## {}\n", cell(&ch.title));
        let just_rows: Vec<&Capability> = rows.iter().map(|r| r.2).collect();
        let n = counts(&just_rows);
        let _ = writeln!(
            out,
            "<details class=\"cap-area\">\n<summary>{}</summary>\n",
            summary_with(rows.len(), &n, "span")
        );
        out.push_str("| Capability | Status | Note |\n|---|---|---|\n");
        for (p, id, c) in rows {
            let _ = writeln!(
                out,
                "| [{}](/guide/{}/#{id}){}<span class=\"cap-need\">{}</span> | {} | {} |",
                cell(&c.name).replace('[', "\\[").replace(']', "\\]"),
                p.path,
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
    dev_table(&mut out, caps);
    out
}

/// The table of the developer tooling rows (field `docs`), after the chapters.
fn dev_table(out: &mut String, caps: &[Capability]) {
    let dev: Vec<&Capability> = caps.iter().filter(|c| c.docs.is_some()).collect();
    if !dev.is_empty() {
        let _ = writeln!(out, "## Developer tooling\n");
        let n = counts(&dev);
        let _ = writeln!(
            out,
            "<details class=\"cap-area\">\n<summary>{}</summary>\n",
            summary_with(dev.len(), &n, "span")
        );
        out.push_str("| Capability | Status | Note |\n|---|---|---|\n");
        for c in dev {
            let _ = writeln!(
                out,
                "| [{}]({}){}<span class=\"cap-need\">{}</span> | {} | {} |",
                cell(&c.name).replace('[', "\\[").replace(']', "\\]"),
                docs_link(c.docs.as_deref().unwrap_or_default()),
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
    #[test]
    fn a_docs_link_to_an_index_page_is_the_folder() {
        assert_eq!(
            super::docs_link("contributing/index#checks"),
            "/contributing/#checks"
        );
        assert_eq!(super::docs_link("contributing/index"), "/contributing/");
        assert_eq!(super::docs_link("design/x/y#id"), "/design/x/y/#id");
    }

    use super::*;

    const ROW: &str = "[[capability]]\nguide = \"one/p#alpha\"\nname = \"N\"\nneed = \"Need\"\nreference = \"r\"\n";

    fn gp(path: &str, order: u32) -> GuidePage {
        GuidePage {
            path: path.to_owned(),
            title: format!("Page {path}"),
            description: format!("About {path}"),
            order,
            headings: vec![
                Heading {
                    level: 2,
                    id: "alpha".to_owned(),
                    title: "Alpha".to_owned(),
                },
                Heading {
                    level: 3,
                    id: "beta".to_owned(),
                    title: "Beta".to_owned(),
                },
            ],
        }
    }

    /// Two chapters and the root, as `read_guide` would return them.
    fn chapters() -> Vec<GuideChapter> {
        let ch = |dir: &str, title: &str, order: u32, pages: Vec<GuidePage>| GuideChapter {
            dir: dir.to_owned(),
            title: title.to_owned(),
            order,
            pages,
        };
        vec![
            ch("", ROOT_TITLE, 0, vec![gp("start", 1)]),
            ch(
                "one",
                "Chapter One",
                3,
                vec![gp("one/p", 1), gp("one/q", 2)],
            ),
            ch(
                "two",
                "Chapter Two",
                4,
                vec![gp("two/r", 1), gp("two/empty", 2)],
            ),
        ]
    }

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
            (
                format!("{ROW}area = \"A\"\nstatus = \"done\"\nissues = []"),
                "unknown field `area`",
            ),
            (
                ROW.replace("guide = \"one/p#alpha\"\n", "") + "status = \"done\"\nissues = []",
                "`N` has no `guide`",
            ),
            (
                ROW.replace("one/p#alpha", " ") + "status = \"done\"\nissues = []",
                "`N` has no `guide`",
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
    fn page_groups_by_chapter_in_order_links_rows_and_never_shows_issues() {
        let text = format!(
            "{ROW}status = \"done\"\nissues = [11]\nnote = \"ok\"\n\n\
[[capability]]\nguide = \"two/r#alpha\"\nname = \"M\"\nneed = \"x | y\"\nreference = \"r\"\nstatus = \"in-progress\"\nissues = [42, 7]\n\n\
[[capability]]\nguide = \"one/q#beta\"\nname = \"L\"\nneed = \"z\"\nreference = \"r\"\nstatus = \"planned\"\nissues = [9]\n\n\
[[capability]]\nguide = \"one/p#beta\"\nname = \"K\"\nneed = \"k\"\nreference = \"r\"\nstatus = \"missing\"\nissues = [3]\n\n\
[[capability]]\nguide = \"start#alpha\"\nname = \"S\"\nneed = \"s\"\nreference = \"r\"\nstatus = \"done\"\nissues = []\n"
        );
        let caps = parse(&text).unwrap();
        check_guides(&caps, &chapters()).unwrap();
        let page = page(&caps, &chapters(), "MARK");
        check_page(&page).unwrap();
        for n in ["11", "42", "9"] {
            assert!(!page.contains(&format!("#{n}")), "{page}");
        }
        let at = |s: &str| {
            page.find(s)
                .unwrap_or_else(|| panic!("`{s}` not in {page}"))
        };
        assert!(at("## Basics") < at("## Chapter One"), "root first");
        assert!(at("## Chapter One") < at("## Chapter Two"), "chapter order");
        assert!(
            !page.contains("Page two/empty") && !page.contains("## Chapter Three"),
            "{page}"
        );
        // Page order inside a chapter, then file order: N and K are on p, L on q.
        let (n, k, l) = (at("| [N]("), at("| [K]("), at("| [L]("));
        assert!(n < k && k < l && l < at("## Chapter Two"), "{page}");
        assert!(
            page.contains("| [N](/guide/one/p/#alpha)<span class=\"cap-need\">Need</span> |"),
            "{page}"
        );
        assert!(page.contains("| [L](/guide/one/q/#beta)<span"), "{page}");
        assert!(page.contains("| [M](/guide/two/r/#alpha)<span"), "{page}");
        assert!(page.contains("x \\| y"), "{page}");
        assert!(page.contains("data-level=\"in-progress\">in progress</span>"));
        assert!(page.contains("5 capabilities: done <span class=\"cov-n\">2</span> \u{b7} in progress <span class=\"cov-n\">1</span> \u{b7} planned <span class=\"cov-n\">1</span> \u{b7} missing <span class=\"cov-n\">1</span></p>"), "{page}");
        assert!(check_page("see #12").is_err());
    }

    fn guide_error(rows: &str) -> String {
        let caps = parse(&format!("{rows}status = \"done\"\nissues = []\n")).unwrap();
        format!("{:#}", check_guides(&caps, &chapters()).unwrap_err())
    }

    fn row_with(guide: &str, name: &str) -> String {
        format!(
            "[[capability]]\nguide = \"{guide}\"\nname = \"{name}\"\nneed = \"n\"\nreference = \"r\"\n"
        )
    }

    #[test]
    fn a_developer_row_names_docs_instead_of_guide() {
        let row = |extra: &str| {
            format!(
                "[[capability]]\n{extra}name = \"Dev\"\nneed = \"n\"\nreference = \"r\"\nstatus = \"done\"\nissues = []\n"
            )
        };
        let caps = parse(&row("docs = \"design/x/y#z\"\n")).unwrap();
        let page = page(&caps, &chapters(), "<!-- m -->");
        assert!(page.contains("## Developer tooling"), "{page}");
        assert!(page.contains("| [Dev](/design/x/y/#z)<span"), "{page}");
        let err = format!("{:#}", parse(&row("docs = \"guide/a#b\"\n")).unwrap_err());
        assert!(err.contains("`Dev`: `docs` is `guide/a#b`"), "{err}");
        let err = format!(
            "{:#}",
            parse(&row("guide = \"one/p#alpha\"\ndocs = \"design/x\"\n")).unwrap_err()
        );
        assert!(err.contains("`Dev` has both `guide` and `docs`"), "{err}");
        let dir = tempfile::tempdir().unwrap();
        let err = format!("{:#}", check_docs(&caps, dir.path()).unwrap_err());
        assert!(
            err.contains("`Dev`: `docs` is `design/x/y#z`, which names no page"),
            "{err}"
        );
        let pages = dir.path().join("src/content/docs/design/x");
        std::fs::create_dir_all(&pages).unwrap();
        std::fs::write(pages.join("y.md"), "").unwrap();
        check_docs(&caps, dir.path()).unwrap();
    }

    #[test]
    fn a_guide_that_names_no_page_fails_with_the_row() {
        let ok = row_with("one/p#alpha", "N");
        let err = guide_error(&format!(
            "{ok}status = \"done\"\nissues = []\n\n{}",
            row_with("one/nope#alpha", "Lost row")
        ));
        assert!(
            err.contains("`Lost row`: `guide` is `one/nope#alpha`, which names no page"),
            "{err}"
        );
        assert!(!err.contains("`N`"), "only the bad row is named: {err}");
        // A chapter folder or a chapter title is no page.
        let err = guide_error(&row_with("one#alpha", "Chapter row"));
        assert!(
            err.contains("`Chapter row`: `guide` is `one#alpha`"),
            "{err}"
        );
    }

    #[test]
    fn a_guide_that_names_no_heading_fails_with_the_row() {
        let err = guide_error(&row_with("one/p#nope", "Lost row"));
        assert!(
            err.contains(
                "`Lost row`: `guide` is `one/p#nope`, but the page `one/p` has no H2 or H3 with the id `nope`"
            ),
            "{err}"
        );
        // A page alone names no section.
        let err = guide_error(&row_with("one/p", "Bare row"));
        assert!(
            err.contains("`Bare row`: `guide` is `one/p`; write the page and a heading id, such as `one/p#alpha`"),
            "{err}"
        );
        // The id is whole and exact: no prefix, no other case, no H4.
        for bad in [
            "one/p#alph",
            "one/p#Alpha",
            "one/p#",
            "#alpha",
            "one/p#alpha#beta",
        ] {
            let err = guide_error(&row_with(bad, "R"));
            assert!(
                err.contains(&format!("`R`: `guide` is `{bad}`")),
                "{bad}: {err}"
            );
        }
        // Both H2 and H3 are good.
        let ok = format!(
            "{}status = \"done\"\nissues = []\n\n{}status = \"done\"\nissues = []\n",
            row_with("one/p#alpha", "A"),
            row_with("one/p#beta", "B")
        );
        check_guides(&parse(&ok).unwrap(), &chapters()).unwrap();
        // A heading of level 4 is not offered by the page, so it cannot be named.
        let mut deep = chapters();
        deep[1].pages[0].headings.push(Heading {
            level: 4,
            id: "gamma".to_owned(),
            title: "Gamma".to_owned(),
        });
        let err = format!(
            "{:#}",
            check_guides(
                &parse(&format!(
                    "{}status = \"done\"\nissues = []\n",
                    row_with("one/p#gamma", "Deep")
                ))
                .unwrap(),
                &deep
            )
            .unwrap_err()
        );
        assert!(err.contains("no H2 or H3 with the id `gamma`"), "{err}");
    }

    /// The expected ids are what `github-slugger` (the slugger of the site) gives, one slugger
    /// per page, in the order of the headings, H1 and H4 to H6 included.
    #[test]
    fn heading_ids_follow_the_slug_rule_of_the_site() {
        let text = "---\ntitle: T\n---\n\nimport X from \"y\";\n\n# One\n\n\
## Registers\n\n<GuideSection id=\"registers\">\n## Not a heading\n</GuideSection>\n\n\
### Registers\n\n#### Registers\n\n## Registers\n\n```sh\n## in code\n```\n\n\
## Don't care: a (small) [test]\n\n## A & B, or C/D?\n\n## `Code` and Under_score 3D\n\n\
## Registers-1\n\n## C++ 1.0\n\n## x - y\n\n## \u{dc}ber caf\u{e9}\n";
        let got: Vec<(u8, String, String)> = heading_ids(text)
            .into_iter()
            .map(|h| (h.level, h.id, h.title))
            .collect();
        let want = [
            (2, "registers", "Registers"),
            (3, "registers-1", "Registers"),
            // h4 takes registers-2
            (2, "registers-3", "Registers"),
            (2, "dont-care-a-small-test", "Don't care: a (small) [test]"),
            (2, "a--b-or-cd", "A & B, or C/D?"),
            (2, "code-and-under_score-3d", "Code and Under_score 3D"),
            (2, "registers-1-1", "Registers-1"),
            (2, "c-10", "C++ 1.0"),
            (2, "x---y", "x - y"),
            (2, "\u{fc}ber-caf\u{e9}", "\u{dc}ber caf\u{e9}"),
        ];
        let want: Vec<(u8, String, String)> = want
            .iter()
            .map(|(l, i, t)| (*l, (*i).to_owned(), (*t).to_owned()))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn guide_json_lists_every_page_with_its_rows_in_file_order() {
        let text = format!(
            "{ROW}status = \"done\"\nissues = []\nnote = \"ok\"\nown = true\n\n\
[[capability]]\nguide = \"two/r#alpha\"\nname = \"M\"\nneed = \"m\"\nreference = \"r\"\nstatus = \"planned\"\nissues = [4]\n\n\
[[capability]]\nguide = \"one/p#beta\"\nname = \"K\"\nneed = \"k\"\nreference = \"r\"\nstatus = \"missing\"\nissues = [3]\n\n\
[[capability]]\nguide = \"one/p#alpha\"\nname = \"J\"\nneed = \"j\"\nreference = \"r\"\nstatus = \"planned\"\nissues = [2]\n"
        );
        let caps = parse(&text).unwrap();
        let json = guide_json(&caps, &chapters()).unwrap();
        let row = |name: &str, need: &str, status: &str, note: Option<&str>, own: bool| serde_json::json!({"name": name, "need": need, "status": status, "note": note, "own": own});
        let section = |id: &str, level: u8, title: &str, rows: Vec<serde_json::Value>| serde_json::json!({"id": id, "level": level, "title": title, "rows": rows});
        let page = |path: &str, alpha: Vec<serde_json::Value>, beta: Vec<serde_json::Value>| {
            serde_json::json!({
                "page": path,
                "title": format!("Page {path}"),
                "description": format!("About {path}"),
                "sections": [section("alpha", 2, "Alpha", alpha), section("beta", 3, "Beta", beta)],
            })
        };
        // Rows come in the order of the headings, then of the file: N and J are under alpha,
        // K under beta, although J comes last in the file.
        let expected = serde_json::json!({"pages": [
            page("start", vec![], vec![]),
            page("one/p", vec![
                row("N", "Need", "done", Some("ok"), true),
                row("J", "j", "planned", None, false),
            ], vec![row("K", "k", "missing", None, false)]),
            page("one/q", vec![], vec![]),
            page("two/r", vec![row("M", "m", "planned", None, false)], vec![]),
            page("two/empty", vec![], vec![]),
        ]});
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap(),
            expected,
            "{json}"
        );
        assert!(json.ends_with("}\n"), "ends with a newline");
        assert!(!json.contains("issues"), "{json}");
    }

    #[test]
    fn read_guide_orders_chapters_and_pages_and_takes_titles_from_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let w = |path: &str, title: &str, order: u32| {
            let file = dir.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                file,
                format!("---\ntitle: {title}\nsidebar:\n  order: {order}\n---\n\nbody\n"),
            )
            .unwrap();
        };
        w("zeta.md", "Zeta", 2);
        w("alpha.mdx", "Alpha", 1);
        w("b/index.mdx", "Chapter B", 4);
        w("b/two.mdx", "Two", 2);
        w("b/one.mdx", "One", 1);
        w("a/index.mdx", "Chapter A", 3);
        w("a/only.mdx", "Only", 1);
        let g = read_guide(dir.path()).unwrap();
        let shape: Vec<(String, Vec<String>)> = g
            .iter()
            .map(|c| {
                (
                    c.title.clone(),
                    c.pages.iter().map(|p| p.path.clone()).collect(),
                )
            })
            .collect();
        let s = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            shape,
            [
                (ROOT_TITLE.to_owned(), s(&["alpha", "zeta"])),
                ("Chapter A".to_owned(), s(&["a/only"])),
                ("Chapter B".to_owned(), s(&["b/one", "b/two"])),
            ]
        );
        assert_eq!(g[2].pages[0].title, "One");
        // A chapter without an index and a page without an order are errors.
        std::fs::create_dir_all(dir.path().join("c")).unwrap();
        let err = format!("{:#}", read_guide(dir.path()).unwrap_err());
        assert!(err.contains("needs an index.mdx"), "{err}");
        std::fs::remove_dir_all(dir.path().join("c")).unwrap();
        std::fs::write(dir.path().join("a/bad.mdx"), "---\ntitle: Bad\n---\n").unwrap();
        let err = format!("{:#}", read_guide(dir.path()).unwrap_err());
        assert!(err.contains("no `sidebar.order`"), "{err}");
    }

    #[test]
    fn own_rows_are_marked_and_chapters_fold() {
        let text = format!("{ROW}status = \"done\"\nissues = []\nown = true\n");
        let page = page(&parse(&text).unwrap(), &chapters(), "MARK");
        assert!(
            page.contains("| [N](/guide/one/p/#alpha) <span class=\"cap-own\""),
            "{page}"
        );
        assert!(
            page.contains("<details class=\"cap-area\">\n<summary><span class=\"cov-summary"),
            "{page}"
        );
        assert!(page.contains("</details>"), "{page}");
        let plain = format!("{ROW}status = \"done\"\nissues = []\n");
        assert!(!super::page(&parse(&plain).unwrap(), &chapters(), "MARK").contains("cap-own\""));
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
        let guide = read_guide(&root.join("docs/site/src/content/docs/guide")).unwrap();
        check_guides(&caps, &guide).unwrap();
        check_page(&page(&caps, &guide, "MARK")).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&guide_json(&caps, &guide).unwrap()).unwrap();
        let rows: usize = json["pages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|p| p["sections"].as_array().unwrap())
            .map(|s| s["rows"].as_array().unwrap().len())
            .sum();
        let on_guide = caps.iter().filter(|c| c.guide.is_some()).count();
        assert_eq!(rows, on_guide, "every guide row is on exactly one page");
        check_docs(&caps, &root.join("docs/site")).unwrap();
    }
}
