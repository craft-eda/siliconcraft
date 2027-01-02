//! Runnable examples in the guide pages (`docs/site/src/content/docs/guide/`).
//!
//! The examples run as a user runs them: in an unpacked example kit (`cargo xtask example-kit`,
//! [`crate::kit`]) as the working directory, with the `siliconcraft` of this checkout first on
//! `PATH`, so a page writes `siliconcraft run flow.tcl` with no path to the binary and no
//! variable.
//!
//! A fenced block is marked by words after the language:
//!
//! - ` ```sh run ` is executed from the kit folder in a shell, with standard output and standard
//!   error merged. The output is never typed by hand. `exit=N` sets the expected exit status
//!   (default 0); the check compares it and prints the actual one.
//! - ` ```text out ` (or ` ```json out `) after a `run` block, with only blank lines between
//!   them, holds the expected output of that block. `cargo xtask examples --bless` writes it;
//!   `cargo xtask examples` (run by `cargo xtask ci`) fails with a diff when it differs. An
//!   `out` block that does not follow a `run` block this way is an error. `--bless` never
//!   changes `exit=`. It does not record an example that ends with another exit status than
//!   expected, or that prints nothing where the page has an output; it reports both as failures.
//! - ` ```toml write title="out/flow.toml" ` is written to that file before the next `run`
//!   block. The path must be relative, start with `out/`, have only plain components and pass
//!   no symbolic link.
//!
//! Pages run in sidebar order (`sidebar.order`, then file name) in the same folder `out/` of
//! the kit. The kit belongs to one run: it is built into a private working directory
//! (`target/xtask-work/<name>-<pid>/siliconcraft-example-kit/`, see [`Work`]), next to `bin/`,
//! which holds a link to the built `siliconcraft` and is put first on `PATH`; so two runs in
//! one checkout, or a clean of the checkout's own `out/`, cannot remove the files of this run.
//! Absolute paths of the kit folder in the output show as `<root>`. A page that uses files of
//! another says so in its front matter with `requires: <page>`; that page must come earlier,
//! and `--only <page>` runs the required pages first.
//!
//! Temporary compatibility, until the chapters of the guide are rewritten for the kit (issue
//! 1778): the kit folder of the run also holds `target/debug/siliconcraft` (a link to the built
//! binary) and a link to every entry of the repository root that the kit does not have
//! (`crates/`, `data/` and so on), and the variables of [`VARS`] reach the blocks, so the pages
//! that still call `target/debug/siliconcraft` on repository files keep running.
//!
//! Accident guard. This is not a security boundary; the pages are trusted, reviewed code. It
//! only stops a typo from running something else. Every logical line (a line with its `\`
//! continuations joined) of a `run` block must start with `siliconcraft `,
//! `target/debug/siliconcraft ` (the compatibility form), `mkdir -p out`, `ls out`, or
//! `NAME=$VAR` with `VAR` in [`VARS`]. The characters `;` `|` `&&`, a backtick and `$(` are
//! rejected, and a redirection may only name `out/...` (or be `2>&1`). A block that runs longer
//! than [`TIMEOUT`] is killed and fails.
//!
//! Normalisation, the only place where unstable text is replaced, is [`normalise`]. It runs on
//! the output before comparing and before writing:
//!
//! - The absolute path of the working directory (the kit folder) becomes `<root>`, matched only
//!   as a whole path prefix.
//! - The value of `"input_hash"` becomes `"<hash>"`: it covers the tool build id, which
//!   changes with every commit.
//! - The number of `"pid"` and `"elapsed_s"` becomes `<n>`: a process id and the seconds a job
//!   of `offload.*` ran are facts of the host at the time of the run.
//! - The value of `"alive"` becomes `<alive>`: whether the process of such a job is still there is
//!   one as well.
//! - The line of `note[RTL0436]` is dropped: the slang worker says it uses seccomp on a host
//!   whose kernel has no Landlock, so the line depends on the host, not on the example.
//!
//! The build id of `siliconcraft` must be known (`cargo xtask` builds it with the commit); output with
//! `note[APP0302]` fails the check instead of being filtered.
//!
//! The locale is `C`, so `ls` sorts the same everywhere. The check needs `SC_SKY130_HD` (set
//! by `nix develop`), builds `siliconcraft` first and then the kit.

use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::cmd;

const GUIDE: &str = "docs/site/src/content/docs/guide";

/// The longest a `run` block may take: a guard against a hang, not a limit on the work. The wall
/// time of a block depends on the load of the host.
pub const TIMEOUT: Duration = Duration::from_mins(10);

/// Variables a block may copy into another variable (`HD=$SC_SKY130_HD`).
pub const VARS: &[&str] = &["SC_SKY130_HD", "SC_IHP_IO"];

/// One fenced block of a page: its info string and the line range of its body.
#[derive(Debug, PartialEq)]
struct Block {
    info: String,
    /// Index of the first body line, which is also the 1-based number of the opening fence.
    start: usize,
    /// Index of the closing fence line.
    end: usize,
}

impl Block {
    fn has(&self, word: &str) -> bool {
        self.info.split_whitespace().skip(1).any(|w| w == word)
    }

    /// The `title="..."` value, if any.
    fn title(&self) -> Option<&str> {
        let rest = self.info.split("title=\"").nth(1)?;
        rest.split('"').next()
    }

    /// The expected exit status: `exit=N`, else 0.
    fn exit(&self) -> Result<i32> {
        match self
            .info
            .split_whitespace()
            .find_map(|w| w.strip_prefix("exit="))
        {
            None => Ok(0),
            Some(v) => v.parse().with_context(|| format!("bad exit={v}")),
        }
    }
}

