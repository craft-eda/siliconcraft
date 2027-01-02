//! The documentation site in `docs/site` (Starlight). The pages under
//! `reference/` and `coverage/` and the page `overview/capabilities.md` are generated from
//! repository files and code, never edited by hand, and ignored by git. Generating also checks
//! the citations against `docs/references.toml` (`cite`) and the capability matrix
//! `docs/capabilities.toml` (`capabilities`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Arg, Command, Subcommand};
use craft_api::knob::KnobType;
use craft_cmd_base::BuildId;
use craft_db::SectionRegistry;
use craft_db::checkpoint::format::{
    ALIGN, CHUNK_ROWS, ElemKind, FieldDoc, HEADER_FIELDS, HEADER_LEN, MANIFEST_FIELDS,
    SCHEMA_VERSION, SECTION_FIELDS,
};
use craft_db::checkpoint::sections::{OPTIONAL_GROUPS, SECTIONS};
use craft_format::coverage::{Construct, Item, report};
use sc_app::Registry;

use crate::{capabilities, cite, cmd, codelinks, coverage, labels};

#[derive(Subcommand, Clone, Copy, Default)]
pub enum Action {
    /// Write the generated reference pages (the default).
    #[default]
    Generate,
    /// Generate, check the prose with Vale, install packages from the lock file and build the
    /// static site.
    Build,
    /// Generate and start the development server.
    Serve,
}

/// The environment of the tools of the site. Astro sends usage data unless told not to. Node
/// keeps compiled code, about 100 MB, in a folder of the temp directory that nothing removes.
const SITE_ENV: &[(&str, &str)] = &[
    ("ASTRO_TELEMETRY_DISABLED", "1"),
    ("NODE_DISABLE_COMPILE_CACHE", "1"),
];

pub fn run(root: &Path, action: Action, cli: &Command) -> Result<()> {
    generate(root, cli)?;
    check_sidebar(&site_dir(root))?;
    let site = site_dir(root);
    let site = site.to_string_lossy();
    match action {
        Action::Generate => Ok(()),
        Action::Build => {
            xtask::prose::check(root)?;
            cmd::run_with(
                "pnpm",
                &[
                    "--dir",
                    &site,
                    "install",
                    "--frozen-lockfile",
                    "--prefer-offline",
                ],
                None,
                SITE_ENV,
            )?;
            cmd::run_with("pnpm", &["--dir", &site, "test"], None, SITE_ENV)?;
            run_bounded(
                "pnpm",
                &["--dir", &site, "build"],
                SITE_ENV,
                &Bounds::site_build(),
            )?;
            check_file_sizes(&site_dir(root).join("dist"), MAX_SITE_FILE_BYTES)
        }
        Action::Serve => {
            cmd::run_with(
                "pnpm",
                &[
                    "--dir",
                    &site,
                    "install",
                    "--frozen-lockfile",
                    "--prefer-offline",
                ],
                None,
                SITE_ENV,
            )?;
            cmd::run_with("pnpm", &["--dir", &site, "dev"], None, SITE_ENV)
        }
    }
}

/// Time limits of a child process that may hang after it has done its work.
pub struct Bounds {
    /// The whole run. Past it the process group is killed and the run fails.
    pub limit: Duration,
    /// The line that says the work is done (`Complete!` for the Astro build).
    pub done_marker: &'static str,
    /// How long the process may stay alive after the marker. Past it the process group is
    /// killed and the run fails: a process that does not exit after its work is a regression
    /// to fix (the Astro build is started with the V8 flags that avoid the known exit hang of
    /// Node, see `docs/site/package.json`), never a pass.
    pub grace: Duration,
}

impl Bounds {
    /// The Astro build: ten times its measured duration (`SITE_BUILD_SECS`) as the limit, and
    /// 30 s for the process to exit after it printed `Complete!`.
    pub fn site_build() -> Self {
        Self {
            limit: Duration::from_secs(SITE_BUILD_SECS * 10),
            done_marker: "Complete!",
            grace: Duration::from_secs(30),
        }
    }
}

/// Measured duration of `pnpm build` of `docs/site` (astro 7.3.8, warm cache, this host).
const SITE_BUILD_SECS: u64 = 60;

/// Runs `program args` in its own process group, echoing its output, with the time limits of
/// `bounds`. A hang kills the whole group (the Astro build starts node children) and fails with
/// a message. A process that stays alive after its done marker is killed and fails too.
#[allow(
    clippy::disallowed_methods,
    reason = "wall-clock limits of a child process, not a result"
)]
pub fn run_bounded(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    bounds: &Bounds,
) -> Result<()> {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt as _;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let shown = args.join(" ");
    eprintln!("$ {program} {shown}");
    let mut child = Command::new(program)
        .args(args)
        .envs(env.iter().copied())
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()
        .with_context(|| format!("cannot start `{program}`"))?;
    // The child leads its group, so the group id is its pid.
    let pgid = nix::unistd::Pid::from_raw(i32::try_from(child.id()).context("pid out of range")?);
    let done = Arc::new(AtomicBool::new(false));
    let reader = {
        let done = Arc::clone(&done);
        let marker = bounds.done_marker;
        let out = child.stdout.take().context("stdout is not piped")?;
        std::thread::Builder::new()
            .spawn(move || {
                for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line);
                    println!("{line}");
                    if line.contains(marker) {
                        done.store(true, Ordering::SeqCst);
                    }
                }
            })
            .context("cannot start the output reader")?
    };
    let start = Instant::now();
    let mut done_at: Option<Instant> = None;
    let kill = |child: &mut std::process::Child| {
        let _ = nix::sys::signal::killpg(pgid, nix::sys::signal::Signal::SIGKILL);
        let _ = child.wait();
    };
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if done_at.is_none() && done.load(Ordering::SeqCst) {
            done_at = Some(Instant::now());
        }
        if let Some(at) = done_at
            && at.elapsed() > bounds.grace
        {
            kill(&mut child);
            let _ = reader.join();
            bail!(
                "`{program} {shown}` printed `{}` but did not exit within {} s; its process group was killed (a hang at exit is a bug to fix, not to pass)",
                bounds.done_marker,
                bounds.grace.as_secs()
            );
        }
        if start.elapsed() > bounds.limit {
            kill(&mut child);
            let _ = reader.join();
            bail!(
                "`{program} {shown}` hung: no exit after {} s (done marker {}); its process group was killed",
                bounds.limit.as_secs(),
                if done_at.is_some() {
                    "seen"
                } else {
                    "never seen"
                }
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let _ = reader.join();
    if !status.success() {
        bail!("`{program} {shown}` failed with {status}");
    }
    Ok(())
}

/// The largest file the built site may hold. The deploy as static assets of Cloudflare Workers
/// refuses a file above 25 MiB, so the build fails 1 MiB before that.
const MAX_SITE_FILE_BYTES: u64 = 24 << 20;

/// Fails when a file under `dist` is larger than `limit` bytes, and names each one, sorted by
/// path.
fn check_file_sizes(dist: &Path, limit: u64) -> Result<()> {
    let mut large = Vec::new();
    let mut dirs = vec![dist.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?
        {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                dirs.push(entry.path());
            } else if meta.len() > limit {
                let path = entry.path();
                let rel = path.strip_prefix(dist)?;
                large.push(format!("{}: {} bytes", rel.display(), meta.len()));
            }
        }
    }
    if large.is_empty() {
        return Ok(());
    }
    large.sort();
    bail!(
        "files of the site above {limit} bytes, too large to deploy (split the page or move its data to files that it loads):\n  {}",
        large.join("\n  ")
    )
}

/// Fails when a page under `src/content/docs` is neither listed in the sidebar of
/// `astro.config.ts` nor inside an `autogenerate` directory: it would be reachable only by URL.
fn check_sidebar(site: &Path) -> Result<()> {
    let config = std::fs::read_to_string(site.join("astro.config.ts"))
        .context("reading docs/site/astro.config.ts")?;
    let docs = site.join("src/content/docs");
    let mut pages = Vec::new();
    collect_pages(&docs, &docs, &mut pages)?;
    let orphans = orphaned_pages(&config, &pages);
    if orphans.is_empty() {
        return Ok(());
    }
    bail!(
        "pages missing from the sidebar in docs/site/astro.config.ts (list them or put them in an autogenerate directory):\n  {}",
        orphans.join("\n  ")
    )
}

fn collect_pages(base: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            collect_pages(base, &path, out)?;
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("md" | "mdx")
        ) && !path
            .file_name()
            // Starlight does not load files whose name starts with `_`; directories count.
            .is_some_and(|n| n.to_string_lossy().starts_with('_'))
        {
            let rel = path.strip_prefix(base)?.with_extension("");
            let mut id = rel.to_string_lossy().replace('\\', "/");
            if id == "index" {
                continue;
            }
            if id.ends_with("/index") {
                id.truncate(id.len() - "/index".len());
            }
            out.push(id);
        }
    }
    out.sort();
    Ok(())
}