/// The fenced blocks of `lines`, in order. Fences are three backticks at line start.
fn blocks(lines: &[&str]) -> Vec<Block> {
    let mut out = Vec::new();
    let mut open: Option<(String, usize)> = None;
    for (i, l) in lines.iter().enumerate() {
        if let Some(rest) = l.strip_prefix("```") {
            match open.take() {
                None => open = Some((rest.trim().to_owned(), i + 1)),
                Some((info, start)) => out.push(Block {
                    info,
                    start,
                    end: i,
                }),
            }
        }
    }
    out
}

/// Whether `c` can be part of a path, so that a root match next to it is not a whole prefix.
fn path_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '/' | '_' | '-' | '.')
}

/// Replaces `root` by `<root>` where it is a whole path prefix: not preceded and not followed
/// by a path character other than the `/` that starts the rest of the path.
fn replace_root(text: &str, root: &str) -> String {
    if root.is_empty() {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(pos) = rest.find(root) {
        let before = rest[..pos].chars().next_back();
        let after = rest[pos + root.len()..].chars().next();
        let whole =
            !before.is_some_and(path_char) && !after.is_some_and(|c| path_char(c) && c != '/');
        out.push_str(&rest[..pos]);
        out.push_str(if whole { "<root>" } else { root });
        rest = &rest[pos + root.len()..];
    }
    out.push_str(rest);
    out
}

/// The keys whose number is a fact of the host at the time of the run: a process id and the
/// seconds a job of `offload.*` has run.
const PROCESS_NUMBERS: [&str; 2] = ["\"pid\": ", "\"elapsed_s\": "];

/// The line with the number of a key of [`PROCESS_NUMBERS`] replaced by `<n>`; `None` when it
/// has none.
fn process_number(line: &str) -> Option<String> {
    PROCESS_NUMBERS.iter().find_map(|key| {
        let pos = line.find(key)? + key.len();
        let digits = line[pos..].bytes().take_while(u8::is_ascii_digit).count();
        (digits > 0).then(|| format!("{}<n>{}", &line[..pos], &line[pos + digits..]))
    })
}

/// The line with the value of `alive` of a job of `offload.*` replaced by `<alive>`; `None` when it
/// has none. The process of a job that is done can still be there when its result is read, so the
/// value depends on the load of the host.
fn process_alive(line: &str) -> Option<String> {
    let key = "\"alive\": ";
    let pos = line.find(key)? + key.len();
    let rest = ["true", "false"]
        .iter()
        .find_map(|v| line[pos..].strip_prefix(v))?;
    Some(format!("{}<alive>{rest}", &line[..pos]))
}

/// Replaces the unstable parts of `text`; see the module documentation.
pub fn normalise(text: &str, root: &str) -> String {
    let mut out = String::new();
    for line in replace_root(text, root).lines() {
        // The note of the seccomp sandbox depends on the kernel of the host (no Landlock).
        if line.starts_with("note[RTL0436]: ") {
            continue;
        }
        if let Some(line) = process_number(line).or_else(|| process_alive(line)) {
            out.push_str(&line);
        } else if let Some(pos) = line.find("\"input_hash\": \"") {
            let comma = if line.trim_end().ends_with(',') {
                ","
            } else {
                ""
            };
            out.push_str(&line[..pos]);
            out.push_str("\"input_hash\": \"<hash>\"");
            out.push_str(comma);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// A line diff (`-` expected, `+` actual, two spaces for common lines) from the longest
/// common subsequence.
pub fn diff(expected: &str, actual: &str) -> String {
    let old: Vec<&str> = expected.lines().collect();
    let new: Vec<&str> = actual.lines().collect();
    // `common[x][y]` is the length of the common subsequence of `old[x..]` and `new[y..]`.
    let mut common = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for x in (0..old.len()).rev() {
        for y in (0..new.len()).rev() {
            common[x][y] = if old[x] == new[y] {
                common[x + 1][y + 1] + 1
            } else {
                common[x + 1][y].max(common[x][y + 1])
            };
        }
    }
    let (mut x, mut y) = (0, 0);
    let mut out = Vec::new();
    while x < old.len() || y < new.len() {
        if x < old.len() && y < new.len() && old[x] == new[y] {
            out.push(format!("  {}", old[x]));
            x += 1;
            y += 1;
        } else if y < new.len() && (x == old.len() || common[x][y + 1] >= common[x + 1][y]) {
            out.push(format!("+ {}", new[y]));
            y += 1;
        } else {
            out.push(format!("- {}", old[x]));
            x += 1;
        }
    }
    out.join("\n") + "\n"
}

/// The front matter value of `key` at the top level, if any.
pub fn front_key<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .skip(1)
        .take_while(|l| *l != "---")
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
        .map(str::trim)
}

/// The `sidebar.order` of a page: the `order:` line under `sidebar:`, else the maximum.
pub fn order_of(text: &str) -> u32 {
    let mut in_sidebar = false;
    for l in text.lines().skip(1).take_while(|l| *l != "---") {
        if !l.starts_with(' ') {
            in_sidebar = l.trim_end() == "sidebar:";
        } else if in_sidebar && let Some(v) = l.trim().strip_prefix("order:") {
            return v.trim().parse().unwrap_or(u32::MAX);
        }
    }
    u32::MAX
}

/// A guide page: its file stem, path and `requires`.
#[derive(Debug)]
struct Page {
    stem: String,
    path: PathBuf,
    requires: Option<String>,
}

/// The guide pages in sidebar order: the pages at the root, then the pages of each chapter (a
/// folder with an `index.mdx`, placed by the `sidebar.order` of its index). A page is `.md` or
/// `.mdx`; the chapter indexes carry no examples and are left out.
fn pages(root: &Path) -> Result<Vec<Page>> {
    let dir = root.join(GUIDE);
    let mut found = Vec::new();
    let mut scan = |folder: &Path, chapter: u32| -> Result<()> {
        for e in std::fs::read_dir(folder)
            .with_context(|| format!("cannot read {}", folder.display()))?
        {
            let path = e?.path();
            let stem = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if path.is_file()
                && path.extension().is_some_and(|x| x == "md" || x == "mdx")
                && stem != "index"
            {
                let text = std::fs::read_to_string(&path)?;
                let requires = front_key(&text, "requires").map(str::to_owned);
                found.push((
                    (chapter, order_of(&text), stem.clone()),
                    Page {
                        stem,
                        path,
                        requires,
                    },
                ));
            }
        }
        Ok(())
    };
    scan(&dir, 0)?;
    for e in std::fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let path = e?.path();
        if path.is_dir() {
            let index = path.join("index.mdx");
            let text = std::fs::read_to_string(&index)
                .with_context(|| format!("cannot read {}", index.display()))?;
            scan(&path, order_of(&text).max(1))?;
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let list: Vec<Page> = found.into_iter().map(|(_, p)| p).collect();
    for (i, p) in list.iter().enumerate() {
        if let Some(r) = &p.requires
            && !list[..i].iter().any(|q| &q.stem == r)
        {
            bail!("{}: requires {r}, which is not an earlier page", p.stem);
        }
    }
    Ok(list)
}

/// The pages to run: all of them, or `only` after the pages it requires.
fn select(list: Vec<Page>, only: Option<&str>) -> Result<Vec<Page>> {
    let Some(only) = only else {
        return Ok(list);
    };
    let mut want = vec![only.to_owned()];
    while let Some(r) = want
        .last()
        .and_then(|w| list.iter().find(|p| &p.stem == w))
        .and_then(|p| p.requires.clone())
    {
        want.push(r);
    }
    if !list.iter().any(|p| p.stem == only) {
        bail!("no guide page named {only}");
    }
    Ok(list
        .into_iter()
        .filter(|p| want.contains(&p.stem))
        .collect())
}

/// Rejects a `run` block that does not follow the accident guard; see the module documentation.
pub fn guard(script: &str) -> Result<()> {
    let mut logical = Vec::new();
    let mut cur = String::new();
    for l in script.lines() {
        if let Some(head) = l.strip_suffix('\\') {
            cur.push_str(head);
            cur.push(' ');
        } else {
            cur.push_str(l);
            logical.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        logical.push(cur);
    }
    for line in logical.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        for bad in [";", "|", "&&", "`", "$("] {
            if line.contains(bad) {
                bail!("`{line}`: `{bad}` is not allowed in an example");
            }
        }
        let assign = line.split_once('=').is_some_and(|(name, value)| {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_uppercase() || c == '_')
                && value.strip_prefix('$').is_some_and(|v| VARS.contains(&v))
        });
        let start = line.starts_with("siliconcraft ")
            || line.starts_with("target/debug/siliconcraft ")
            || line == "mkdir -p out"
            || line == "ls out"
            || line.starts_with("ls out/")
            || line.starts_with("ls out ");
        if !(assign || start) {
            bail!(
                "`{line}`: an example line must start with `siliconcraft `, `mkdir -p out`, `ls out` \
                 or NAME=$VAR with VAR one of {VARS:?}"
            );
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for (i, t) in tokens.iter().enumerate() {
            if *t == "2>&1" || !t.contains(['>', '<']) {
                continue;
            }
            let op_end = t.rfind(['>', '<']).unwrap_or(0) + 1;
            let target = if t[op_end..].is_empty() {
                tokens.get(i + 1).copied().unwrap_or("")
            } else {
                &t[op_end..]
            };
            if t.contains('<') || !target.starts_with("out/") || target.contains("..") {
                bail!("`{line}`: a redirection may only write to `out/...`");
            }
        }
    }
    Ok(())
}

/// The path of a `write` title below `root`, or an error. Every component must be plain, the
/// first must be `out`, and nothing on the way may be a symbolic link.
fn write_target(root: &Path, title: &str) -> Result<PathBuf> {
    let rel = Path::new(title);
    let comps: Vec<Component> = rel.components().collect();
    if comps.len() < 2
        || !comps.iter().all(|c| matches!(c, Component::Normal(_)))
        || comps[0] != Component::Normal("out".as_ref())
    {
        bail!("the title `{title}` must be a plain relative path below `out/`");
    }
    let mut cur = root.to_path_buf();
    for c in comps {
        cur.push(c);
        if let Ok(m) = std::fs::symlink_metadata(&cur)
            && m.file_type().is_symlink()
        {
            bail!(
                "the title `{title}` passes the symbolic link {}",
                cur.display()
            );
        }
    }
    Ok(cur)
}

/// How a script ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Signal(i32),
    TimedOut,
}

impl Exit {
    pub fn code(self) -> Option<i32> {
        match self {
            Exit::Code(c) => Some(c),
            _ => None,
        }
    }
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Exit::Code(c) => write!(f, "{c}"),
            Exit::Signal(n) => write!(f, "none (killed by signal {n})"),
            Exit::TimedOut => write!(f, "none (timed out after {} s)", TIMEOUT.as_secs()),
        }
    }
}

/// The output of a failed script, or a note that there is none.
pub fn shown(output: &str) -> &str {
    if output.trim().is_empty() {
        "(no output)"
    } else {
        output
    }
}

/// A private working directory of one run: `<root>/target/xtask-work/<name>-<pid>/`.
///
/// [`Work::new`] (the help examples) runs in that folder, which holds `out/` (made by the run),
/// `target/debug/siliconcraft` (a link to the built binary) and links to the other entries of
/// the checkout. [`Work::kit`] (the guide examples) runs in `siliconcraft-example-kit/` below
/// it, a kit built for the run, with `bin/siliconcraft` next to it for `PATH`. [`Work::finish`]
/// removes it after a good run; after a failed one it stays and its path is in the error.
pub struct Work {
    base: PathBuf,
    dir: PathBuf,
    bin: Option<PathBuf>,
}

/// The `siliconcraft` that `cargo build -p siliconcraft` wrote: below `CARGO_TARGET_DIR` (relative to
/// the root) when it is set, else below `<root>/target`.
#[must_use]
pub fn built_binary(root: &Path) -> PathBuf {
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), |d| root.join(d));
    target.join("debug").join("siliconcraft")
}

/// Makes a fresh `<root>/target/xtask-work/<name>-<pid>/`.
fn fresh(root: &Path, name: &str) -> Result<PathBuf> {
    let dir = root
        .join("target")
        .join("xtask-work")
        .join(format!("{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Links `dir/target/debug/siliconcraft` to `built` (when it exists) and every entry of `root`
/// that `dir` does not have (but `target`, `out` and `.git`) into `dir`.
fn link_checkout(root: &Path, dir: &Path, built: &Path) -> Result<()> {
    let bin = dir.join("target").join("debug");
    std::fs::create_dir_all(&bin)?;
    if built.exists() {
        std::os::unix::fs::symlink(built.canonicalize()?, bin.join("siliconcraft"))
            .context("cannot link the built siliconcraft")?;
    }
    for e in std::fs::read_dir(root)? {
        let name = e?.file_name();
        if !["target", "out", ".git"].iter().any(|n| name == *n)
            && dir.join(&name).symlink_metadata().is_err()
        {
            std::os::unix::fs::symlink(root.join(&name), dir.join(&name))?;
        }
    }
    Ok(())
}

impl Work {
    /// The working directory of the help examples; see [`Work`].
    ///
    /// # Errors
    /// The folder or a link cannot be made.
    pub fn new(root: &Path, name: &str) -> Result<Work> {
        let dir = fresh(root, name)?;
        link_checkout(
            root,
            &dir,
            &root.join("target").join("debug").join("siliconcraft"),
        )?;
        Ok(Work {
            base: dir.clone(),
            dir,
            bin: None,
        })
    }

    /// The working directory of the guide examples: a kit built from its pins, `bin/` with a
    /// link to `built`, and the compatibility links of the module documentation.
    ///
    /// # Errors
    /// The kit cannot be built, or a folder or a link cannot be made.
    pub fn kit(root: &Path, name: &str, built: &Path) -> Result<Work> {
        let base = fresh(root, name)?;
        let dir = base.join(crate::kit::NAME);
        crate::kit::build(root, &dir)?;
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin)?;
        std::os::unix::fs::symlink(
            built
                .canonicalize()
                .with_context(|| format!("no binary at {}", built.display()))?,
            bin.join("siliconcraft"),
        )
        .context("cannot link the built siliconcraft")?;
        link_checkout(root, &dir, built)?;
        Ok(Work {
            base,
            dir,
            bin: Some(bin),
        })
    }

    /// The folder the examples run in.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The folder to put first on `PATH`, if any.
    #[must_use]
    pub fn bin(&self) -> Option<&Path> {
        self.bin.as_deref()
    }

    /// Removes the working directory.
    ///
    /// # Errors
    /// It cannot be removed.
    pub fn finish(self) -> Result<()> {
        std::fs::remove_dir_all(&self.base)?;
        Ok(())
    }
}

/// `PATH` with `bin` first.
fn path_with(bin: &Path) -> Result<std::ffi::OsString> {
    let mut dirs = vec![bin.to_path_buf()];
    if let Some(p) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&p));
    }
    std::env::join_paths(dirs).context("a folder of PATH holds the path separator")
}