/// The text without `//` and `/* */` comments; text inside quotes is kept as it is.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quote = None;
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            out.push(c);
            if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            out.push(c);
            quote = Some(c);
        } else if c == '/' && chars.peek() == Some(&'/') {
            while chars.next_if(|&n| n != '\n').is_some() {}
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut prev = ' ';
            for n in chars.by_ref() {
                if prev == '*' && n == '/' {
                    break;
                }
                prev = n;
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The page ids (`design/platform/x`) that the config text neither lists as a string nor covers
/// with `autogenerate: { directory: "..." }`.
fn orphaned_pages(config: &str, pages: &[String]) -> Vec<String> {
    let mut listed = std::collections::BTreeSet::new();
    let mut dirs = Vec::new();
    // Only the sidebar counts: a redirect or a commented entry does not list a page.
    let sidebar = config.find("sidebar:").map_or("", |i| &config[i..]);
    let code = strip_comments(sidebar);
    // `guideSidebar()` lists every page of the guide from the folder.
    if code.contains("guideSidebar(") {
        dirs.push("guide".to_owned());
    }
    let mut rest = code.as_str();
    while let Some(i) = rest.find(['"', '\'']) {
        let quote = rest[i..].chars().next().unwrap_or('"');
        let after = &rest[i + 1..];
        let Some(j) = after.find(quote) else { break };
        let lit = &after[..j];
        let before = rest[..i].trim_end();
        if before
            .strip_suffix(':')
            .is_some_and(|k| k.trim_end().ends_with("directory"))
        {
            dirs.push(lit.trim_matches('/').to_owned());
        } else {
            listed.insert(lit.trim_matches('/').to_owned());
        }
        rest = &after[j + 1..];
    }
    pages
        .iter()
        .filter(|p| {
            !listed.contains(p.as_str())
                && !dirs.iter().any(|d| {
                    p.as_str() == d.as_str()
                        || p.strip_prefix(d.as_str())
                            .is_some_and(|r| r.starts_with('/'))
                })
        })
        .cloned()
        .collect()
}

/// The folder of the guide pages, relative to `docs/site`.
const GUIDE_DIR: &str = "src/content/docs/guide";

fn site_dir(root: &Path) -> PathBuf {
    root.join("docs/site")
}

/// Fails if two pages have the same file name.
fn check_unique(pages: &[(&str, String)]) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for (name, _) in pages {
        if !seen.insert(*name) {
            bail!("two generated pages are named {name}");
        }
    }
    Ok(())
}

fn generate(root: &Path, cli: &Command) -> Result<()> {
    let stamp = git_stamp(root);
    if let Some(s) = &stamp {
        eprintln!("docs: {}", s.text());
    } else {
        eprintln!("note: no version control history here, so the pages carry no build line");
    }
    let docs = site_dir(root).join("src/content/docs");
    let out = docs.join("reference");
    let coverage_out = docs.join("coverage");
    let read = |rel: &str| {
        std::fs::read_to_string(root.join(rel)).with_context(|| format!("cannot read {rel}"))
    };
    let build = docs_build_id();
    let reg =
        Registry::standard(&build).map_err(|d| anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let sc = craft_cli::args::command(&reg, &build);
    let pages: Vec<(&str, String)> = vec![
        ("glossary.md", glossary_page(&read("GLOSSARY.md")?)),
        ("xtask.md", commands_page(cli)),
        ("siliconcraft.md", sc_page(&sc)),
        ("knobs.md", knobs_page(&reg)),
        ("flow-file.md", flow_page()),
        ("config-files.md", config_page()),
        ("events.md", events_page()),
        ("event-kinds.md", event_kinds_page()),
        ("metrics.md", metrics_page()),
        ("design-fields.md", design_fields_page()),
        ("sarif.md", sarif_page()),
        ("run-directory.md", run_dir_page()),
        ("labels.md", labels_page(&read(".github/labels.tsv")?)?),
        (
            "checkpoint-format.md",
            checkpoint_page(&sc_app::sections::section_registry()),
        ),
        ("sclib.md", sclib_page()),
        ("slang-exchange.md", slang_exchange_page()),
        ("codes.md", codes_page()),
        ("bibliography.md", bibliography_page()),
    ];
    let mut coverage_pages: Vec<(&str, String)> = vec![("index.md", coverage_index()?)];
    coverage_pages.extend(format_pages()?);
    let references = cite::parse(&read("docs/references.toml")?)?;
    cite::check(&docs, &references, MARKER)?;
    let codes = codelinks::table();
    codelinks::check(&docs, &codes, MARKER)?;
    let caps = capabilities::parse(&read("docs/capabilities.toml")?)?;
    let guide = capabilities::read_guide(&site_dir(root).join(GUIDE_DIR))?;
    capabilities::check_guides(&caps, &guide)?;
    capabilities::check_docs(&caps, &site_dir(root))?;
    let caps_page = capabilities::page(&caps, &guide, MARKER);
    capabilities::check_page(&caps_page)?;
    let keys: Vec<String> = references.keys().cloned().collect();
    let archs =
        capabilities::parse_architectures(&read("docs/capabilities.toml")?, &caps, &keys, root)?;
    let lowering_path = root.join(capabilities::BIT_LOWERING_PAGE);
    let lowering = std::fs::read_to_string(&lowering_path)
        .with_context(|| format!("cannot read {}", lowering_path.display()))?;
    let lowering_fresh =
        capabilities::splice_architectures(&lowering, &capabilities::architecture_table(&archs))?;
    if lowering_fresh != lowering {
        std::fs::write(&lowering_path, lowering_fresh)
            .with_context(|| format!("cannot write {}", lowering_path.display()))?;
    }
    write_pages(&out, &pages)?;
    let command_files = command_pages(&reg);
    let command_refs: Vec<(&str, String)> = command_files
        .iter()
        .map(|(n, t)| (n.as_str(), t.clone()))
        .collect();
    write_pages(&out.join("commands"), &command_refs)?;
    let pass_files = pass_pages(&reg);
    let pass_refs: Vec<(&str, String)> = pass_files
        .iter()
        .map(|(n, t)| (n.as_str(), t.clone()))
        .collect();
    write_pages(&out.join("passes"), &pass_refs)?;
    let generated = site_dir(root).join("generated");
    std::fs::create_dir_all(&generated)
        .with_context(|| format!("cannot create {}", generated.display()))?;
    let codes_json = generated.join("codes.json");
    std::fs::write(&codes_json, serde_json::to_string_pretty(&codes)? + "\n")
        .with_context(|| format!("cannot write {}", codes_json.display()))?;
    let build_json = generated.join("build.json");
    std::fs::write(&build_json, stamp_json(stamp.as_ref())? + "\n")
        .with_context(|| format!("cannot write {}", build_json.display()))?;
    let benchmarks_json = generated.join("benchmarks.json");
    std::fs::write(&benchmarks_json, crate::benchmarks::generate(root)?)
        .with_context(|| format!("cannot write {}", benchmarks_json.display()))?;
    let capabilities_json = generated.join("capabilities.json");
    std::fs::write(&capabilities_json, capabilities::guide_json(&caps, &guide)?)
        .with_context(|| format!("cannot write {}", capabilities_json.display()))?;
    write_pages(&coverage_out, &coverage_pages)?;
    let caps_path = docs.join("overview/capabilities.md");
    std::fs::write(&caps_path, caps_page)
        .with_context(|| format!("cannot write {}", caps_path.display()))
}

/// The commit a site is built from. The time is the commit date, not the wall clock, so a
/// rebuild of one commit is identical.
#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    commit: String,
    dirty: bool,
    /// The commit date in UTC, `YYYY-MM-DD HH:MM`.
    time: String,
}

impl Stamp {
    fn short(&self) -> &str {
        &self.commit[..self.commit.len().min(7)]
    }

    fn suffix(&self) -> String {
        format!(", commit of {} UTC", self.time)
    }

    /// The line as plain text, as the footer shows it.
    fn text(&self) -> String {
        let dirty = if self.dirty { "+dirty" } else { "" };
        format!("Built from {}{dirty}{}", self.short(), self.suffix())
    }
}

/// The stamp as the footer reads it; `null` when there is none.
fn stamp_json(stamp: Option<&Stamp>) -> Result<String> {
    let value = match stamp {
        None => serde_json::Value::Null,
        Some(s) => serde_json::json!({
            "commit": s.commit,
            "short": s.short(),
            "dirty": s.dirty,
            "suffix": s.suffix(),
        }),
    };
    Ok(serde_json::to_string_pretty(&value)?)
}

/// Runs the version control tool in `root`; `None` when it is missing or fails.
fn git_out(root: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .env("TZ", "UTC")
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

fn git_stamp(root: &Path) -> Option<Stamp> {
    let commit = git_out(root, &["rev-parse", "HEAD"])?.trim().to_string();
    let time = git_out(
        root,
        &[
            "show",
            "-s",
            "--format=%cd",
            "--date=format-local:%Y-%m-%d %H:%M",
            "HEAD",
        ],
    )?
    .trim()
    .to_string();
    let dirty = !git_out(root, &["status", "--porcelain"])?.trim().is_empty();
    if commit.is_empty() || time.is_empty() {
        return None;
    }
    Some(Stamp {
        commit,
        dirty,
        time,
    })
}

/// The bibliography: every entry of `docs/references.toml`. The site's citation plugin expands
/// the `::bibliography` directive, so the entries are formatted in one place.
fn bibliography_page() -> String {
    let mut out = header("Bibliography", "docs/references.toml");
    out.push_str(
        "Every published source the documentation cites or draws on, by key, with a short note on what it gives SiliconCraft. A page cites an entry as `[@key]` or \
`[@key, p. 12]`; see [Writing design pages](/contributing/writing-design-pages/).\n\n::bibliography\n",
    );
    out
}

/// Writes `pages` into `dir` and removes the generated pages of `dir` that are not among them.
fn write_pages(dir: &Path, pages: &[(&str, String)]) -> Result<()> {
    check_unique(pages)?;
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let keep: Vec<&str> = pages.iter().map(|(n, _)| *n).collect();
    remove_stale(dir, &keep)?;
    for (name, text) in pages {
        let path = dir.join(name);
        std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

/// Deletes the `*.md` files in `dir` that carry the generated marker and are not in `keep`.
/// A file without the marker is hand-written and stays.
fn remove_stale(dir: &Path, keep: &[&str]) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let path = entry?.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if path.extension().is_none_or(|e| e != "md") || keep.contains(&name) {
            continue;
        }
        if std::fs::read_to_string(&path).is_ok_and(|t| t.contains(MARKER)) {
            std::fs::remove_file(&path)
                .with_context(|| format!("cannot remove {}", path.display()))?;
        }
    }
    Ok(())
}

/// The comment that `generate` writes into every page. A page with this comment that is no
/// longer generated is stale and is removed.
pub(crate) const MARKER: &str = "<!-- generated by cargo xtask docs -->";

/// The front matter and the note that start every generated page.
fn header(title: &str, source: &str) -> String {
    format!(
        "---\ntitle: {title}\n---\n\n{MARKER}\n\nThis page is generated from `{source}`. Do not edit it.\n\n"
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
    let mut out = header("Repository helpers", "xtask/src");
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
    if let Some(about) = cmd.get_long_about().or_else(|| cmd.get_about()) {
        let _ = writeln!(out, "{about}\n");
    }
    render_args(out, cmd, "Arguments");
    for sub in cmd.get_subcommands().filter(|s| s.get_name() != "help") {
        render_command(out, sub, &path, depth + 1);
    }
}

/// The argument list of `cmd` under `title`, without help and version.
fn render_args(out: &mut String, cmd: &Command, title: &str) {
    let args: Vec<&Arg> = cmd
        .get_arguments()
        .filter(|a| !matches!(a.get_id().as_str(), "help" | "version"))
        .collect();
    if args.is_empty() {
        return;
    }
    let _ = writeln!(out, "{title}:\n");
    for arg in args {
        let help = arg.get_help().map(ToString::to_string).unwrap_or_default();
        let _ = writeln!(out, "- `{}`: {help}", arg_label(arg));
    }
    out.push('\n');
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

/// Escapes text for a Markdown table cell that may hold inline HTML. A `$name` outside a code
/// span (a system task name) becomes a code span: the site reads `$...$` as math.
fn escape(text: &str) -> String {
    code_dollar_names(&text.replace('|', "\\|").replace('<', "&lt;"))
}

/// Wraps every `$name` that is outside a code span in a code span.
fn code_dollar_names(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_code = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '`' {
            in_code = !in_code;
            out.push(c);
        } else if c == '$'
            && !in_code
            && chars
                .peek()
                .is_some_and(|n| n.is_ascii_alphabetic() || *n == '_')
        {
            out.push_str("`$");
            while let Some(n) =
                chars.next_if(|n| n.is_ascii_alphanumeric() || *n == '_' || *n == '$')
            {
                out.push(n);
            }
            out.push('`');
        } else {
            out.push(c);
        }
    }
    out
}

/// A code span for a table cell: `|` is escaped, and the fence is one backtick longer than the
/// longest run of backticks in the text (with a space inside when the text starts or ends with
/// one).
fn code_span(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{}{pad}{fence}", text.replace('|', "\\|"))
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

/// The checkpoint format reference, rendered from the format tables in `craft-db` and the
/// extensions of `reg`.
fn checkpoint_page(reg: &SectionRegistry) -> String {
    let mut out = header("Checkpoint format", "crates/craft-db/src/checkpoint");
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
history or library tables. For a design with a library set it records the corner and, for each \
library file, the path as given and the body digest. The reader opens the files again and \
compares the digests; a file that is missing or has another digest gives a library error.\n\n\
A file with an older schema version is rejected with a hint to run `db.migrate`. A file with a \
newer version is rejected.\n\n\
Crates above the database store their data in extension sections, such as `word.*` or `bit.*`. \
Each extension has a name and lists its sections; every section is named `<name>.<rest>`. The \
reader is given the list of extensions it knows. A section that is neither a core section nor \
listed by a known extension is an error. An extension is present when any of its sections is, and \
then all of them must be; an extension with no section in the file is absent. A string pool is a section \
`<p>.offsets` plus a section `<p>.bytes` with the same prefix `<p>`, for example \
`<name>.strings.offsets` and `<name>.strings.bytes`; a section whose name ends in `.bytes` or \
`.offsets` may be as long as the core name pool. A datapath region tag in an extension must be \
below the row count of the region table. Extension sections are listed after \
the core sections.\n\n"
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
    out.push_str(
        "\n### Optional core sections\n\nThese sections are written only when the design needs them, each group \
all together or not at all: the corners after the first (written with more than one corner), \
the modes of the constraint files (written when a file is in a mode other than `default`) and \
the scenarios (written when the design declares scenarios). A design without them writes the \
same bytes as one that never had the feature.\n\n\
| Name | Element type | Size in bytes | Reason |\n|---|---|---|---|\n",
    );
    for s in OPTIONAL_GROUPS.iter().flat_map(|g| g.iter()) {
        let _ = writeln!(
            out,
            "| `{}` | `{}` | {} | {} |",
            s.name,
            escape(s.kind.name()),
            s.kind.size(),
            escape(s.doc)
        );
    }
    for def in reg.extensions() {
        let _ = write!(
            out,
            "\n### Extension `{}`\n\n{}\n\n\
| Name | Element type | Size in bytes | Reason |\n|---|---|---|---|\n",
            def.name,
            escape(def.about)
        );
        for s in def.sections {
            let _ = writeln!(
                out,
                "| `{}` | `{}` | {} | {} |",
                s.name,
                escape(s.kind.name()),
                s.kind.size(),
                escape(s.doc)
            );
        }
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

/// A coverage page: the numbers, then one table per context in table order with the version and
/// reference of the inventory entries.
pub(crate) fn coverage_page(
    title: &str,
    source: &str,
    constructs: &[Construct],
    items: &[Item<'_>],
    writes: &[(&str, &str)],
    reference: &str,
) -> String {
    let mut out = header(title, source);
    if !reference.is_empty() {
        let _ = writeln!(out, "Reference: {reference}\n");
    }
    out.push_str("An ignored construct gives one note with a count. An unknown construct gives one warning with a count. The [overview](/coverage/#levels) defines the four levels.\n\n");
    if items.iter().any(|i| i.note == "parser only") {
        out.push_str("Entries marked parser only cite the Si2 parser grammar, because the Language References do not describe them.\n\n");
    }
    out.push_str("## Numbers\n\n");
    out.push_str(&coverage::summary_markdown(
        items.len(),
        &report(constructs, items),
    ));
    out.push_str("## Constructs\n\n");
    construct_tables(&mut out, constructs, items, writes);
    out
}

/// One table per context in table order.
fn construct_tables(
    out: &mut String,
    constructs: &[Construct],
    items: &[Item<'_>],
    writes: &[(&str, &str)],
) {
    let written = !writes.is_empty();
    let mut contexts: Vec<&str> = Vec::new();
    for c in constructs {
        if !contexts.contains(&c.context) {
            contexts.push(c.context);
        }
    }
    let known = coverage::known_codes();
    for ctx in contexts {
        let _ = writeln!(out, "### {ctx}\n");
        let counts = coverage::row_counts(constructs, ctx);
        let _ = writeln!(out, "{}\n", coverage::filter_toggles(&counts));
        out.push_str("| Construct | Support | Note |");
        out.push_str(" Version | Reference |");
        let cols = 5 + usize::from(written);
        if written {
            out.push_str(" Written |");
        }
        out.push('\n');
        out.push_str(&"|---".repeat(cols));
        out.push_str("|\n");
        for c in constructs.iter().filter(|c| c.context == ctx) {
            let _ = write!(
                out,
                "| {} | {} | {} |",
                code_span(c.name),
                coverage::status(c.support),
                coverage::link_codes(&escape(c.note), &known)
            );
            let (version, reference) = coverage::sources(constructs, items, c);
            let _ = write!(out, " {} | {} |", escape(&version), escape(&reference));
            if written {
                let mark = if writes.contains(&(ctx, c.name)) {
                    "yes"
                } else {
                    ""
                };
                let _ = write!(out, " {mark} |");
            }
            out.push('\n');
        }
        out.push('\n');
    }
}

/// The coverage overview: the definitions of the four levels, then one table with a row per
/// format.
fn coverage_index() -> Result<String> {
    let mut out = format!(
        "---\ntitle: Coverage\n---\n\n{MARKER}\n\nThis page is generated from the construct tables \
and inventories of the readers. Do not edit it.\n\n"
    );
    out.push_str(
        "Every reader classifies each construct of the published reference of its format. \
A construct is in one of four levels.\n\n",
    );
    let _ = writeln!(out, "{}\n", coverage::level_definitions());
    out.push_str(
        "The table has one row per format. The bar splits the constructs of the inventory by level, \
in the order of the columns.\n\n",
    );
    out.push_str(
        "| Format | Reference edition | Constructs | Supported | Ignored | Warned | Error | Share |\n\
|---|---|---:|---:|---:|---:|---:|---|\n",
    );
    for f in coverage::FORMATS {
        let r = report(f.table, &f.items()?);
        let t = &r.total;
        let _ = writeln!(
            out,
            "| [{}](/coverage/{}/) | {} | {} | {} | {} | {} | {} | {} |",
            f.name,
            coverage::slug(f),
            escape(&coverage::edition(f)),
            t.total(),
            t.supported,
            t.ignored,
            t.warned,
            t.error,
            coverage::bar(f.name, t)
        );
    }
    Ok(out)
}

/// One coverage page per format, as `(file name, text)`.
fn format_pages() -> Result<Vec<(&'static str, String)>> {
    coverage::FORMATS
        .iter()
        .map(|f| {
            let text = coverage_page(
                f.title,
                f.source,
                f.table,
                &f.items()?,
                f.writes,
                f.reference,
            );
            Ok((f.page, text))
        })
        .collect()
}

/// The diagnostic code reference: one table per crate, from the registries.
fn codes_page() -> String {
    let mut out = header("Diagnostic codes", "the CODES tables of the crates");
    out.push_str(
        "Every diagnostic has a stable code: two to four capital letters and four digits. \
The severity of a code is in its explanation. Where a code has more than one severity, the \
explanation says when each applies.\n\n",
    );
    for krate in sc_app::codes::registered() {
        let _ = writeln!(out, "## `{}`\n\n{}\n", krate.krate, krate.about);
        out.push_str("| Code | Summary | Explanation |\n|---|---|---|\n");
        let mut codes: Vec<_> = krate.codes.iter().flat_map(|t| t.iter()).collect();
        codes.sort_by_key(|c| c.code.as_str());
        for c in codes {
            let _ = writeln!(
                out,
                "| `{}` | <a id=\"{}\"></a>{} | {} |",
                c.code.as_str(),
                c.code.as_str(),
                escape(c.summary),
                escape(
                    &c.explanation
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            );
        }
        out.push('\n');
    }
    out
}

/// The build id that the reference pages use. It has no commit, so generating the pages
/// does not depend on the environment and craft-cli does not rebuild.
fn docs_build_id() -> BuildId {
    BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false)
}

/// The `siliconcraft` command reference: the global options, then every command.
fn sc_page(sc: &Command) -> String {
    let mut out = header("Command reference", "craft_cli::args::command");
    if let Some(about) = sc.get_about() {
        let _ = writeln!(out, "{about}\n");
    }
    out.push_str("Run every command as `siliconcraft <command>`.\n\n");
    render_args(&mut out, sc, "Global options");
    out.push_str(
        "The full help of each registry command, with its options, knobs, facts, diagnostics and examples, is on its own page: see [Commands](/reference/commands/). `siliconcraft help <command>` prints the same text.\n\n",
    );
    // `help` is a command of `siliconcraft`, not the one clap adds.
    for sub in sc.get_subcommands() {
        render_command(&mut out, sub, "siliconcraft", 2);
    }
    out
}

/// The URL of the reference page of command `id`.
fn command_link(id: &str) -> String {
    format!("/reference/commands/{}/", command_slug(id))
}

/// The page name of command `id`: the dots become dashes (`place.legalize` is
/// `place-legalize`).
fn command_slug(id: &str) -> String {
    id.replace('.', "-")
}

/// The index of the command pages and one page per registry command, rendered by the same code
/// as `siliconcraft help <command>` (`sc_app::help`). The pages are hidden from the sidebar, so the index
/// is the way in.
fn command_pages(reg: &Registry) -> Vec<(String, String)> {
    let fmt = sc_app::help::Format::Markdown { link: command_link };
    let mut index = header("Commands", "sc_app::help");
    index.push_str(
        "Every registry command has a page with its description, options, knobs, facts, diagnostics and examples. `siliconcraft help <command>` and `siliconcraft <command> --help` print the same text. The options common to all commands are on the [command reference](/reference/siliconcraft/); the knobs are on the [knob reference](/reference/knobs/).\n\n",
    );
    index.push_str(&sc_app::help::command_list(reg, fmt));
    let mut pages = vec![("index.md".to_owned(), index)];
    for c in reg.commands() {
        let meta = c.meta();
        let body = sc_app::help::command(reg, meta.id, fmt).unwrap_or_default();
        let page = format!(
            "---\ntitle: {}\ndescription: {}\nsidebar:\n  hidden: true\n---\n\n{MARKER}\n\nThis page is generated from the command registry. `siliconcraft help {}` prints the same text. Do not edit it.\n\n{}\n\n{body}",
            meta.id,
            serde_json::to_string(meta.summary).unwrap_or_default(),
            meta.id,
            meta.summary
        );
        pages.push((format!("{}.md", command_slug(meta.id)), page));
    }
    pages
}

/// The index of the pass pages and one page per pass, rendered by the same code as
/// `siliconcraft help pass <name>` (`sc_app::help`). The pages are hidden from the sidebar, so the index is
/// the way in.
fn pass_pages(reg: &Registry) -> Vec<(String, String)> {
    let fmt = sc_app::help::Format::Markdown { link: command_link };
    let mut index = header("Passes", "sc_app::help");
    index.push_str(
        "A pass is one transforming step inside a command. This list holds every pass the tool can run: the passes of the stages of `synthesize` and of `elaborate`, the passes of `optimize` (each in its phase), and the passes that [`pass.run`](/reference/commands/pass-run/) runs on an IR text. Each entry names the commands that run it, with the stage or phase. A flow step names the passes of its command, in order and with options, in its `pipeline` key; the grammar is on the [flow file](/reference/flow-file/) page. The stage `lower` of `synthesize` runs the passes that the key names in the order of its default pipeline (`memory_map`, `sroa`, `ff_extract`, `expand_array_get`, `expand_shiftx`, `csa_merge`, `lower`), whatever order the key writes them in; a pass the key leaves out does not run. Each pass has a page with its IR, check, options, facts and diagnostics. `siliconcraft help pass <name>` prints the same text.\n\n",
    );
    index.push_str(&sc_app::help::pass_list(fmt));
    let mut pages = vec![("index.md".to_owned(), index)];
    for name in sc_app::help::pass_names() {
        let body = sc_app::help::pass(reg, name, fmt).unwrap_or_default();
        let page = format!(
            "---\ntitle: {name}\nsidebar:\n  hidden: true\n---\n\n{MARKER}\n\nThis page is generated from the pass descriptions. `siliconcraft help pass {name}` prints the same text. Do not edit it.\n\n{body}"
        );
        pages.push((format!("{name}.md"), page));
    }
    pages
}

/// The type and allowed values of a knob.
fn knob_type(ty: &KnobType) -> String {
    match ty {
        KnobType::Bool => "bool".to_owned(),
        KnobType::Int { .. } => format!("int, {}", ty.range_text().unwrap_or_default()),
        KnobType::Float { .. } => format!("float, {}", ty.range_text().unwrap_or_default()),
        KnobType::Choice { values } => format!("one of {}", values.join(", ")),
        KnobType::Map { values } => format!("table to one of {}", values.join(", ")),
        KnobType::List => "list of strings".to_owned(),
    }
}

/// The serialised (`snake_case`) name of a value, such as `non_semantic`.
fn serial<T: serde::Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

/// The knob reference: one row per knob.
fn knobs_page(reg: &Registry) -> String {
    let mut out = header("Knob reference", "sc_app::Registry");
    out.push_str(
        "A knob is a named setting with a type, a default, a class and a stability tier. \
Class and stability are shown as they are written in `config.lock`. `siliconcraft help knob <name>` prints the same facts for one knob.\n\n\
## Precedence\n\n\
A knob value comes from the default, then the flow `[knobs]` table, then the `knobs` of a step, \
then `--set`. A value at a higher level replaces the lower one as a whole. A table knob or a \
list knob is replaced, never merged. A list knob is an array of strings in the order given: \
`--set 'name=[\"a\", \"b\"]'`. `run.threads` applies to the whole run, so a step may not set it.\n\n\
## Knobs\n\n\
| Name | Type | Default | Class | Stability | Provenance | Read by | Description |\n\
|---|---|---|---|---|---|---|---|\n",
    );
    for k in reg.knobs() {
        let readers: Vec<String> = reg
            .commands()
            .map(craft_api::command::ErasedCommand::meta)
            .filter(|m| {
                m.knobs
                    .iter()
                    .any(|ns| k.name == *ns || k.name.starts_with(&format!("{ns}.")))
            })
            .map(|m| format!("[`{}`]({})", m.id, command_link(m.id)))
            .collect();
        let _ = writeln!(
            out,
            "| `{}` | {} | `{}` | {} | {} | {} | {} | {} |",
            k.name,
            escape(&knob_type(&k.ty)),
            escape(&serde_json::to_string(&k.default).unwrap_or_default()),
            serial(&k.class),
            serial(&k.stability),
            escape(&k.provenance.to_string()),
            if readers.is_empty() {
                "none".to_owned()
            } else {
                readers.join(", ")
            },
            escape(&one_line(Some(&serde_json::Value::String(k.doc.clone()))))
        );
    }
    let _ = write!(out, "\nKnob schema hash: `{}`\n", reg.schema_hash());
    out
}

/// The flow file reference.
fn flow_page() -> String {
    let mut out = header("Flow file", "sc_app::flow::FlowFile");
    out.push_str(
        "A flow is a TOML file. It has an optional `[knobs]` table and a list of `[[step]]` \
tables in run order. Each step takes the output of the previous step, or of the step named by \
`after`. A disabled step is skipped, and its children take its input.\n\n\
Knob values follow the precedence rule in the knob reference.\n\n\
## Pipeline\n\n\
A step may name the passes its command runs, in the `pipeline` key. Only a command with a \
default pipeline takes it: `siliconcraft help <command>` shows the default, and the [passes](/reference/passes/) \
have their own pages. Without the key the command runs its default pipeline, and the step is \
hashed as before.\n\n\
```toml\n\
[[step]]\n\
path = \"gate\"\n\
command = \"synthesize\"\n\
pipeline = \"bit(seq_constprop, scorr, dce, clock_gating{min_width=2})\"\n\
```\n\n\
The text is an anchor, the IR of the command (`word`, `bit`, `netlist` or `placed`), and a list of \
passes in parentheses. A pass may have options in braces. A nest `unit(...)` runs its list per \
unit of the IR (`bit`: `scopes`, `regions`, `cones`; `netlist`: `regions`, `nets`; `placed`: \
`windows`; `word`: `modules`) and holds only passes that work per unit.\n\n\
```text\n\
pipeline := anchor \"(\" list \")\"\n\
list     := item (\",\" item)*\n\
item     := pass | nest\n\
pass     := name options?\n\
options  := \"{\" opt (\",\" opt)* \"}\"\n\
opt      := key \"=\" value\n\
nest     := unit \"(\" list \")\"\n\
```\n\n\
A value is a boolean, an integer, a float, a string or an array of strings. Spaces are free.\n\n\
- An option sets one knob of its pass, for that pass only. It is checked and ranged like any knob \
and wins over the step table and the flow `[knobs]`. `--set` of the same knob is an error, and a \
pass that does not read its option is an error. A knob that another command replays (`equiv.*`, \
`synth.seq_constprop`, `synth.scorr`, `synth.clock_gating.enable`) is never an \
option; set it as a knob.\n\
- The passes keep the order of `after`: a pass that consumes the result of another comes later. A \
pass appears at most once.\n\
- A pass with an enable knob is named if and only if the knob is on for the step.\n\
- The step key holds the canonical text (no spaces, options sorted by name, floats exact, arrays in \
the order given) whenever the key is present, also when it spells out the default pipeline. \
`config.lock` and the `step_begin` event name the pipeline only when it differs from the default.\n\
- The facts of the step are those of its command frame and the passes named, walked in order.\n\n",
    );
    let schema = schemars::schema_for!(sc_app::flow::FlowFile);
    render_schema(&mut out, "FlowFile", schema.as_value());
    out
}

/// The `config.lock` and `config.local` reference.
fn config_page() -> String {
    let mut out = header("Config files", "sc_app::config");
    out.push_str(
        "`config.lock` holds what fixes the deterministic outputs of a run: the identity of \
the tool, the semantic knobs, the step hashes and the digests of the input files. It is the same \
at any thread count. `config.local` holds the knobs that do not change results, such as the \
thread count.\n\n\
Knob values follow the precedence rule in the knob reference.\n\n",
    );
    let lock = schemars::schema_for!(sc_app::config::ConfigLock);
    let local = schemars::schema_for!(sc_app::config::ConfigLocal);
    let mut seen = std::collections::BTreeSet::new();
    for (name, schema) in [("ConfigLock", &lock), ("ConfigLocal", &local)] {
        let root = schema.as_value();
        render_type(&mut out, name, root);
        let mut defs: Vec<_> = root
            .get("$defs")
            .and_then(|d| d.as_object())
            .map(|d| d.iter().collect())
            .unwrap_or_default();
        defs.sort_by(|a, b| a.0.cmp(b.0));
        for (n, def) in defs {
            if seen.insert(n.clone()) {
                render_type(&mut out, n, def);
            }
        }
    }
    out
}

/// The `events.jsonl` reference.
fn events_page() -> String {
    let mut out = header("Events", "craft_api::event::Event");
    out.push_str(
        "`events.jsonl` has one JSON object per line: a step start, a diagnostic, a loop row or stop, \
or a step end. It has no wall-clock time, progress or host data. The `kind` field of each \
line is the tag that names the variant: `step_begin`, `diagnostic`, `row`, `stop` or \
`step_end`. The kind of the loop of a `row` or `stop` is the field `row_kind`; the kinds and \
their fields are on the [event kinds](/reference/event-kinds/) page.\n\n\
## Order\n\n\
Events are ordered by step index, task key and sequence number. The order does not depend on \
the thread count. The rows and stops of a step come after its diagnostics, grouped by loop \
and sorted by iteration.\n\n\
## Run-start notes\n\n\
A run can write notes before its first step. They belong to no step, so their `step` is the \
empty string `\"\"`, and they are the first lines of the file. They are `APP0502` (an input run \
was given but not read) and `APP0503` (the build has no `parquet` feature). The severity \
policy (`diag.policy`) applies to them like to any other diagnostic.\n\n",
    );
    let schema = schemars::schema_for!(craft_api::event::Event);
    render_schema(&mut out, "Event", schema.as_value());
    out
}

/// The rows of the final table of a kind, in words.
fn cadence_text(c: &craft_api::progress::Cadence) -> String {
    let every = match c.every {
        0 => "no fixed cadence".to_owned(),
        1 => "every iteration".to_owned(),
        n => format!("every {n} iterations"),
    };
    match c.headline_change {
        Some(change) => format!("{every} and a row where the headline moves by {change}"),
        None => every,
    }
}

/// The loop row kinds: one section per entry of `craft_api::progress::KINDS`, with its fields,
/// stops, cadence and detail.
#[allow(clippy::too_many_lines, reason = "one page, one section per kind")]
fn event_kinds_page() -> String {
    use craft_api::progress::{Change, Detail, Good, StopClass};
    let mut out = header("Event kinds", "craft_api::progress::KINDS");
    out.push_str(
        "A loop that runs many iterations sends one row per iteration and one stop when it ends. \
The kind of the loop says what a row holds: one value per field, in the order of the table. \
The rows and stops go into `events.jsonl` as the `row` and `stop` events (the kind is the \
field `row_kind`) and into `stream.jsonl`. The terminal view draws the table, the chart and the \
detail of a kind from this schema.\n\n",
    );
    for k in craft_api::progress::KINDS {
        let _ = writeln!(out, "## `{}`\n", k.name);
        let headline = k
            .headline
            .iter()
            .map(|h| format!("`{h}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "Headline: {headline}.\n");
        let _ = writeln!(
            out,
            "Final table: {}, with the first and the last row.\n",
            cadence_text(&k.cadence)
        );
        if let Some((name, value)) = k.target {
            let _ = writeln!(
                out,
                "Target: `{name}`, {value} unless a row carries the value of its run.\n"
            );
        }
        out.push_str(
            "| Field | Label | Stored unit | Shown unit | Scale | Good | Bad | Decimals | Change | Group | Final table |\n\
|---|---|---|---|---|---|---|---|---|---|---|\n",
        );
        for f in k.fields {
            let good = match f.good {
                Good::Up => "up",
                Good::Down => "down",
                Good::Neutral => "none",
            };
            let bad = match (f.bad_if_below, f.bad_if_above) {
                (Some(b), Some(a)) => format!("below {b}, above {a}"),
                (Some(b), None) => format!("below {b}"),
                (None, Some(a)) => format!("above {a}"),
                (None, None) => String::new(),
            };
            let change = match f.change {
                Change::Absolute => "before and after",
                Change::Relative => "percent",
            };
            let decimals = if f.sci {
                format!("{} (scientific)", f.decimals)
            } else {
                f.decimals.to_string()
            };
            let _ = writeln!(
                out,
                "| `{}` | {} | {} | {} | {} | {good} | {} | {decimals} | {change} | {} | {} |",
                f.name,
                escape(f.label),
                escape(f.unit),
                escape(f.shown_unit),
                f.scale,
                escape(&bad),
                f.group.unwrap_or(""),
                if f.final_table { "yes" } else { "no" }
            );
        }
        out.push_str("\n| Stop | Class | Text |\n|---|---|---|\n");
        for s in k.stops {
            let class = match s.class {
                StopClass::Reached => "reached",
                StopClass::GaveUp => "gave up",
                StopClass::Failed => "failed",
            };
            let _ = writeln!(out, "| `{}` | {class} | {} |", s.code, escape(s.text));
        }
        out.push('\n');
        match k.detail {
            Detail::None => {}
            Detail::Histogram { labels, .. } => {
                let (title, subtitle, legend) = k.detail.text();
                let _ = writeln!(
                    out,
                    "Detail: a histogram, `{title}`{}{}. Bins: {}.\n",
                    if subtitle.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", escape(subtitle))
                    },
                    if legend.is_empty() {
                        String::new()
                    } else {
                        format!(", legend \"{}\"", escape(legend))
                    },
                    labels
                        .iter()
                        .map(|l| format!("`{l}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            Detail::Bars { labels, .. } => {
                let (title, subtitle, legend) = k.detail.text();
                let _ = writeln!(
                    out,
                    "Detail: bars, `{title}`{}{}. {}\n",
                    if subtitle.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", escape(subtitle))
                    },
                    if legend.is_empty() {
                        String::new()
                    } else {
                        format!(", legend \"{}\"", escape(legend))
                    },
                    labels.map_or_else(
                        || "The labels come with each detail event.".to_owned(),
                        |l| format!(
                            "Bars: {}.",
                            l.iter()
                                .map(|x| format!("`{x}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    )
                );
            }
        }
    }
    out
}

/// The `metrics.parquet` reference: one row per column.
fn metrics_page() -> String {
    let mut out = header("Metrics", "sc_app::sink::parquet::METRICS_COLUMNS");
    out.push_str(
        "`metrics.parquet` has one row per metric, in the order the steps recorded them. It is \
a Parquet file with one row group and no compression.\n\n\
| Column | Type | Nullable |\n|---|---|---|\n",
    );
    for (name, ty, nullable) in sc_app::sink::parquet::METRICS_COLUMNS {
        let _ = writeln!(
            out,
            "| `{name}` | `{ty}` | {} |",
            if *nullable { "yes" } else { "no" }
        );
    }
    out
}

/// The fields of the objects of the design queries, from the object model of `sc_cmd_view::inspect`.
fn design_fields_page() -> String {
    use sc_cmd_view::inspect::model;
    let mut out = header("Design object fields", "sc_cmd_view::inspect::model");
    out.push_str(
        "`design.find` and `design.object` read one object model. Every object has the base \
properties below; `design.object` lists the fields of its kind under `fields`, each a name and a \
text value. A field that does not apply to the object (a position of an unplaced instance) is \
absent. A reference is the kind and the name, for example `inst:u0` (see [querying the \
design](/guide/working/querying-the-design/)).\n\n## Base properties\n\n| Name | Type | Meaning |\n|---|---|---|\n",
    );
    for (name, ty, doc) in model::BASE {
        let _ = writeln!(out, "| `{name}` | `{ty}` | {} |", escape(doc));
    }
    for kind in model::ALL_KINDS {
        let _ = write!(
            out,
            "\n## {}\n\nReference prefix `{}:`. Order of `design.find`: {}\n",
            kind.name(),
            model::prefix(kind),
            escape(model::order_of(kind))
        );
        let fields: Vec<_> = model::fields_of(kind).collect();
        if fields.is_empty() {
            out.push_str("\nNo fields besides the base properties.\n");
            continue;
        }
        out.push_str("\n| Field | Type | Meaning |\n|---|---|---|\n");
        for f in fields {
            let _ = writeln!(
                out,
                "| `{}` | `{}` | {} |",
                f.name,
                f.ty.name(),
                escape(f.doc)
            );
        }
    }
    out
}

/// The SARIF mapping reference.
fn sarif_page() -> String {
    let mut out = header("SARIF output", "sc_app::sink::sarif::SARIF_MAPPING");
    out.push_str(
        "`--sarif` writes the diagnostics of a run as a SARIF log. Each diagnostic field maps \
to one SARIF field.\n\n| Diagnostic field | SARIF field |\n|---|---|\n",
    );
    for (ours, theirs) in sc_app::sink::sarif::SARIF_MAPPING {
        let _ = writeln!(out, "| {} | `{}` |", escape(ours), theirs);
    }
    out
}

/// The run directory reference.
fn run_dir_page() -> String {
    let mut out = header("Run directory", "sc_app::rundir::LAYOUT");
    out.push_str(
        "A run writes all its files into one run directory.\n\n| Entry | Purpose |\n|---|---|\n",
    );
    for (name, purpose) in sc_app::rundir::LAYOUT {
        let _ = writeln!(out, "| `{name}` | {} |", escape(purpose));
    }
    out.push_str("\nProfiling traces are not written to the run directory.\n");
    out
}

/// The `.sclib` page: format prose, header table and the model types.
fn sclib_page() -> String {
    let prose = include_str!("../../crates/craft-db/src/library/format.md")
        .replace("[`model`]", "`model`")
        .replace("[`mod@format`]", "`format`")
        .replace("\n# ", "\n## ");
    let mut out = header(".sclib format", "crates/craft-db/src/library");
    out.push_str(&prose);
    out.push_str("\n## Header\n\n| Field | Type | Meaning |\n|---|---|---|\n");
    for (name, ty, doc) in craft_db::library::format::HEADER_FIELDS {
        let _ = writeln!(out, "| `{name}` | `{}` | {} |", escape(ty), escape(doc));
    }
    let _ = writeln!(
        out,
        "\nThe format version is {}.\n",
        craft_db::library::format::FORMAT_VERSION
    );
    let schema = schemars::schema_for!(craft_db::library::Library);
    render_schema(&mut out, "Library", schema.as_value());
    out
}

/// The slang exchange page: format prose and the types of the exchange.
fn slang_exchange_page() -> String {
    let prose =
        include_str!("../../crates/craft-frontend/src/exchange/format.md").replace("\n# ", "\n## ");
    let mut out = header("Slang exchange", "crates/craft-frontend/src/exchange");
    out.push_str(&prose);
    let schema = schemars::schema_for!(craft_frontend::exchange::model::Exchange);
    render_schema(&mut out, "Exchange", schema.as_value());
    let limits = schemars::schema_for!(craft_frontend::exchange::bundle::SlangLimits);
    render_type(&mut out, "SlangLimits", limits.as_value());
    out
}

/// The root type `name` of a schema, then its `$defs` in name order.
fn render_schema(out: &mut String, name: &str, root: &serde_json::Value) {
    let mut types: Vec<(&String, &serde_json::Value)> = Vec::new();
    if let Some(defs) = root.get("$defs").and_then(|d| d.as_object()) {
        types.extend(defs.iter());
    }
    types.sort_by(|a, b| a.0.cmp(b.0));
    render_type(out, name, root);
    for (n, def) in types {
        render_type(out, n, def);
    }
}

fn render_type(out: &mut String, name: &str, def: &serde_json::Value) {
    let _ = writeln!(out, "## {name}\n");
    if let Some(d) = def.get("description").and_then(|d| d.as_str()) {
        let _ = writeln!(out, "{}\n", d.trim());
    }
    if let Some(props) = def.get("properties").and_then(|p| p.as_object()) {
        field_table(out, props);
    }
    let variants = def
        .get("oneOf")
        .or_else(|| def.get("anyOf"))
        .and_then(|v| v.as_array());
    if let Some(vs) = variants {
        out.push_str("| Variant | Description |\n|---|---|\n");
        for v in vs {
            let _ = writeln!(
                out,
                "| `{}` | {} |",
                variant_label(v),
                escape(&one_line(v.get("description")))
            );
        }
        out.push('\n');
        for v in vs {
            if let Some((tag, kind)) = tag_of(v) {
                if let Some(props) = v.get("properties").and_then(|p| p.as_object()) {
                    let mut rest = props.clone();
                    rest.shift_remove(tag);
                    if !rest.is_empty() {
                        let _ = writeln!(out, "Fields of `{name}` with `{tag}` = `{kind}`:\n");
                        field_table(out, &rest);
                    }
                }
                continue;
            }
            let Some((vname, inner)) = tagged(v) else {
                continue;
            };
            if let Some(props) = inner.get("properties").and_then(|p| p.as_object()) {
                let _ = writeln!(out, "Fields of `{name}::{vname}`:\n");
                field_table(out, props);
            }
        }
    }
}

/// The single key and value of a data-carrying enum variant.
fn tagged(v: &serde_json::Value) -> Option<(&String, &serde_json::Value)> {
    let props = v.get("properties")?.as_object()?;
    if props.len() == 1 {
        props.iter().next()
    } else {
        None
    }
}

/// The tag of a variant of an internally tagged enum: `kind`, or `k` in the slang exchange.
fn tag_of(v: &serde_json::Value) -> Option<(&'static str, &str)> {
    let props = v.get("properties")?;
    ["kind", "k"]
        .into_iter()
        .find_map(|t| Some((t, props.get(t)?.get("const")?.as_str()?)))
}

/// The tag value of a variant of an internally tagged enum.
fn kind_tag(v: &serde_json::Value) -> Option<&str> {
    tag_of(v).map(|(_, k)| k)
}

/// The variant name, with the payload type for tuple variants.
fn variant_label(v: &serde_json::Value) -> String {
    if let Some(k) = kind_tag(v) {
        return k.to_owned();
    }
    if let Some(c) = v.get("const").and_then(|c| c.as_str()) {
        return c.to_owned();
    }
    if let Some(c) = v
        .get("enum")
        .and_then(|e| e.get(0))
        .and_then(|c| c.as_str())
    {
        return c.to_owned();
    }
    match tagged(v) {
        Some((n, inner)) if inner.get("properties").is_some() => format!("{n} {{ .. }}"),
        Some((n, inner)) => format!("{n}({})", escape(&type_name(inner))),
        None => {
            let name = type_name(v);
            if name == "any" {
                String::new()
            } else {
                escape(&name)
            }
        }
    }
}

fn field_table(out: &mut String, props: &serde_json::Map<String, serde_json::Value>) {
    out.push_str("| Field | Type | Description |\n|---|---|---|\n");
    for (field, p) in props {
        let _ = writeln!(
            out,
            "| `{field}` | `{}` | {} |",
            escape(&type_name(p)),
            escape(&one_line(p.get("description")))
        );
    }
    out.push('\n');
}

fn one_line(v: Option<&serde_json::Value>) -> String {
    v.and_then(|d| d.as_str())
        .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// A short type name for a property schema.
fn type_name(p: &serde_json::Value) -> String {
    if let Some(r) = p.get("$ref").and_then(|r| r.as_str()) {
        return r.rsplit('/').next().unwrap_or(r).to_owned();
    }
    if let Some(alts) = p
        .get("anyOf")
        .or_else(|| p.get("oneOf"))
        .and_then(|a| a.as_array())
    {
        let names: Vec<String> = alts.iter().map(type_name).collect();
        if names.len() == 2 && names[1] == "null" {
            return format!("{}?", names[0]);
        }
        return names.join(" | ");
    }
    let ty = p.get("type");
    if let Some(arr) = ty.and_then(|t| t.as_array()) {
        let names: Vec<&str> = arr.iter().filter_map(|t| t.as_str()).collect();
        let non_null: Vec<&str> = names.iter().copied().filter(|n| *n != "null").collect();
        let base = if non_null.len() == 1 && names.len() == 2 {
            let mut q = p.clone();
            q["type"] = serde_json::Value::String(non_null[0].to_owned());
            format!("{}?", type_name(&q))
        } else {
            names.join(" | ")
        };
        return base;
    }
    match ty.and_then(|t| t.as_str()) {
        Some("array") => {
            if let Some(items) = p.get("items") {
                let min = p.get("minItems").and_then(serde_json::Value::as_u64);
                if min.is_some() && min == p.get("maxItems").and_then(serde_json::Value::as_u64) {
                    format!("[{}; {}]", type_name(items), min.unwrap_or(0))
                } else {
                    format!("[{}]", type_name(items))
                }
            } else if let Some(pre) = p.get("prefixItems").and_then(|i| i.as_array()) {
                format!(
                    "({})",
                    pre.iter().map(type_name).collect::<Vec<_>>().join(", ")
                )
            } else {
                "array".to_owned()
            }
        }
        Some("integer") => match p.get("format").and_then(|f| f.as_str()) {
            Some(f) => f.replace("uint", "u").replace("int", "i"),
            None => "integer".to_owned(),
        },
        Some("number") => match p.get("format").and_then(|f| f.as_str()) {
            Some("float") => "f32".to_owned(),
            _ => "f64".to_owned(),
        },
        Some(t) => t.to_owned(),
        None => "any".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};
    use craft_format::coverage::Support;

    use super::*;

    fn stamp(dirty: bool) -> Stamp {
        Stamp {
            commit: "abc1234def5678".into(),
            dirty,
            time: "2026-11-07 09:57".into(),
        }
    }

    #[test]
    fn a_file_of_the_site_above_the_limit_fails_the_build() {
        let dist = tempfile::tempdir().unwrap();
        let page = dist.path().join("benchmarks/run-time");
        std::fs::create_dir_all(&page).unwrap();
        std::fs::write(dist.path().join("index.html"), [b'x'; 8]).unwrap();
        std::fs::write(page.join("index.html"), [b'x'; 8]).unwrap();
        check_file_sizes(dist.path(), 8).unwrap();
        std::fs::write(page.join("index.html"), [b'x'; 9]).unwrap();
        let e = check_file_sizes(dist.path(), 8).unwrap_err().to_string();
        assert!(e.contains("above 8 bytes"), "{e}");
        assert!(
            e.ends_with("\n  benchmarks/run-time/index.html: 9 bytes"),
            "{e}"
        );
        assert!(check_file_sizes(&dist.path().join("none"), 8).is_err());
    }

    #[test]
    fn stamp_text_clean() {
        assert_eq!(
            stamp(false).text(),
            "Built from abc1234, commit of 2026-11-07 09:57 UTC"
        );
    }

    #[test]
    fn stamp_text_dirty() {
        assert_eq!(
            stamp(true).text(),
            "Built from abc1234+dirty, commit of 2026-11-07 09:57 UTC"
        );
    }

    #[test]
    fn stamp_json_fields_and_null() {
        assert_eq!(stamp_json(None).unwrap(), "null");
        let json: serde_json::Value =
            serde_json::from_str(&stamp_json(Some(&stamp(true))).unwrap()).unwrap();
        assert_eq!(json["short"], "abc1234");
        assert_eq!(json["commit"], "abc1234def5678");
        assert_eq!(json["dirty"], true);
        assert_eq!(json["suffix"], ", commit of 2026-11-07 09:57 UTC");
    }

    #[test]
    fn no_history_gives_no_stamp() {
        let dir = std::env::temp_dir().join(format!("sc-nohistory-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let got = git_stamp(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got, None);
    }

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
    fn pages_starting_with_underscore_are_not_pages() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::create_dir_all(base.join("_hidden")).unwrap();
        std::fs::create_dir_all(base.join("design")).unwrap();
        for f in ["design/a.md", "design/_part.mdx", "_hidden/b.md", "_c.md"] {
            std::fs::write(base.join(f), "x").unwrap();
        }
        let mut out = Vec::new();
        collect_pages(base, base, &mut out).unwrap();
        assert_eq!(out, ["_hidden/b", "design/a"]);
    }

    #[test]
    fn the_guide_function_lists_the_guide_pages() {
        let pages = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let with = r#"sidebar: [ { label: "Guide", items: guideSidebar(dir) } ]"#;
        let all = pages(&[
            "guide/concepts",
            "guide/synthesis/mapping",
            "guide/synthesis",
        ]);
        assert_eq!(orphaned_pages(with, &all), [] as [String; 0]);
        let commented = r"sidebar: [ // guideSidebar(dir)
        ]";
        assert_eq!(orphaned_pages(commented, &all), all);
        assert_eq!(
            orphaned_pages(with, &pages(&["guidebook/x"])),
            ["guidebook/x"]
        );
    }

    #[test]
    fn sidebar_check_names_pages_that_are_not_listed() {
        let config = r#"redirects: { "/": "/design/redirected/" },
        sidebar: [ // "design/commented",
            /* "design/blocked", */
            { label: "Guide", items: [{ autogenerate: { directory: "guide" } }] },
            { label: "Spaced", items: [{ autogenerate: { directory : 'spaced' } }] },
            { label: "Design", items: ["design", 'design/a', 'it"s', 'a//b'] }, // "design/late"
        ]"#;
        let pages = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            orphaned_pages(
                config,
                &pages(&[
                    "design",
                    "design/a",
                    "guide",
                    "guide/x",
                    "guide/y/z",
                    "spaced/x",
                    "it\"s",
                    "a//b"
                ])
            ),
            [] as [String; 0]
        );
        assert_eq!(
            orphaned_pages(
                config,
                &pages(&[
                    "design/a",
                    "design/b",
                    "guidebook/x",
                    "other",
                    "design/redirected",
                    "design/commented",
                    "design/blocked",
                    "design/late"
                ])
            ),
            [
                "design/b",
                "guidebook/x",
                "other",
                "design/redirected",
                "design/commented",
                "design/blocked",
                "design/late"
            ]
        );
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
        assert!(page.starts_with("---\ntitle: Repository helpers\n---\n"));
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
        let page = checkpoint_page(&SectionRegistry::core());
        assert!(page.starts_with("---\ntitle: Checkpoint format\n---\n"));
        assert!(page.contains("Schema version: 1"));
        for s in SECTIONS {
            assert!(page.contains(&format!("`{}`", s.name)), "{}", s.name);
        }
        for s in OPTIONAL_GROUPS.iter().flat_map(|g| g.iter()) {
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

    #[test]
    fn checkpoint_page_lists_extension_sections() {
        let page = checkpoint_page(&sc_app::sections::section_registry());
        for name in [
            "word.ops.kind",
            "word.golden.ops.kind",
            "bit.nodes.kind",
            "insts.dp_region",
        ] {
            assert!(page.contains(&format!("`{name}`")), "{name}");
        }
        // One table per registered extension, after the core sections, with its `about` line.
        let core = page.find("| `insts.dp_region` |").unwrap();
        let mut at = core;
        for (name, about) in [
            ("activity", "The activity of the nets read by"),
            ("bit", "The Bit IR"),
            ("clock_gating", "The register bits of each class"),
            ("ctree", "The clock tree record"),
            ("def_use", "The USE of the nets and the pins"),
            ("equiv_record", "The register facts that synthesis applied"),
            ("groute", "The global route of `route.global`"),
            ("hier", "The recorded hierarchy"),
            (
                "latency_annotations",
                "The clock latency expected at clock sink pins",
            ),
            ("lit_nets", "The literal table of the mapping"),
            ("pdn", "The power grid: supply nets, patterns"),
            ("pin_rules", "The I/O pin geometry and the port rules"),
            ("power_intent", "The power intent of the design"),
            ("relax_area", "The room for area forms that the pass"),
            ("rtl", "The RTL sources"),
            ("scan", "The scan chain record"),
            (
                "seq_relations",
                "The relations that the register correspondence applied",
            ),
            ("slang.bundle", "request bundle"),
            ("tap", "The tap distance of `floorplan.tapcells`"),
            ("tops", "The top modules of the elaboration"),
            (
                "tree_arrival",
                "The plans of the counter trees that the pass",
            ),
            ("undef_records", "The refinements of undefined values"),
            ("word", "The Word IR: word-level modules, ops and values."),
            ("word.golden", "frozen copy"),
        ] {
            let head = format!("### Extension `{name}`\n\n");
            let i = page.find(&head).unwrap_or_else(|| panic!("{head}"));
            assert!(i > at, "{name} comes after the previous table");
            assert!(page[i..].contains(about), "{name}: {about}");
            at = i;
        }
        assert_eq!(page.matches("### Extension `").count(), 24);
    }

    #[test]
    fn checkpoint_page_renders_a_registered_extension() {
        use craft_db::ExtensionDef;
        use craft_db::checkpoint::{CheckpointError, ElemKind, SectionDoc};
        static DEF: ExtensionDef = ExtensionDef {
            name: "demo",
            about: "A demo | extension.",
            sections: &[SectionDoc {
                name: "demo.rows",
                kind: ElemKind::U32,
                doc: "Rows.",
            }],
            load: |_| {
                Err(CheckpointError::Malformed {
                    what: "unused".into(),
                })
            },
        };
        let mut reg = SectionRegistry::core();
        reg.register(&DEF).unwrap();
        let page = checkpoint_page(&reg);
        assert!(page.contains("### Extension `demo`"));
        assert!(page.contains("A demo \\| extension."));
        assert!(page.contains("| `demo.rows` | `u32` | 4 | Rows. |"));
        assert!(!checkpoint_page(&SectionRegistry::core()).contains("### Extension"));
    }

    #[test]
    fn coverage_page_lists_constructs() {
        let table = [
            Construct {
                context: "library",
                name: "cell",
                support: Support::Supported,
                note: "a | b",
            },
            Construct {
                context: "library",
                name: "x",
                support: Support::Ignored,
                note: "",
            },
            Construct {
                context: "cell",
                name: "y",
                support: Support::Error,
                note: "",
            },
        ];
        let items = craft_format::coverage::parse_inventory(
            "cell\tlibrary\t5.7\tp1, Cell\t\ncell\tlibrary\t5.7\tdup\t\n",
        );
        assert!(items.is_err());
        let items = craft_format::coverage::parse_inventory(
            "cell\tlibrary\t5.7\tp1, Cell\tcontext not in reference\nx\tlibrary\t6.0\tp2, X\t\n",
        )
        .unwrap();
        let page = coverage_page("Demo coverage", "src", &table, &items, &[], "");
        assert!(page.contains("| `cell` | <span class=\"cov-status cov-supported\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> supported</span> | a \\| b | 5.7 | p1, Cell |"));
        assert!(page.contains("| `x` | <span class=\"cov-status cov-ignored\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> ignored</span> |  | 6.0 | p2, X |"));
        assert!(page.contains("1 entries have a context that the reference does not show"));
        assert!(page.starts_with("---\ntitle: Demo coverage\n---\n"));
        assert!(page.contains("| `cell` | <span class=\"cov-status cov-supported\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> supported</span> | a \\| b |"));
        assert!(page.contains("| `x` | <span class=\"cov-status cov-ignored\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> ignored</span> |"));
        assert!(page.contains("| `y` | <span class=\"cov-status cov-error\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> error</span> |"));
        assert!(page.contains("### By context"));
        assert!(page.contains("An ignored construct gives one note with a count."));
        assert!(!page.contains("parser only"));
        let items =
            craft_format::coverage::parse_inventory("x\tlibrary\t6.0\tlef.y, x\tparser only\n")
                .unwrap();
        let page = coverage_page("Demo coverage", "src", &table, &items, &[], "");
        assert!(page.contains("Entries marked parser only cite the Si2 parser grammar"));
    }

    #[test]
    fn event_kinds_page_lists_every_kind_with_its_fields_and_stops() {
        let page = event_kinds_page();
        assert!(page.starts_with("---\ntitle: Event kinds\n---\n"));
        for k in craft_api::progress::KINDS {
            assert!(page.contains(&format!("## `{}`", k.name)), "{}", k.name);
            for f in k.fields {
                assert!(page.contains(&format!("| `{}` | ", f.name)), "{}", f.name);
            }
            for s in k.stops {
                assert!(page.contains(&format!("| `{}` | ", s.code)), "{}", s.code);
            }
        }
        assert!(page.contains("| Stop | Class | Text |"));
        assert!(!page.contains("1th"), "an ordinal of one");
        assert!(page.contains("Final table: every iteration"));
        assert!(page.contains("Final table: every 100 iterations"));
        assert!(
            page.contains("| `overflow` | "),
            "a target field of global placement"
        );
    }

    #[test]
    fn codes_page_lists_every_registered_code() {
        let page = codes_page();
        assert!(page.starts_with("---\ntitle: Diagnostic codes\n---\n"));
        for krate in sc_app::codes::registered() {
            assert!(page.contains(&format!("## `{}`", krate.krate)));
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                assert!(
                    page.contains(&format!("| `{}` | ", c.code.as_str())),
                    "{}",
                    c.code.as_str()
                );
            }
        }
        // One of each crate family, including the main codes.
        for code in [
            "API0001", "KRN0007", "IO0002", "LEF0001", "LIB0009", "SCL0008", "LB0043",
        ] {
            assert!(page.contains(&format!("| `{code}` |")), "{code}");
        }
        assert!(!page.contains('\u{2014}'));
    }

    #[test]
    fn knobs_page_prints_any_range_short() {
        let reg = Registry::standard(&docs_build_id()).unwrap();
        let page = knobs_page(&reg);
        assert!(page.contains("float, any"), "no `any` float knob");
        assert!(
            !page.contains("1797693134862315"),
            "a float bound is printed in full"
        );
    }

    #[test]
    fn codes_page_is_sorted_by_code() {
        let page = codes_page();
        for section in page.split("\n## ").skip(1) {
            let codes: Vec<&str> = section
                .lines()
                .filter_map(|l| l.strip_prefix("| `"))
                .filter_map(|l| l.split('`').next())
                .collect();
            let mut sorted = codes.clone();
            sorted.sort_unstable();
            assert_eq!(codes, sorted);
        }
    }

    #[test]
    fn slang_exchange_page_lists_kinds() {
        let page = slang_exchange_page();
        assert!(page.starts_with("---\ntitle: Slang exchange\n---\n"));
        // Variants of tagged enums, a plain enum and a field are on the page.
        for want in [
            "unsupported",
            "casez",
            "nonblocking",
            "Fields of `Expr` with `k` = `binary`:",
            "Fields of `Stmt` with `k` = `case`:",
            "| `msb` |",
            "| `start` |",
            "`RTL0111`",
            "maxInstanceDepth",
            "## SlangLimits",
            "`RTL0106`",
        ] {
            assert!(page.contains(want), "{want}");
        }
        assert!(!page.contains('\u{2014}'));
    }

    #[test]
    fn sclib_page_has_fields() {
        let page = sclib_page();
        assert!(page.contains("title: .sclib format"));
        assert!(page.contains("input_hash"));
        assert!(page.contains("## Master\n"));
        assert!(page.contains("The footprint class of this cell."));
        assert!(!page.contains('\u{2014}'));
    }

    #[test]
    fn dollar_names_in_cells_become_code_spans() {
        assert_eq!(
            escape("Sums for $onehot and $onehot0 | `$clog2` stays"),
            "Sums for `$onehot` and `$onehot0` \\| `$clog2` stays"
        );
        assert_eq!(escape("a $ b and $5"), "a $ b and $5");
    }

    #[test]
    fn coverage_names_with_bars_and_backticks_are_escaped() {
        const TABLE: &[Construct] = &[
            Construct {
                context: "verification",
                name: "|->",
                support: Support::Ignored,
                note: "",
            },
            Construct {
                context: "directive",
                name: "`resetall",
                support: Support::Ignored,
                note: "",
            },
            Construct {
                context: "directive",
                name: "plain",
                support: Support::Ignored,
                note: "",
            },
        ];
        let page = coverage_page("T", "src", TABLE, &[], &[], "");
        assert!(page.contains("| `\\|->` | <span class=\"cov-status cov-ignored\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> ignored</span> |"), "{page}");
        assert!(
            page.contains("| `` `resetall `` | <span class=\"cov-status cov-ignored\""),
            "{page}"
        );
        assert!(page.contains("| `plain` | <span class=\"cov-status cov-ignored\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> ignored</span> |"), "{page}");
    }

    #[test]
    fn coverage_contexts_follow_table_order() {
        let table = [
            Construct {
                context: "zeta",
                name: "a",
                support: Support::Error,
                note: "",
            },
            Construct {
                context: "alpha",
                name: "b",
                support: Support::Supported,
                note: "",
            },
            Construct {
                context: "zeta",
                name: "c",
                support: Support::Ignored,
                note: "",
            },
        ];
        let page = coverage_page("T", "src", &table, &[], &[], "");
        let z = page.find("### zeta").unwrap_or(usize::MAX);
        let a = page.find("### alpha").unwrap_or(0);
        assert!(z < a);
        let zeta = &page[z..a];
        assert!(zeta.contains("| `a` | <span class=\"cov-status cov-error\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> error</span> |"));
        assert!(zeta.contains("| `c` | <span class=\"cov-status cov-ignored\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> ignored</span> |"));
        assert!(page[a..].contains("| `b` | <span class=\"cov-status cov-supported\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> supported</span> |"));
    }

    fn standard() -> (Registry, BuildId) {
        let build = docs_build_id();
        let reg = Registry::standard(&build).unwrap();
        (reg, build)
    }

    #[test]
    fn command_pages_cover_every_command_and_the_index_links_them() {
        let (reg, _) = standard();
        let pages = command_pages(&reg);
        assert_eq!(pages.len(), reg.commands().count() + 1);
        let index = &pages[0].1;
        assert!(index.starts_with("---\ntitle: Commands\n---\n"), "{index}");
        for c in reg.commands() {
            let id = c.meta().id;
            let slug = command_slug(id);
            assert!(
                index.contains(&format!("[`{id}`](/reference/commands/{slug}/)")),
                "{id} not in the index"
            );
            let page = pages
                .iter()
                .find(|(n, _)| *n == format!("{slug}.md"))
                .unwrap_or_else(|| panic!("no page for {id}"));
            assert!(page.1.contains(&format!("title: {id}\n")), "{id}");
            assert!(page.1.contains("sidebar:\n  hidden: true"), "{id}");
            assert!(page.1.contains(MARKER), "{id}");
        }
        let names: std::collections::BTreeSet<&str> =
            pages.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names.len(), pages.len(), "two pages have one name");
    }

    #[test]
    fn command_page_has_sections_codes_as_code_spans_and_example_output() {
        let (reg, _) = standard();
        let pages = command_pages(&reg);
        // A summary with a colon must stay valid front matter.
        let def = &pages.iter().find(|(n, _)| n == "io-read_def.md").unwrap().1;
        assert!(def.contains("description: \"Read a DEF file: "), "{def}");
        let page = &pages
            .iter()
            .find(|(n, _)| n == "place-legalize.md")
            .unwrap()
            .1;
        for s in [
            "## Synopsis",
            "## Description",
            "## Options",
            "## Facts",
            "## Diagnostics",
            "## Examples",
            "## See also",
        ] {
            assert!(page.contains(s), "{s}:\n{page}");
        }
        // The code link plugin of the site picks up plain code spans.
        assert!(page.contains("- `PLC0601`: "), "{page}");
        assert!(
            page.contains("[`place.check`](/reference/commands/place-check/)"),
            "{page}"
        );
        // The output of the example is the recorded one.
        assert!(page.contains("\"mean_disp_dbu\""), "{page}");
        assert!(!page.contains('\u{2014}'));
    }

    #[test]
    fn knobs_page_lists_the_commands_that_read_a_knob() {
        let (reg, _) = standard();
        let page = knobs_page(&reg);
        assert!(page.contains("| Read by |"), "{page}");
        let row = page
            .lines()
            .find(|l| l.starts_with("| `place.global.max_iters`"))
            .unwrap();
        assert!(
            row.contains("[`place.global`](/reference/commands/place-global/)"),
            "{row}"
        );
        let seed = page
            .lines()
            .find(|l| l.starts_with("| `run.seed`"))
            .unwrap();
        assert!(seed.contains("| none |"), "{seed}");
    }

    #[test]
    fn sc_page_has_hermetic() {
        let (reg, build) = standard();
        let page = sc_page(&craft_cli::args::command(&reg, &build));
        assert!(page.starts_with("---\ntitle: Command reference\n---\n"));
        assert!(page.contains("`--hermetic`"));
        assert!(page.contains("`--color"));
        assert!(page.contains("`siliconcraft db stats`"));
        assert!(page.contains("`siliconcraft run`"));
        assert!(page.find("`--hermetic`") < page.find("`siliconcraft db stats`"));
        assert!(!page.contains('\u{2014}'));
    }

    #[test]
    fn knobs_page_has_run_seed() {
        let (reg, _) = standard();
        let page = knobs_page(&reg);
        assert!(page.starts_with("---\ntitle: Knob reference\n---\n"));
        let row = |name: &str| {
            page.lines()
                .find(|l| l.starts_with(&format!("| `{name}` |")))
                .unwrap_or_else(|| panic!("no row for {name}"))
                .to_owned()
        };
        let seed = row("run.seed");
        assert!(
            seed.contains("semantic") && seed.contains("proposed"),
            "{seed}"
        );
        assert!(!seed.contains("Semantic"));
        assert!(row("run.threads").contains("non_semantic"));
        assert!(!page.contains("NonSemantic") && !page.contains("OptOut"));
        assert!(page.contains(&reg.schema_hash()));
        assert!(page.contains("`--set`"));
    }

    #[test]
    fn codes_page_lists_app_and_db() {
        let page = codes_page();
        for code in ["APP0001", "DB0001", "DB0106"] {
            assert!(page.contains(&format!("| `{code}` |")), "{code}");
        }
        assert_eq!(page.matches("title:").count(), 1);
    }

    #[test]
    fn flow_page_has_fields() {
        let page = flow_page();
        assert!(page.starts_with("---\ntitle: Flow file\n---\n"));
        for f in ["path", "after", "enabled"] {
            assert!(page.contains(&format!("`{f}`")), "{f}");
        }
    }

    #[test]
    fn config_page_has_both_files() {
        let page = config_page();
        assert!(page.contains("config.lock") && page.contains("config.local"));
        assert!(page.contains("## ConfigLock") && page.contains("## ConfigLocal"));
        assert!(!page.contains("| `` |"), "empty variant label");
        // `inputs` is an open JSON object; its doc says what it holds.
        let row = page
            .lines()
            .find(|l| l.starts_with("| `inputs` |"))
            .unwrap();
        assert!(row.contains("`any`") && row.contains("keyed"), "{row}");
        assert_eq!(page.matches("`any`").count(), 1);
        assert!(page.contains("`schema`"));
    }

    #[test]
    fn events_page_has_kind() {
        let page = events_page();
        assert!(
            page.contains("`kind`") || page.contains("StepStart"),
            "{page}"
        );
        assert!(page.contains("## Event"));
        assert!(page.contains("step index, task key and sequence number"));
    }

    #[test]
    fn metrics_page_has_columns() {
        let page = metrics_page();
        for c in ["step", "seq", "iter", "name", "value"] {
            assert!(page.contains(&format!("| `{c}` |")), "{c}");
        }
        assert!(page.contains("| `iter` | `u32` | yes |"));
        assert!(page.contains("| `value` | `f64` | no |"));
        assert!(page.contains("| `step` | `string` | no |"));
    }

    #[test]
    fn the_design_field_page_lists_every_field_of_the_model() {
        let page = design_fields_page();
        for f in sc_cmd_view::inspect::model::FIELDS {
            assert!(page.contains(&format!("| `{}` |", f.name)), "{}", f.name);
        }
        for kind in sc_cmd_view::inspect::model::ALL_KINDS {
            assert!(
                page.contains(&format!("## {}", kind.name())),
                "{}",
                kind.name()
            );
        }
    }

    #[test]
    fn plain_schema_renders_without_kind_rows() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {"kind": {"type": "string", "const": "x"}, "a": {"type": "integer"}},
            "oneOf": [
                {"type": "string", "enum": ["one"], "description": "First."},
                {"$ref": "#/$defs/Other"}
            ]
        });
        let mut out = String::new();
        render_type(&mut out, "T", &schema);
        assert!(out.contains("| `one` | First. |"));
        assert!(out.contains("| `Other` |"));
        assert!(!out.contains("with `kind`"));
    }

    #[test]
    fn stale_generated_pages_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let w = |n: &str, t: &str| std::fs::write(dir.path().join(n), t).unwrap();
        w("old.md", &format!("x\n{MARKER}\n"));
        w("keep.md", &format!("{MARKER}\n"));
        w("mine.md", "hand written\n");
        remove_stale(dir.path(), &["keep.md"]).unwrap();
        assert!(!dir.path().join("old.md").exists());
        assert!(dir.path().join("keep.md").exists());
        assert!(dir.path().join("mine.md").exists());
    }

    #[test]
    fn sarif_page_has_mapping() {
        let page = sarif_page();
        assert!(page.contains("| code | `result.ruleId` |"));
    }

    #[test]
    fn run_dir_page_has_layout() {
        let page = run_dir_page();
        for (name, _) in sc_app::rundir::LAYOUT {
            assert!(page.contains(&format!("| `{name}` |")), "{name}");
        }
        assert!(page.contains("Profiling traces are not written to the run directory."));
    }

    #[test]
    fn reference_pages_have_no_em_dash() {
        let (reg, build) = standard();
        for page in [
            sc_page(&craft_cli::args::command(&reg, &build)),
            knobs_page(&reg),
            flow_page(),
            config_page(),
            events_page(),
            metrics_page(),
            sarif_page(),
            run_dir_page(),
        ] {
            assert!(!page.contains('\u{2014}'));
        }
    }

    #[test]
    fn sclib_page_layout_and_types() {
        let page = sclib_page();
        let lib = page.find("\n## Library\n").unwrap_or(usize::MAX);
        let header = page.find("## Header").unwrap_or(usize::MAX);
        let master = page.find("\n## Master\n").unwrap_or(0);
        assert!(header < lib && lib < master);
        assert!(page.contains("| `body_blake3` | `[u8; 32]` |"));
        assert!(page.contains("The format version is 1."));
        let m = &page[master..];
        let name = m.find("| `name` |").unwrap_or(usize::MAX);
        let arcs = m.find("| `arcs` |").unwrap_or(0);
        assert!(name < arcs);
        assert!(
            page.contains("| `ands` | `[[u32; 2]]` | The two input literals of each and-node. |")
        );
        assert!(page.contains("| `bits` | `u64` |"));
        assert!(page.contains("Fields of `Function::TruthTable`"));
        assert!(page.contains(
            "| `Aig(Aig)` | An and-inverter graph, for functions with more than 6 variables. |"
        ));
        assert!(page.contains("| `State(u8)` | A state variable of a sequential cell."));
    }

    #[test]
    fn format_pages_follow_formats() {
        let pages = format_pages().unwrap();
        let names: Vec<&str> = pages.iter().map(|(n, _)| *n).collect();
        let want: Vec<&str> = coverage::FORMATS.iter().map(|f| f.page).collect();
        assert_eq!(names, want);
        check_unique(&pages).unwrap();
        for ((_, text), f) in pages.iter().zip(coverage::FORMATS) {
            assert_eq!(f.title, format!("{} coverage", f.name));
            assert!(text.starts_with(&format!("---\ntitle: {} coverage\n---\n", f.name)));
        }
    }

    /// The `flex-grow` values of the segments of the first bar in `html`.
    fn bar_segments(html: &str) -> Vec<u64> {
        let start = html.find("<span class=\"cov-bar").expect("a bar");
        let end = start + html[start..].find("</span></span>").expect("a closed bar");
        html[start..end]
            .split("flex-grow:")
            .skip(1)
            .map(|t| {
                t.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .unwrap()
            })
            .collect()
    }

    #[test]
    fn every_coverage_page_has_a_bar_that_adds_up() {
        for ((_, text), f) in format_pages().unwrap().iter().zip(coverage::FORMATS) {
            let total = report(f.table, &f.items().unwrap()).total.total();
            let numbers = &text[text.find("## Numbers").unwrap()..];
            assert!(numbers.contains("role=\"img\""), "{}", f.name);
            assert_eq!(
                bar_segments(numbers).iter().sum::<u64>(),
                total as u64,
                "{}",
                f.name
            );
        }
    }

    #[test]
    fn a_page_has_one_bar_and_no_bar_per_context() {
        for ((_, text), f) in format_pages().unwrap().iter().zip(coverage::FORMATS) {
            assert_eq!(text.matches("class=\"cov-bar ").count(), 1, "{}", f.name);
            assert!(!text.contains("pill"), "{}", f.name);
            assert!(
                text.contains("(/coverage/#levels)"),
                "{} does not link to the definitions",
                f.name
            );
        }
    }

    #[test]
    fn every_construct_row_has_exactly_one_status_marker() {
        for ((_, text), f) in format_pages().unwrap().iter().zip(coverage::FORMATS) {
            let constructs = &text[text.find("## Constructs").unwrap()..];
            let rows: Vec<&str> = constructs
                .lines()
                .filter(|l| l.starts_with("| `") || l.starts_with("| ``"))
                .collect();
            assert_eq!(rows.len(), f.table.len(), "{}", f.name);
            for row in rows {
                assert_eq!(row.matches("class=\"cov-status ").count(), 1, "{row}");
                assert_eq!(row.matches("class=\"cov-mark\"").count(), 1, "{row}");
            }
        }
    }

    #[test]
    fn a_status_is_a_marker_and_the_lowercase_word() {
        for (support, word) in [
            (Support::Supported, "supported"),
            (Support::Ignored, "ignored"),
            (Support::Warned, "warned"),
            (Support::Error, "error"),
        ] {
            let status = coverage::status(support);
            assert!(
                status.contains(&format!("cov-status cov-{word}\"")),
                "{status}"
            );
            assert!(
                status.contains("aria-hidden=\"true\">\u{25a0}</span>"),
                "{status}"
            );
            assert!(
                status.ends_with(&format!("</span> {word}</span>")),
                "{status}"
            );
        }
    }

    #[test]
    fn the_overview_defines_the_levels_and_has_one_row_per_format() {
        let page = coverage_index().unwrap();
        assert!(page.starts_with("---\ntitle: Coverage\n---\n"));
        assert!(!page.contains("generated from `"), "{page}");
        let defs = &page[page.find("<dl id=\"levels\"").unwrap()..page.find("</dl>").unwrap()];
        assert_eq!(defs.matches("<dt>").count(), 4);
        assert_eq!(defs.matches("<dd>").count(), 4);
        assert!(!page.contains("cov-pill") && !page.contains("cov-card"));
        let rows: Vec<&str> = page.lines().filter(|l| l.starts_with("| [")).collect();
        assert_eq!(rows.len(), coverage::FORMATS.len());
        for (row, f) in rows.iter().zip(coverage::FORMATS) {
            let t = report(f.table, &f.items().unwrap()).total;
            assert!(
                row.starts_with(&format!(
                    "| [{}](/coverage/{}/) |",
                    f.name,
                    coverage::slug(f)
                )),
                "{row}"
            );
            assert!(
                row.contains(&format!(
                    "| {} | {} | {} | {} | {} | <span",
                    t.total(),
                    t.supported,
                    t.ignored,
                    t.warned,
                    t.error
                )),
                "{row}"
            );
            assert_eq!(bar_segments(row).iter().sum::<u64>(), t.total() as u64);
            assert_eq!(row.matches("cov-bar ").count(), 1, "{row}");
        }
    }

    #[test]
    fn the_netlist_reader_is_not_named_like_the_language() {
        let names: Vec<&str> = coverage::FORMATS.iter().map(|f| f.name).collect();
        assert!(names.contains(&"Verilog netlist"));
        assert!(names.contains(&"SystemVerilog"));
        assert!(!names.contains(&"Verilog"));
        let pages = format_pages().unwrap();
        let (_, text) = pages.iter().find(|(n, _)| *n == "verilog.md").unwrap();
        assert!(text.starts_with("---\ntitle: Verilog netlist coverage\n---\n"));
    }

    #[test]
    fn the_filter_is_plain_text_toggles_with_counts() {
        let c = craft_format::coverage::Counts {
            supported: 3,
            ignored: 2,
            warned: 0,
            error: 1,
        };
        let html = coverage::filter_toggles(&c);
        assert!(html.contains("<span>Show:</span>"));
        for (word, n) in [
            ("all", 6),
            ("supported", 3),
            ("ignored", 2),
            ("warned", 0),
            ("error", 1),
        ] {
            assert!(
                html.contains(&format!(
                    "data-filter=\"{word}\" aria-pressed=\"{}\">{word} <span class=\"cov-n\">{n}</span></button>",
                    word == "all"
                )),
                "{word}: {html}"
            );
        }
        assert_eq!(html.matches("<button").count(), 5);
    }

    #[test]
    fn codes_in_notes_link_to_the_codes_page() {
        let known = std::collections::BTreeSet::from(["RTL0302", "LIB0004"]);
        assert_eq!(
            coverage::link_codes("see RTL0302, then (LIB0004). XYZ0001 stays", &known),
            "see <a href=\"/reference/codes/#RTL0302\">RTL0302</a>, then \
(<a href=\"/reference/codes/#LIB0004\">LIB0004</a>). XYZ0001 stays"
        );
        assert_eq!(
            coverage::link_codes("XRTL0302 RTL03021", &known),
            "XRTL0302 RTL03021"
        );
        // Every code of the codes page has the anchor that the links name.
        let page = codes_page();
        for krate in sc_app::codes::registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                let id = c.code.as_str();
                assert!(page.contains(&format!("<a id=\"{id}\"></a>")), "{id}");
            }
        }
    }

    #[test]
    fn no_page_links_to_the_old_reference_paths() {
        let mut texts: Vec<(String, String)> = format_pages()
            .unwrap()
            .into_iter()
            .map(|(n, t)| (n.to_owned(), t))
            .collect();
        texts.push(("index".into(), coverage_index().unwrap()));
        texts.push(("codes".into(), codes_page()));
        let docs = crate::xtask_dir().join("../docs/site/src/content/docs");
        for dir in ["design", "overview", "contributing"] {
            let mut todo = vec![docs.join(dir)];
            while let Some(d) = todo.pop() {
                for e in std::fs::read_dir(d).unwrap() {
                    let p = e.unwrap().path();
                    if p.is_dir() {
                        todo.push(p);
                    } else {
                        texts.push((
                            p.display().to_string(),
                            std::fs::read_to_string(&p).unwrap(),
                        ));
                    }
                }
            }
        }
        for (name, text) in &texts {
            for f in coverage::FORMATS {
                let slug = f.page.trim_end_matches(".md");
                assert!(
                    !text.contains(&format!("reference/{slug}")),
                    "{name} links to reference/{slug}"
                );
            }
        }
    }

    #[test]
    fn aiger_page_lists_the_constructs() {
        let pages = format_pages().unwrap();
        let (_, text) = pages.iter().find(|(n, _)| *n == "aiger.md").unwrap();
        assert!(text.starts_with("---\ntitle: AIGER coverage\n---\n"));
        assert!(text.contains("| `aag` | <span class=\"cov-status cov-supported\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> supported</span> |"), "{text}");
        assert!(text.contains("| `binary AND delta` | <span class=\"cov-status cov-supported\""));
        assert!(text.contains("| `j` | <span class=\"cov-status cov-supported\""));
        assert!(text.contains("craft_aiger::CONSTRUCTS"));
    }

    /// A design page is named by its group path (`design/<group>/<page>`). A file outside the
    /// docs that names `design/<page>` without the group points at nothing.
    #[test]
    fn no_file_names_a_design_page_without_its_group() {
        let root = crate::xtask_dir().join("..");
        let mut slugs = Vec::new();
        // `design/<group>/<page>.<ext>` with the extension the file does not have.
        let mut wrong_ext = Vec::new();
        for g in std::fs::read_dir(root.join("docs/site/src/content/docs/design")).unwrap() {
            let g = g.unwrap().path();
            if !g.is_dir() {
                continue;
            }
            let group = g.file_name().unwrap().to_string_lossy().into_owned();
            for p in std::fs::read_dir(&g).unwrap() {
                let p = p.unwrap().path();
                let stem = p.file_stem().unwrap().to_string_lossy().into_owned();
                if stem != "index" {
                    let other = if p.extension().is_some_and(|e| e == "mdx") {
                        "md"
                    } else {
                        "mdx"
                    };
                    wrong_ext.push(format!("design/{group}/{stem}.{other}"));
                    slugs.push(stem);
                }
            }
        }
        assert!(slugs.len() > 30);
        let mut todo = vec![
            root.join("crates"),
            root.join("xtask"),
            root.join("xtask-stack"),
            root.join("bench"),
            root.join("AGENTS.md"),
        ];
        while let Some(p) = todo.pop() {
            if p.is_dir() {
                if p.file_name()
                    .is_some_and(|n| n == "target" || n == "testdata")
                {
                    continue;
                }
                for e in std::fs::read_dir(&p).unwrap() {
                    todo.push(e.unwrap().path());
                }
                continue;
            }
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !matches!(ext, "rs" | "md" | "toml") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            for bad in &wrong_ext {
                assert!(
                    !text.contains(&format!("{bad}`")) && !text.contains(&format!("{bad} ")),
                    "{} names `{bad}`, which does not exist (wrong extension)",
                    p.display()
                );
            }
            for s in &slugs {
                for tail in [".md", ".mdx", "/", "`", "\"", " "] {
                    let bad = format!("design/{s}{tail}");
                    assert!(
                        !text.contains(&bad),
                        "{} names `{bad}` without the group of the page",
                        p.display()
                    );
                }
            }
        }
    }

    #[test]
    fn duplicate_page_names_are_refused() {
        let page = |n| (n, String::new());
        assert!(check_unique(&[page("a.md"), page("b.md")]).is_ok());
        assert!(check_unique(&[page("a.md"), page("b.md"), page("a.md")]).is_err());
    }

    #[test]
    fn the_sdc_page_cites_the_application_note_by_page() {
        let pages = format_pages().unwrap();
        let (_, text) = pages.iter().find(|(n, _)| *n == "sdc.md").unwrap();
        assert!(text.starts_with("---\ntitle: SDC coverage\n---\n"));
        assert!(text.contains("Reference: SDC 2.2 application note (June 2024)."));
        assert!(!text.contains("Not checked against a reference"));
        assert!(text.contains("| Construct | Support | Note | Version | Reference |"));
        assert!(
            text.contains(
                "| `list` | <span class=\"cov-status cov-supported\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> supported</span> | run by the evaluator, not stored | 2.2 | p15 Table 3, General-Purpose Commands |"
            ),
            "{text}"
        );
        assert!(!text.contains("SDC 2.1"));
    }

    #[test]
    fn the_pages_of_liberty_and_verilog_name_the_edition_they_cite() {
        let pages = format_pages().unwrap();
        let page = |n: &str| &pages.iter().find(|(f, _)| *f == n).unwrap().1;
        let lib = page("liberty.md");
        assert!(
            lib.contains("Reference: Liberty User Guides and Reference Manual Suite R-2020.09.")
        );
        assert!(lib.contains("| `altitude_unit` | <span class=\"cov-status cov-ignored\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> ignored</span> | soft error rate data lost | 2020.09 | RM p21, altitude_unit Simple Attribute |"));
        assert!(!lib.contains("2017.06"));
        let vlg = page("verilog.md");
        assert!(vlg.contains("Reference: IEEE Std 1800-2023."));
        assert!(vlg.contains(
            "| `module` | <span class=\"cov-status cov-supported\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> supported</span> |  | 1800-2023 | cl. 23.2 p728, Module definitions |"
        ));
        assert!(!vlg.contains("Not checked against a reference"));
    }

    fn quick(limit_ms: u64, grace_ms: u64) -> Bounds {
        Bounds {
            limit: Duration::from_millis(limit_ms),
            done_marker: "Complete!",
            grace: Duration::from_millis(grace_ms),
        }
    }

    #[test]
    fn a_process_that_exits_passes_and_a_failing_one_fails() {
        run_bounded("sh", &["-c", "echo Complete!"], &[], &quick(5000, 5000)).unwrap();
        let e = run_bounded("sh", &["-c", "exit 3"], &[], &quick(5000, 5000)).unwrap_err();
        assert!(e.to_string().contains("failed with"), "{e}");
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "wall-clock limits and times of a test, not a result"
    )]
    #[test]
    fn a_hang_without_the_marker_is_killed_with_its_children_and_fails() {
        let pid = std::env::temp_dir().join(format!("sc-hang-{}", std::process::id()));
        let script = format!("sleep 300 & echo $! > {}; wait", pid.display());
        let t = Instant::now();
        // The limit leaves the shell time to write the pid on a loaded host.
        let e = run_bounded("sh", &["-c", &script], &[], &quick(5000, 5000)).unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(20));
        assert!(e.to_string().contains("hung"), "{e}");
        let child: i32 = std::fs::read_to_string(&pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        std::fs::remove_file(&pid).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let alive = nix::sys::signal::kill(nix::unistd::Pid::from_raw(child), None).is_ok();
        assert!(!alive, "the grandchild survived the kill of the group");
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "wall-clock limits and times of a test, not a result"
    )]
    #[test]
    fn a_process_idle_after_the_marker_fails() {
        let e = run_bounded(
            "sh",
            &["-c", "echo Complete!; sleep 300"],
            &[],
            &quick(20000, 300),
        )
        .unwrap_err();
        assert!(e.to_string().contains("did not exit"), "{e}");
    }
}