/// Runs `script` from `root`; returns the merged output and how it ended.
///
/// # Errors
/// The shell cannot be started or its output cannot be read.
pub fn run_script(root: &Path, script: &str) -> Result<(String, Exit)> {
    run_script_in(root, script, None)
}

/// Runs `script` from `root` with `bin` first on `PATH`; returns the merged output and how it
/// ended.
///
/// # Errors
/// The shell cannot be started or its output cannot be read.
pub fn run_script_in(root: &Path, script: &str, bin: Option<&Path>) -> Result<(String, Exit)> {
    let mut sink = tempfile::tempfile()?;
    let mut command = Command::new("sh");
    if let Some(b) = bin {
        command.env("PATH", path_with(b)?);
    }
    let mut child = command
        .arg("-c")
        .arg(script)
        .current_dir(root)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(sink.try_clone()?)
        .stderr(sink.try_clone()?)
        .spawn()
        .context("cannot start sh")?;
    // The timeout counts polls, not wall-clock time.
    let tick = Duration::from_millis(20);
    let mut left = TIMEOUT.as_millis() / tick.as_millis();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break match (s.code(), std::os::unix::process::ExitStatusExt::signal(&s)) {
                (Some(c), _) => Exit::Code(c),
                (None, Some(n)) => Exit::Signal(n),
                (None, None) => Exit::Signal(0),
            };
        }
        if left == 0 {
            child.kill()?;
            child.wait()?;
            break Exit::TimedOut;
        }
        left -= 1;
        std::thread::sleep(tick);
    };
    let mut raw = Vec::new();
    std::io::Seek::rewind(&mut sink)?;
    std::io::Read::read_to_end(&mut sink, &mut raw)?;
    Ok((String::from_utf8_lossy(&raw).into_owned(), status))
}

/// Runs and checks (or, with `bless`, rewrites) the examples of one page. Returns the number
/// of blocks run and the failure texts.
fn page(root: &Path, bin: Option<&Path>, path: &Path, bless: bool) -> Result<(usize, Vec<String>)> {
    let rootstr = root.to_string_lossy().into_owned();
    let text = std::fs::read_to_string(path)?;
    let lines: Vec<&str> = text.lines().collect();
    let bl = blocks(&lines);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut failures = Vec::new();
    let mut ran = 0;
    let mut paired = vec![false; bl.len()];
    // Replacements of output blocks: (body start, closing fence, new body).
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (k, b) in bl.iter().enumerate() {
        let body = lines[b.start..b.end].join("\n");
        let at = b.start;
        if b.has("write") {
            let Some(title) = b.title() else {
                bail!("{name}:{at}: a `write` block needs title=\"path\"");
            };
            let file = write_target(root, title).with_context(|| format!("{name}:{at}"))?;
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&file, format!("{body}\n"))?;
        } else if b.has("run") {
            ran += 1;
            guard(&body).with_context(|| format!("{name}:{at}"))?;
            let want = b.exit().with_context(|| format!("{name}:{at}"))?;
            let (raw, code) = run_script_in(root, &body, bin)?;
            if raw.contains("note[APP0302]") {
                bail!(
                    "{name}:{at}: sc reports an unknown build id (`note[APP0302]`); build it \
                     with `cargo xtask examples`, which sets SC_GIT_COMMIT"
                );
            }
            let actual = normalise(&raw, &rootstr);
            let ended_as_expected = code.code() == Some(want);
            if !ended_as_expected {
                failures.push(format!(
                    "{name}:{at}: exit status is {code}, expected {want}; output:\n{}",
                    shown(&actual)
                ));
            }
            let next = bl.get(k + 1).filter(|n| {
                n.has("out")
                    && lines[b.end + 1..n.start - 1]
                        .iter()
                        .all(|l| l.trim().is_empty())
            });
            if let Some(n) = next {
                paired[k + 1] = true;
                let mut expected = lines[n.start..n.end].join("\n");
                if !expected.is_empty() {
                    expected.push('\n');
                }
                if expected != actual {
                    if bless && !ended_as_expected {
                        failures.push(format!("{name}:{at}: not recorded, the command failed"));
                    } else if bless && actual.is_empty() {
                        failures.push(format!(
                            "{name}:{at}: not recorded, the output is empty and the page has one; \
                             empty the `out` block by hand if that is intended"
                        ));
                    } else if bless {
                        edits.push((n.start, n.end, actual));
                    } else {
                        failures.push(format!(
                            "{name}:{at}: output differs (- page, + actual):\n{}",
                            diff(&expected, &actual)
                        ));
                    }
                }
            }
        }
    }
    for (k, b) in bl.iter().enumerate() {
        if b.has("out") && !paired[k] {
            bail!(
                "{name}:{}: an `out` block must directly follow a `run` block (blank lines only \
                 between them)",
                b.start
            );
        }
    }
    if bless && !edits.is_empty() {
        let mut out: Vec<String> = lines.iter().map(|s| (*s).to_owned()).collect();
        for (s, e, body) in edits.into_iter().rev() {
            out.splice(s..e, body.lines().map(str::to_owned));
        }
        std::fs::write(path, out.join("\n") + "\n")?;
        eprintln!("blessed {name}");
    }
    Ok((ran, failures))
}

/// The pages call `target/debug/siliconcraft` (the compatibility form, see the module
/// documentation). When `CARGO_TARGET_DIR` puts the build elsewhere (the CI runner keeps it
/// outside the checkout), that path becomes a link to the built binary. The help examples use
/// it.
///
/// # Errors
/// The link cannot be made.
pub fn link_binary(root: &Path) -> Result<()> {
    if std::env::var_os("CARGO_TARGET_DIR").is_none() {
        return Ok(());
    }
    let built = built_binary(root);
    let bin_dir = root.join("target").join("debug");
    let page = bin_dir.join("siliconcraft");
    if built == page {
        return Ok(());
    }
    if page.symlink_metadata().is_ok() {
        std::fs::remove_file(&page)?;
    }
    std::fs::create_dir_all(&bin_dir)?;
    std::os::unix::fs::symlink(&built, &page)
        .with_context(|| format!("cannot link {} to {}", page.display(), built.display()))
}

/// Checks the examples of the guide pages (all, or `only` and what it requires), or rewrites
/// their output blocks with `bless`, in a kit built for the run.
///
/// # Errors
/// The build, the kit or a page fails, or an output differs.
pub fn run(root: &Path, bless: bool, only: Option<&str>) -> Result<()> {
    if std::env::var_os("SC_SKY130_HD").is_none() {
        bail!("SC_SKY130_HD is not set: run inside `nix develop`");
    }
    cmd::run("cargo", &["build", "-p", "siliconcraft", "--locked"])?;
    let work = Work::kit(root, "examples", &built_binary(root))?;
    let mut failures = Vec::new();
    let mut ran = 0;
    for p in select(pages(root)?, only)? {
        // A required page is only checked, never rewritten, when another page is selected.
        let (n, f) = page(
            work.dir(),
            work.bin(),
            &p.path,
            bless && only.is_none_or(|o| o == p.stem),
        )?;
        ran += n;
        failures.extend(f);
    }
    if !failures.is_empty() && bless {
        bail!(
            "{} failure(s), and these examples were not recorded (files of the run: {}):\n\n{}",
            failures.len(),
            work.dir().display(),
            failures.join("\n")
        );
    }
    if !failures.is_empty() {
        bail!(
            "{} example(s) differ from their page (files of the run: {}). Run `cargo xtask \
             examples --bless` to update the pages if the change is intended.\n\n{}",
            failures.len(),
            work.dir().display(),
            failures.join("\n")
        );
    }
    work.finish()?;
    eprintln!("examples: {ran} commands ran, outputs match");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sandbox with one page; returns its folder and the page path.
    fn fixture(body: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.md");
        std::fs::write(&path, format!("---\ntitle: t\n---\n\n{body}")).unwrap();
        (dir, path)
    }

    fn fence(info: &str, body: &str) -> String {
        format!("```{info}\n{body}\n```\n\n")
    }

    const SETUP: &str = "```sh run\nmkdir -p out\n```\n\n";

    #[test]
    fn blocks_read_info_and_ranges() {
        let l = ["a", "```sh run", "x", "```", "```text out", "y", "```"];
        let b = blocks(&l);
        assert_eq!(b.len(), 2);
        assert!(b[0].has("run") && !b[0].has("out"));
        assert_eq!((b[1].start, b[1].end), (5, 6));
    }

    #[test]
    fn title_and_exit_are_read() {
        let l = [
            "```toml write title=\"out/f.toml\"",
            "```",
            "```sh run exit=3",
            "```",
        ];
        let b = blocks(&l);
        assert_eq!(b[0].title(), Some("out/f.toml"));
        assert_eq!(b[0].exit().unwrap(), 0);
        assert_eq!(b[1].exit().unwrap(), 3);
    }

    #[test]
    fn normalise_replaces_the_hash_and_the_root() {
        let t = "in /r/x\n  \"input_hash\": \"blake3:ab\",\nok\n";
        assert_eq!(
            normalise(t, "/r"),
            "in <root>/x\n  \"input_hash\": \"<hash>\",\nok\n"
        );
    }

    #[test]
    fn normalise_drops_the_note_of_the_seccomp_sandbox_only() {
        let t = "x\nnote[RTL0436]: the slang worker denied itself file access with seccomp\nnote[RTL0437]: y\n";
        assert_eq!(normalise(t, "/r"), "x\nnote[RTL0437]: y\n");
    }

    #[test]
    fn normalise_replaces_process_numbers() {
        let t = "  \"pid\": 4711,\n  \"elapsed_s\": 3\n  \"pid\": null,\n  \"step\": 2\n";
        assert_eq!(
            normalise(t, "/r"),
            "  \"pid\": <n>,\n  \"elapsed_s\": <n>\n  \"pid\": null,\n  \"step\": 2\n"
        );
    }

    #[test]
    fn normalise_replaces_whether_a_process_is_alive() {
        let t =
            "  \"alive\": true,\n  \"alive\": false\n  \"alive\": null,\n  \"is_alive\": true\n";
        assert_eq!(
            normalise(t, "/r"),
            "  \"alive\": <alive>,\n  \"alive\": <alive>\n  \"alive\": null,\n  \"is_alive\": true\n"
        );
    }

    #[test]
    fn normalise_keeps_other_text() {
        // The build id note is not filtered: the check fails on it instead.
        let t = "note[APP0302]: build id unknown\n";
        assert_eq!(normalise(t, "/r"), t);
        // A root that is only part of a longer path or name stays.
        assert_eq!(normalise("/rx/a\n", "/r"), "/rx/a\n");
        assert_eq!(normalise("a/r/x\n", "/r"), "a/r/x\n");
        assert_eq!(normalise("/r.bak\n", "/r"), "/r.bak\n");
        // A root at the end or before a quote or a colon is a whole prefix.
        assert_eq!(normalise("at /r\n", "/r"), "at <root>\n");
        assert_eq!(normalise("\"/r/a\": x\n", "/r"), "\"<root>/a\": x\n");
        // A line without `input_hash` keeps its hash-like text.
        assert_eq!(
            normalise("\"digest\": \"blake3:ab\"\n", "/r"),
            "\"digest\": \"blake3:ab\"\n"
        );
    }

    #[test]
    fn diff_marks_changed_lines() {
        assert_eq!(diff("a\nb\nc\n", "a\nx\nc\n"), "  a\n+ x\n- b\n  c\n");
    }

    #[test]
    fn order_is_read_only_under_sidebar() {
        let page = "---\ntitle: a\nsidebar:\n  order: 3\n---\norder: 9\n";
        assert_eq!(order_of(page), 3);
        assert_eq!(order_of("---\ntitle: a\n---\n"), u32::MAX);
        assert_eq!(order_of("---\nfoo:\n  order: 4\n---\n"), u32::MAX);
        assert_eq!(order_of("---\norder: 4\n---\n"), u32::MAX);
    }

    #[test]
    fn requires_is_read() {
        assert_eq!(
            front_key(
                "---\ntitle: a\nrequires: getting-started\n---\n",
                "requires"
            ),
            Some("getting-started")
        );
        assert_eq!(
            front_key("---\ntitle: a\n---\nrequires: x\n", "requires"),
            None
        );
    }

    #[test]
    fn guard_accepts_the_example_shapes() {
        guard("HD=$SC_SKY130_HD\ntarget/debug/siliconcraft lib build \\\n  --out out/hd.sclib 2>out/log")
            .unwrap();
        guard("mkdir -p out\n\nls out out/run1").unwrap();
        guard("target/debug/siliconcraft run out/f.toml > out/x 2>&1").unwrap();
    }

    #[test]
    fn guard_rejects_other_commands() {
        let bad = [
            "echo hi",
            "rm -rf out",
            "target/debug/siliconcraft a; echo",
            "target/debug/siliconcraft a | cat",
            "target/debug/siliconcraft a && b",
            "target/debug/siliconcraft `x`",
            "target/debug/siliconcraft $(x)",
            "target/debug/siliconcraft a > /etc/x",
            "target/debug/siliconcraft a >../x",
            "target/debug/siliconcraft a < out/x",
            "X=$HOME",
            "x=$SC_SKY130_HD",
            "ls /",
        ];
        for b in bad {
            assert!(guard(b).is_err(), "{b} was accepted");
        }
    }

    #[test]
    fn titles_must_be_plain_and_below_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(write_target(root, "out/a/b.toml").is_ok());
        for bad in [
            "a.toml", "out", "/etc/x", "out/../x", "../out/x", "x/out/y", "./out/x",
        ] {
            assert!(write_target(root, bad).is_err(), "{bad} was accepted");
        }
        std::fs::create_dir_all(root.join("out")).unwrap();
        std::os::unix::fs::symlink("/tmp", root.join("out/link")).unwrap();
        assert!(write_target(root, "out/link/x.toml").is_err());
        assert!(write_target(root, "out/link").is_err());
    }

    #[test]
    fn passing_page() {
        let body = format!(
            "{SETUP}{}{}{}",
            fence("toml write title=\"out/a.toml\"", "k = 1"),
            fence("sh run", "ls out"),
            fence("text out", "a.toml")
        );
        let (dir, p) = fixture(&body);
        let (ran, failures) = page(dir.path(), None, &p, false).unwrap();
        assert_eq!(ran, 2);
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn mismatch_fails_with_a_diff_and_bless_fixes_it() {
        let body = format!(
            "{SETUP}{}{}{}",
            fence("toml write title=\"out/a.toml\"", "k = 1"),
            fence("sh run", "ls out"),
            fence("text out", "wrong")
        );
        let (dir, p) = fixture(&body);
        let (_, failures) = page(dir.path(), None, &p, false).unwrap();
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("- wrong"), "{}", failures[0]);
        let (_, failures) = page(dir.path(), None, &p, true).unwrap();
        assert_eq!(failures.len(), 0);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("```text out\na.toml\n```"), "{text}");
        assert!(!text.contains("wrong"));
        let (_, failures) = page(dir.path(), None, &p, false).unwrap();
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn bless_does_not_record_a_failed_command() {
        let body = format!(
            "{SETUP}{}{}{}{}{}",
            fence("sh run", "ls out/missing"),
            fence("text out", "good"),
            fence("toml write title=\"out/new\"", "k = 1"),
            fence("sh run", "ls out"),
            fence("text out", "old")
        );
        let (dir, p) = fixture(&body);
        let (n, f) = page(dir.path(), None, &p, true).unwrap();
        assert_eq!((n, f.len()), (3, 2), "{f:?}");
        assert!(f[0].contains("exit status is"), "{}", f[0]);
        assert!(
            f[1].contains("not recorded, the command failed"),
            "{}",
            f[1]
        );
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("```text out\ngood\n```"), "{text}");
        // The other example of the page is still recorded.
        assert!(text.contains("```text out\nnew\n```"), "{text}");
    }

    #[test]
    fn bless_does_not_replace_an_output_by_nothing() {
        let body = format!(
            "{SETUP}{}{}",
            fence("sh run", "ls out"),
            fence("text out", "good")
        );
        let (dir, p) = fixture(&body);
        let (_, f) = page(dir.path(), None, &p, true).unwrap();
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("output is empty"), "{}", f[0]);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("```text out\ngood\n```"), "{text}");
    }

    #[test]
    fn bless_keeps_exit() {
        let body = format!(
            "{SETUP}{}{}",
            fence("sh run exit=2", "ls out/missing"),
            fence("text out", "old")
        );
        let (dir, p) = fixture(&body);
        page(dir.path(), None, &p, true).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("```sh run exit=2\n"), "{text}");
        assert!(!text.contains("old"));
    }

    #[test]
    fn misaligned_out_is_an_error() {
        let with_prose = format!(
            "{SETUP}{}text between\n\n{}",
            fence("sh run", "ls out"),
            fence("text out", "")
        );
        let (dir, p) = fixture(&with_prose);
        let e = page(dir.path(), None, &p, false).unwrap_err().to_string();
        assert!(e.contains("must directly follow"), "{e}");
        let alone = format!("{SETUP}prose\n\n{}", fence("text out", "x"));
        let (dir, p) = fixture(&alone);
        assert!(page(dir.path(), None, &p, false).is_err());
    }

    #[test]
    fn bad_title_is_an_error() {
        let body = format!(
            "{SETUP}{}",
            fence("toml write title=\"../x.toml\"", "k = 1")
        );
        let (dir, p) = fixture(&body);
        let e = format!("{:#}", page(dir.path(), None, &p, false).unwrap_err());
        assert!(e.contains("below `out/`"), "{e}");
        assert!(!dir.path().join("x.toml").exists());
    }

    #[test]
    fn wrong_exit_fails_and_names_the_status() {
        let body = format!("{SETUP}{}", fence("sh run", "ls out/missing"));
        let (dir, p) = fixture(&body);
        let (_, failures) = page(dir.path(), None, &p, false).unwrap();
        assert_eq!(failures.len(), 1);
        assert!(
            failures[0].contains("exit status is 2, expected 0"),
            "{}",
            failures[0]
        );
        let ok = format!("{SETUP}{}", fence("sh run exit=2", "ls out/missing"));
        let (dir, p) = fixture(&ok);
        assert_eq!(page(dir.path(), None, &p, false).unwrap().1.len(), 0);
    }

    #[test]
    fn rejected_command_is_an_error_and_does_not_run() {
        let body = format!(
            "{SETUP}{}",
            fence("sh run", "mkdir -p out\necho hi > out/evil")
        );
        let (dir, p) = fixture(&body);
        let e = format!("{:#}", page(dir.path(), None, &p, false).unwrap_err());
        assert!(e.contains("must start with"), "{e}");
        assert!(!dir.path().join("out/evil").exists());
    }

    #[test]
    fn pages_are_ordered_and_requires_is_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let guide = dir.path().join(GUIDE);
        std::fs::create_dir_all(&guide).unwrap();
        let w = |n: &str, order: u32, req: &str| {
            std::fs::write(
                guide.join(format!("{n}.md")),
                format!("---\ntitle: {n}\n{req}sidebar:\n  order: {order}\n---\n"),
            )
            .unwrap();
        };
        w("b", 2, "requires: a\n");
        w("a", 1, "");
        w("c", 3, "");
        let list = pages(dir.path()).unwrap();
        let stems: Vec<&str> = list.iter().map(|p| p.stem.as_str()).collect();
        assert_eq!(stems, ["a", "b", "c"]);
        let only: Vec<String> = select(pages(dir.path()).unwrap(), Some("b"))
            .unwrap()
            .into_iter()
            .map(|p| p.stem)
            .collect();
        assert_eq!(only, ["a", "b"]);
        assert!(select(pages(dir.path()).unwrap(), Some("zzz")).is_err());
        w("a", 5, "");
        assert!(
            pages(dir.path()).is_err(),
            "b requires a, which now comes later"
        );
    }

    #[test]
    fn chapters_follow_the_root_pages_and_mdx_counts() {
        let dir = tempfile::tempdir().unwrap();
        let guide = dir.path().join(GUIDE);
        let w = |rel: &str, order: u32, req: &str| {
            let file = guide.join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                file,
                format!("---\ntitle: t\n{req}sidebar:\n  order: {order}\n---\n"),
            )
            .unwrap();
        };
        w("start.md", 1, "");
        w("late/index.mdx", 5, "");
        w("late/z.mdx", 1, "requires: first\n");
        w("early/index.mdx", 3, "");
        w("early/first.mdx", 9, "requires: start\n");
        let stems: Vec<String> = pages(dir.path())
            .unwrap()
            .into_iter()
            .map(|p| p.stem)
            .collect();
        assert_eq!(
            stems,
            ["start", "first", "z"],
            "no index page, chapters by index order"
        );
        w("early/index.mdx", 7, "");
        let err = format!("{:#}", pages(dir.path()).unwrap_err());
        assert!(
            err.contains("z: requires first, which is not an earlier page"),
            "{err}"
        );
        std::fs::remove_file(guide.join("late/index.mdx")).unwrap();
        assert!(
            pages(dir.path()).is_err(),
            "a chapter folder needs its index"
        );
    }

    #[test]
    fn script_end_is_reported_with_its_cause() {
        let dir = tempfile::tempdir().unwrap();
        let run = |s: &str| run_script(dir.path(), s).unwrap();
        assert_eq!(run("exit 3").1, Exit::Code(3));
        assert_eq!(run("kill -9 $$").1, Exit::Signal(9));
        let (out, e) = run("echo hi; echo err >&2; exit 1");
        assert_eq!((out.as_str(), e), ("hi\nerr\n", Exit::Code(1)));
        assert_eq!(Exit::Signal(9).to_string(), "none (killed by signal 9)");
        assert!(
            Exit::TimedOut
                .to_string()
                .starts_with("none (timed out after")
        );
        assert_eq!(shown(" \n"), "(no output)");
        assert_eq!(shown("x\n"), "x\n");
    }

    /// The flaky runs: the files of a run must survive a clean of the checkout's `out/` and
    /// the start of another run.
    #[test]
    fn a_run_keeps_its_out_when_another_run_cleans() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("target/debug");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("siliconcraft"), "").unwrap();
        let a = Work::new(root.path(), "a").unwrap();
        let first = format!(
            "{SETUP}{}",
            fence("toml write title=\"out/hd.sclib\"", "lib")
        );
        let (_d, p) = fixture(&first);
        let (_, f) = page(a.dir(), None, &p, false).unwrap();
        assert!(f.is_empty(), "{f:?}");
        // Another run starts and the checkout's own `out/` is cleaned.
        std::fs::create_dir_all(root.path().join("out")).unwrap();
        let b = Work::new(root.path(), "b").unwrap();
        std::fs::remove_dir_all(root.path().join("out")).unwrap();
        b.finish().unwrap();
        let second = format!(
            "{SETUP}{}{}",
            fence("sh run", "ls out"),
            fence("text out", "hd.sclib")
        );
        let (_d2, p2) = fixture(&second);
        let (_, f) = page(a.dir(), None, &p2, false).unwrap();
        assert!(f.is_empty(), "the file of run a is gone: {f:?}");
        assert!(a.dir().join("target/debug/siliconcraft").exists());
        let dir = a.dir().to_path_buf();
        a.finish().unwrap();
        assert!(!dir.exists());
    }

    /// A page names `siliconcraft` alone: the run finds it in the folder put first on `PATH`.
    #[test]
    fn a_block_runs_the_siliconcraft_of_the_bin_folder() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("siliconcraft");
        std::fs::write(&exe, "#!/bin/sh\necho \"from bin: $1\"\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let body = format!(
            "{}{}",
            fence("sh run", "siliconcraft hello"),
            fence("text out", "from bin: hello")
        );
        let (dir, p) = fixture(&body);
        let (ran, f) = page(dir.path(), Some(&bin), &p, false).unwrap();
        assert_eq!(ran, 1);
        assert!(f.is_empty(), "{f:?}");
    }

    #[test]
    fn guard_accepts_siliconcraft_on_the_path() {
        guard("siliconcraft run counter.tcl --set 'cts.cells=[\"a\"]' > out/log 2>&1").unwrap();
        assert!(guard("siliconcraftx run").is_err());
        assert!(guard("siliconcraft run a; rm -rf out").is_err());
    }

    #[test]
    fn the_built_binary_follows_the_target_folder() {
        // Without `CARGO_TARGET_DIR` (as nextest runs it here) the build is below the root.
        if std::env::var_os("CARGO_TARGET_DIR").is_none() {
            assert_eq!(
                built_binary(Path::new("/r")),
                PathBuf::from("/r/target/debug/siliconcraft")
            );
        }
    }
}
