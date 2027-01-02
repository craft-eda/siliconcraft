//! `cargo xtask frontend`: checks of the RTL frontend that need local files, and the commands of
//! the slang worker (`kinds`, `record`, `check`, `corpus`). `record`, `check` and `corpus` run
//! the pinned worker from `SC_WORKERS`, so they need `nix develop .#synth`; CI never runs them.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
pub(crate) mod ast;
pub(crate) mod sandbox;
use craft_frontend::exchange::bundle::{
    BundleInput, CompilationUnit, SLANG_LIMITS, SlangOptions, bundle,
};

/// The local text of IEEE 1800-2023 (pdftotext), relative to the workspace root.
const DEFAULT_TEXT: &str = ".scratch/refs/ieee1800/ieee1800-2023.txt";
/// The worker sources, relative to the workspace root.
const WORKER_DIR: &str = "workers/slang";
/// The RTL cases of the fixtures.
pub(crate) const RTL_DIR: &str = "crates/craft-frontend/tests/rtl";
/// The exchanges that the pinned worker wrote for the cases.
const EXCHANGE_DIR: &str = "crates/craft-frontend/tests/exchange";
/// The Word IR text that lowering the recorded exchanges gives.
const WORD_DIR: &str = "crates/craft-frontend/tests/word";

#[derive(Subcommand)]
pub enum Action {
    /// Check that every clause cited in the `SystemVerilog` inventory is a heading of the
    /// standard text, and that each keyword, operator or system name appears in the body of
    /// its clause. Not part of CI: the text is not in git.
    CiteCheck {
        /// The text of IEEE 1800-2023; default `.scratch/refs/ieee1800/ieee1800-2023.txt`.
        #[arg(long)]
        text: Option<PathBuf>,
    },
    /// Write `workers/slang/src/kinds.inc` from `workers/slang/kinds.tsv`.
    Kinds,
    /// Run the pinned worker on the RTL cases and write their exchanges and the Word IR text
    /// of their lowering (`tests/word/<case>.word`; none for a case that does not lower). Needs
    /// `nix develop .#synth`.
    Record {
        /// Only this case.
        #[arg(long)]
        case: Option<String>,
    },
    /// Run the pinned worker twice on every case and require equal bytes, equal to the
    /// checked-in fixtures; require the reversed sources of `hier_uniquify` to give the same
    /// bytes; require `--list-kinds` and `--version` to match their files. Needs
    /// `nix develop .#synth`.
    Check,
    /// Run only the probes of the file sandbox of the slang and GHDL workers (they are also part
    /// of `check`): under seccomp, asked for also where the kernel has Landlock, the workers
    /// give the exchanges of the fixtures and the note `RTL0436`, and an include outside the
    /// request is still `RTL0405`. Needs `nix develop .#synth`.
    SandboxProbes,
    /// Run only the settings probes of the `--ast-json` mode and of the note of
    /// `translate_off` (they are also part of `check`): a worker that ignores a setting of the
    /// bundle fails. Needs `nix develop .#synth`.
    AstProbes,
    /// Run the corpus of `bench/frontend` (Ibex with both clock gates, the pinned `cdc-fifo-gray`, the EPFL suite and the sv-tests subset)
    /// through `read` and `elaborate` with the pinned worker and print the report.
    /// Needs `nix develop .#synth`.
    Corpus {
        /// Only this design.
        #[arg(long)]
        design: Option<crate::corpus::Design>,
        /// Write `sv-tests.tsv` from the outcomes instead of comparing with it. Needs
        /// `--design sv-tests`.
        #[arg(long)]
        bless: bool,
        /// After the report, print the best of three lowering times per design (and the sum
        /// for sv-tests) with the load average. Use `--release`.
        #[arg(long)]
        time: bool,
    },
}

pub fn run(root: &Path, action: &Action) -> Result<()> {
    match action {
        Action::CiteCheck { text } => {
            let path = text.clone().unwrap_or_else(|| root.join(DEFAULT_TEXT));
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let problems = problems(craft_frontend::INVENTORY, &text);
            if problems.is_empty() {
                println!(
                    "cite-check: every cited clause is a heading of the text and holds its keywords"
                );
                return Ok(());
            }
            for p in &problems {
                eprintln!("{p}");
            }
            bail!("{} cite-check problems", problems.len())
        }
        Action::Kinds => kinds(root),
        Action::Record { case } => record(root, case.as_deref()),
        Action::Check => check(root),
        Action::SandboxProbes => {
            let failures = sandbox::probes(root)?;
            if failures.is_empty() {
                println!("sandbox-probes: the workers run the same under seccomp and say so");
                return Ok(());
            }
            for f in &failures {
                eprintln!("sandbox-probes: {f}");
            }
            bail!("{} probes failed", failures.len())
        }
        Action::AstProbes => {
            let failures = ast::probes(&Worker::from_env()?)?;
            if failures.is_empty() {
                println!("ast-probes: every setting of the bundle changes what the worker does");
                return Ok(());
            }
            for f in &failures {
                eprintln!("ast-probes: {f}");
            }
            bail!("{} probes failed", failures.len())
        }
        Action::Corpus {
            design,
            bless,
            time,
        } => crate::corpus::run(root, *design, *bless, *time),
    }
}

// ---------------------------------------------------------------------------------------
// kinds.inc

/// The text of `kinds.inc` for the rows of `kinds.tsv`: one C++ initialiser per row.
pub(crate) fn kinds_inc(tsv: &str) -> Result<String> {
    let mut lines = tsv.lines();
    if lines.next() != Some("enum\tkind\tcontext\tname\tschema") {
        bail!("kinds.tsv has no header `enum, kind, context, name, schema`");
    }
    let mut out =
        String::from("// Generated from kinds.tsv by `cargo xtask frontend kinds`. Do not edit.\n");
    for (i, line) in lines.enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        let [en, kind, context, name, schema] = f[..] else {
            bail!("kinds.tsv row {} has {} fields, not 5", i + 2, f.len());
        };
        let yes = match schema {
            "yes" => true,
            "no" => false,
            other => bail!(
                "kinds.tsv row {}: schema `{other}` is neither yes nor no",
                i + 2
            ),
        };
        writeln!(
            out,
            "{{{}, {}, {}, {}, {yes}}},",
            cpp(en),
            cpp(kind),
            cpp(context),
            cpp(name)
        )?;
    }
    Ok(out)
}

/// `s` as a C++ string literal.
fn cpp(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn kinds(root: &Path) -> Result<()> {
    let tsv = std::fs::read_to_string(root.join(WORKER_DIR).join("kinds.tsv"))
        .context("reading kinds.tsv")?;
    let inc = kinds_inc(&tsv)?;
    let out = root.join(WORKER_DIR).join("src/kinds.inc");
    std::fs::write(&out, inc).with_context(|| format!("writing {}", out.display()))?;
    println!("kinds: wrote {}", out.display());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The pinned worker

/// The slang worker named by the manifest in `SC_WORKERS`.
pub(crate) struct Worker {
    path: PathBuf,
    version: String,
}

impl Worker {
    pub(crate) fn from_env() -> Result<Worker> {
        let manifest = std::env::var_os("SC_WORKERS")
            .context("SC_WORKERS is not set; run inside `nix develop .#synth`")?;
        let text = std::fs::read_to_string(&manifest)
            .with_context(|| format!("reading {}", Path::new(&manifest).display()))?;
        let v: serde_json::Value = serde_json::from_str(&text).context("parsing workers.json")?;
        let slang = &v["workers"]["slang"];
        let path = slang["path"]
            .as_str()
            .context("workers.json has no slang path")?;
        let version = slang["version"]
            .as_str()
            .context("workers.json has no slang version")?;
        Ok(Worker {
            path: PathBuf::from(path),
            version: version.to_owned(),
        })
    }

    /// The path of the worker binary.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Runs the worker with `args` in `dir`, with the cleared environment of a worker job.
    fn run(&self, dir: &Path, args: &[&str]) -> Result<std::process::Output> {
        Command::new(&self.path)
            .args(args)
            .current_dir(dir)
            .env_clear()
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .output()
            .with_context(|| format!("starting {}", self.path.display()))
    }

    /// The exchange bytes for the request `bundle`.
    pub(crate) fn elaborate(&self, bundle: &[u8]) -> Result<Vec<u8>> {
        self.write(bundle, "--out", "exchange.json", &[])
    }

    /// The exchange bytes for the request `bundle`, with the worker under seccomp also where
    /// the kernel has Landlock.
    pub(crate) fn elaborate_seccomp(&self, bundle: &[u8]) -> Result<Vec<u8>> {
        self.write(bundle, "--out", "exchange.json", &["--sandbox", "seccomp"])
    }

    /// What the worker does in its `--ast-json` mode on the request `bundle`: the file, the exit
    /// code (0, or 3 with errors) and standard error.
    pub(crate) fn ast_json(&self, bundle: &[u8]) -> Result<ast::AstRun> {
        self.ast_json_with(bundle, &[])
    }

    /// [`Worker::ast_json`] with the arguments `extra` after the usual ones.
    pub(crate) fn ast_json_with(&self, bundle: &[u8], extra: &[&str]) -> Result<ast::AstRun> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("bundle.json"), bundle)?;
        let mut args = vec!["--request", "bundle.json", "--ast-json", "ast.json"];
        args.extend_from_slice(extra);
        let out = self.run(dir.path(), &args)?;
        Ok(ast::AstRun {
            json: std::fs::read(dir.path().join("ast.json")).unwrap_or_default(),
            exit: out.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    /// Runs the worker with the output flag `flag` and the arguments `extra`, and returns the
    /// file `file` it wrote.
    fn write(&self, bundle: &[u8], flag: &str, file: &str, extra: &[&str]) -> Result<Vec<u8>> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("bundle.json"), bundle)?;
        // A file that an include of `Cargo.toml` would find if the worker could read the
        // directory it runs in. The case `include_cwd_cargo` fails when the worker reads it.
        std::fs::write(dir.path().join("Cargo.toml"), "canary = true\n")?;
        let mut args = vec!["--request", "bundle.json", flag, file];
        args.extend_from_slice(extra);
        let out = self.run(dir.path(), &args)?;
        if !out.status.success() {
            bail!(
                "the worker exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(std::fs::read(dir.path().join(file))?)
    }
}

// ---------------------------------------------------------------------------------------
// Cases

/// One RTL case: its source files and header files as (logical path, text).
pub(crate) struct Case {
    pub(crate) name: String,
    pub(crate) sources: Vec<(String, String)>,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) options: SlangOptions,
}

/// True when `name` has the extension `ext` (without the dot).
pub(crate) fn has_ext(name: &str, ext: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| e == ext)
}

/// The names of the files of `dir` that satisfy `keep`, sorted.
fn sorted_files(dir: &Path, keep: impl Fn(&str) -> bool) -> Result<Vec<String>> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if e.path().is_file() && keep(&name) {
            v.push(name);
        }
    }
    v.sort();
    Ok(v)
}

/// The cases of `tests/rtl`. A case `x` is the file `x.sv` (no dot in the stem). Its sidecar
/// sources are `x.<name>.sv` and its headers are `inc/x.<name>.svh`, which `include` finds in
/// the directory `inc`.
pub(crate) fn load_cases(root: &Path, only: Option<&str>) -> Result<Vec<Case>> {
    load_cases_in(&root.join(RTL_DIR), only)
}

/// The cases of the directory `rtl`, as [`load_cases`].
pub(crate) fn load_cases_in(rtl: &Path, only: Option<&str>) -> Result<Vec<Case>> {
    let all = sorted_files(rtl, |n| has_ext(n, "sv"))?;
    let mut cases = Vec::new();
    for file in &all {
        let stem = file.trim_end_matches(".sv");
        if stem.contains('.') || only.is_some_and(|o| o != stem) {
            continue;
        }
        let prefix = format!("{stem}.");
        let mut names = vec![file.clone()];
        names.extend(
            all.iter()
                .filter(|n| n.starts_with(&prefix) && *n != file)
                .cloned(),
        );
        let sources = names
            .into_iter()
            .map(|n| Ok((n.clone(), std::fs::read_to_string(rtl.join(&n))?)))
            .collect::<Result<Vec<_>>>()?;
        let inc = rtl.join("inc");
        let headers = if inc.is_dir() {
            sorted_files(&inc, |n| n.starts_with(&prefix) && has_ext(n, "svh"))?
                .into_iter()
                .map(|n| Ok((format!("inc/{n}"), std::fs::read_to_string(inc.join(&n))?)))
                .collect::<Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        // The slang options of a case are the optional sidecar `<case>.options.json`; a case
        // without one is read with every option off.
        let options_file = rtl.join(format!("{stem}.options.json"));
        let options = if options_file.is_file() {
            serde_json::from_str(&std::fs::read_to_string(&options_file)?)
                .with_context(|| format!("reading {}", options_file.display()))?
        } else {
            SlangOptions::default()
        };
        cases.push(Case {
            name: stem.to_owned(),
            sources,
            headers,
            options,
        });
    }
    if let Some(o) = only
        && cases.is_empty()
    {
        bail!("no case `{o}` in {}", rtl.display());
    }
    Ok(cases)
}

/// The request for `case`: one compilation unit per file, the case as top.
pub(crate) fn case_bundle(case: &Case, reverse: bool) -> Vec<u8> {
    let mut sources: Vec<(&str, &str)> = case
        .sources
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let mut headers: Vec<(&str, &str)> = case
        .headers
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    if reverse {
        sources.reverse();
        headers.reverse();
    }
    let include_dirs: &[&str] = if headers.is_empty() { &[] } else { &["inc"] };
    bundle(&BundleInput {
        sources: &sources,
        headers: &headers,
        include_dirs,
        defines: &[],
        unit: CompilationUnit::PerFile,
        top: std::slice::from_ref(&case.name),
        params: &[],
        limits: &SLANG_LIMITS,
        options: &case.options,
    })
}

fn record(root: &Path, only: Option<&str>) -> Result<()> {
    let worker = Worker::from_env()?;
    let out_dir = root.join(EXCHANGE_DIR);
    let word_dir = root.join(WORD_DIR);
    std::fs::create_dir_all(&out_dir)?;
    std::fs::create_dir_all(&word_dir)?;
    for case in load_cases(root, only)? {
        let bytes = worker
            .elaborate(&case_bundle(&case, false))
            .with_context(|| format!("case {}", case.name))?;
        let path = out_dir.join(format!("{}.json", case.name));
        std::fs::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))?;
        let word = word_dir.join(format!("{}.word", case.name));
        let note = match word_text(&bytes) {
            Ok(text) => {
                std::fs::write(&word, text)
                    .with_context(|| format!("writing {}", word.display()))?;
                "word written".to_owned()
            }
            Err(why) => {
                if word.exists() {
                    std::fs::remove_file(&word)?;
                }
                format!("no word: {why}")
            }
        };
        println!("record: {} ({} bytes, {note})", case.name, bytes.len());
    }
    Ok(())
}

/// The Word IR text of lowering the exchange `bytes` with the knob defaults, or the reason why
/// there is none: the first error code of the exchange reader, of lowering or of the verifier.
fn word_text(bytes: &[u8]) -> std::result::Result<String, String> {
    let first_error = |d: &[craft_api::diag::Diagnostic]| {
        d.iter()
            .find(|d| d.severity() == craft_api::diag::Severity::Error)
            .map_or_else(
                || "an error".to_owned(),
                |d| format!("{} {}", d.code().as_str(), d.message),
            )
    };
    let ex = craft_frontend::exchange::read(bytes)
        .map_err(|d| format!("{} {}", d.code().as_str(), d.message))?;
    if ex
        .diags
        .iter()
        .any(|d| d.severity == craft_frontend::exchange::model::DiagSeverity::Error)
    {
        return Err("the exchange holds an error diagnostic".to_owned());
    }
    let lowered =
        craft_frontend::lower::lower(&ex, &craft_frontend::lower::LowerOptions::defaults(), None)
            .map_err(|d| first_error(&d))?;
    if lowered
        .diags
        .iter()
        .any(|d| d.severity() == craft_api::diag::Severity::Error)
    {
        return Err(first_error(&lowered.diags));
    }
    let design = craft_db::Design::new();
    let report = craft_word::verify(
        &lowered.ir,
        &design.dp_regions,
        &craft_word::VerifyOptions::structural(0),
    );
    if report
        .diags
        .iter()
        .any(|d| d.severity() == craft_api::diag::Severity::Error)
    {
        return Err(first_error(&report.diags));
    }
    Ok(craft_word::print(&lowered.ir, &design))
}

/// The offset of the first byte that differs, or `None` for equal bytes.
fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    if a == b {
        return None;
    }
    Some(a.iter().zip(b).take_while(|(x, y)| x == y).count())
}

fn check(root: &Path) -> Result<()> {
    let worker = Worker::from_env()?;
    let tmp = tempfile::tempdir()?;
    let mut failures = Vec::new();
    let mut count = 0usize;
    let mut reversed_cases = 0usize;
    for case in load_cases(root, None)? {
        count += 1;
        let first = worker.elaborate(&case_bundle(&case, false))?;
        let second = worker.elaborate(&case_bundle(&case, false))?;
        if let Some(at) = first_difference(&first, &second) {
            failures.push(format!("{}: two runs differ at byte {at}", case.name));
        }
        // The worker under seccomp writes the same bytes as under Landlock.
        let seccomp = worker.elaborate_seccomp(&case_bundle(&case, false))?;
        if let Some(at) = first_difference(&first, &seccomp) {
            failures.push(format!(
                "{}: the run under seccomp differs at byte {at}",
                case.name
            ));
        }
        let fixture = root.join(EXCHANGE_DIR).join(format!("{}.json", case.name));
        match std::fs::read(&fixture) {
            Ok(want) => {
                failures.extend(ast::check_case(&worker, &case, &want)?);
                if let Some(at) = first_difference(&first, &want) {
                    std::fs::write(tmp.path().join(format!("{}.json", case.name)), &first)?;
                    failures.push(format!(
                        "{}: differs from the fixture at byte {at}; run `cargo xtask frontend record`",
                        case.name
                    ));
                }
            }
            Err(e) => failures.push(format!("{}: no fixture ({e})", case.name)),
        }
        // Every case with several sources or headers is also run with both lists reversed.
        if case.sources.len() > 1 || case.headers.len() > 1 {
            reversed_cases += 1;
            let reversed = worker.elaborate(&case_bundle(&case, true))?;
            if let Some(at) = first_difference(&first, &reversed) {
                failures.push(format!(
                    "{}: the reversed sources and headers give other bytes, differing at byte {at}",
                    case.name
                ));
            }
        }
    }
    failures.extend(sandbox::probes(root)?);
    failures.extend(ast::link_members_check()?);
    failures.extend(ast::probes(&worker)?);
    let (controlled, differences) = ast::driver_control(&worker, &load_cases(root, None)?)?;
    failures.extend(differences);
    let wdir = root.join(WORKER_DIR);
    let listed = worker.run(tmp.path(), &["--list-kinds"])?;
    let want = std::fs::read(wdir.join("kinds-list.txt"))?;
    if let Some(at) = first_difference(&listed.stdout, &want) {
        failures.push(format!(
            "--list-kinds differs from kinds-list.txt at byte {at}"
        ));
    }
    let version = worker.run(tmp.path(), &["--version"])?;
    let file = std::fs::read_to_string(wdir.join("VERSION"))?;
    let got = String::from_utf8_lossy(&version.stdout).trim().to_owned();
    if got != file.trim() || worker.version != file.trim() {
        failures.push(format!(
            "version: the worker says `{got}`, the manifest `{}`, VERSION `{}`",
            worker.version,
            file.trim()
        ));
    }
    if failures.is_empty() {
        println!(
            "check: {count} cases are stable, equal to the fixtures, the same under seccomp and independent of source order ({reversed_cases} with several files, run reversed); --ast-json is stable and agrees with the slang driver on {controlled} cases; the sandbox probes pass; kinds and version match"
        );
        return Ok(());
    }
    for f in &failures {
        eprintln!("check: {f}");
    }
    bail!("{} checks failed", failures.len())
}

/// The headings of `text` as `(clause, line index)`, first occurrence of each clause.
fn headings(text: &[&str]) -> Vec<(String, usize)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (i, line) in text.iter().enumerate() {
        if let Some(c) = heading(line)
            && seen.insert(c)
        {
            out.push((c.to_owned(), i));
        }
    }
    out
}

/// The text of the clause body: from its heading to the next heading of the same or a higher
/// level, with a name split by a line break after an underscore joined again.
fn body(text: &[&str], heads: &[(String, usize)], clause: &str) -> Option<String> {
    let depth = clause.matches('.').count();
    let (_, start) = heads.iter().find(|(c, _)| c == clause)?;
    let end = heads
        .iter()
        .find(|(c, i)| i > start && c.matches('.').count() <= depth)
        .map_or(text.len(), |(_, i)| *i);
    let mut joined = String::new();
    for line in &text[*start..end] {
        joined.push_str(line);
        joined.push('\n');
    }
    let mut out = String::with_capacity(joined.len());
    let mut chars = joined.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '_' && chars.peek().is_some_and(|n| n.is_whitespace()) {
            while chars.peek().is_some_and(|n| n.is_whitespace()) {
                chars.next();
            }
        }
    }
    Some(out)
}

/// The problems of `inventory` against `text`: a cited clause that is not a heading (two to
/// four spaces, the clause, a space, and no full stop at the end), and a
/// name of one word that does not appear in the body of its clause. Names of several words
/// are labels chosen by the frontend and are not searched.
fn problems(inventory: &str, text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let heads = headings(&lines);
    let mut missing = BTreeSet::new();
    let mut absent = BTreeSet::new();
    for l in inventory.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = l.split('\t').collect();
        let (Some(name), Some(clause)) = (
            f.first(),
            f.get(3).and_then(|r| r.strip_prefix("1800-2023 ")),
        ) else {
            continue;
        };
        match body(&lines, &heads, clause) {
            None => {
                missing.insert(format!("clause {clause} is not a heading of the text"));
            }
            Some(b) if !name.contains(' ') && !b.contains(name) => {
                absent.insert(format!("`{name}` is not in the body of clause {clause}"));
            }
            Some(_) => {}
        }
    }
    missing.into_iter().chain(absent).collect()
}

/// The clause number of a heading line: two to four spaces, the number, a space, and a title
/// that does not end in a full stop (a wrapped line of prose does).
fn heading(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    let indent = line.len() - rest.len();
    if !(2..=4).contains(&indent) || rest.trim_end().ends_with('.') {
        return None;
    }
    let (number, _) = rest.split_once(' ')?;
    let first = number.chars().next()?;
    let ok = (first.is_ascii_digit() || ('A'..='H').contains(&first))
        && number
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c.is_ascii_uppercase());
    ok.then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text with a heading and a body for every clause of the inventory except those in
    /// `skip`; the body holds the names of the clause.
    fn text_without(skip: &[&str]) -> String {
        let mut text = String::from("front matter\n          11.4.5   a table of contents line\n");
        let mut by_clause = std::collections::BTreeMap::<&str, Vec<&str>>::new();
        for l in craft_frontend::INVENTORY
            .lines()
            .filter(|l| !l.starts_with('#'))
        {
            let f: Vec<&str> = l.split('\t').collect();
            if let Some(c) = f.get(3).and_then(|r| r.strip_prefix("1800-2023 ")) {
                by_clause.entry(c).or_default().push(f[0]);
            }
        }
        for (c, names) in by_clause {
            if !skip.contains(&c) {
                let _ = writeln!(text, "\n   {c} Some title\n\n   {}", names.join(" "));
            }
        }
        text
    }

    #[test]
    fn cite_check_finds_missing() {
        assert_eq!(
            problems(craft_frontend::INVENTORY, &text_without(&["11.4.5"])),
            ["clause 11.4.5 is not a heading of the text"]
        );
        assert_eq!(
            problems(craft_frontend::INVENTORY, &text_without(&[])),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_clause_must_be_a_whole_heading_number() {
        let inv = "x\tc\t1800-2023\t1800-2023 11.4\t\n";
        let missing = ["clause 11.4 is not a heading of the text"];
        assert_eq!(problems(inv, "\n   11.4.5 Equality\n"), missing);
        assert_eq!(
            problems(inv, "\n   11.4 Operator descriptions\n\n   x\n"),
            Vec::<String>::new()
        );
        assert_eq!(problems(inv, "\n      11.4 too far indented\n"), missing);
    }

    #[test]
    fn wrapped_prose_is_not_a_heading() {
        let inv = "x\tc\t1800-2023\t1800-2023 28.10\t\n";
        let prose = "text that wraps\n   28.10 for more details.\n";
        assert_eq!(
            problems(inv, prose),
            ["clause 28.10 is not a heading of the text"]
        );
        assert_eq!(
            problems(
                inv,
                &format!("{prose}\n   28.10 pullup and pulldown sources\n\n   x\n")
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_name_must_be_in_the_clause_body() {
        let inv = "$onehot\tsystem\t1800-2023\t1800-2023 20.9\t\n";
        let text =
            "\n   20.9 Bit vector\n\n   $countones only\n\n   20.10 Severity\n\n   $onehot\n";
        assert_eq!(
            problems(inv, text),
            ["`$onehot` is not in the body of clause 20.9"]
        );
        let ok = "\n   20.9 Bit vector\n\n   $onehot and more\n";
        assert_eq!(problems(inv, ok), Vec::<String>::new());
        let split = "\n   20.9 Bit vector\n\n   $one_\n   hot\n";
        let inv2 = "$one_hot\tsystem\t1800-2023\t1800-2023 20.9\t\n";
        assert_eq!(problems(inv2, split), Vec::<String>::new());
    }

    #[test]
    fn kinds_inc_is_current() {
        let root = crate::xtask_dir().join("..");
        let tsv = std::fs::read_to_string(root.join(WORKER_DIR).join("kinds.tsv")).unwrap();
        let inc = std::fs::read_to_string(root.join(WORKER_DIR).join("src/kinds.inc")).unwrap();
        assert_eq!(
            kinds_inc(&tsv).unwrap(),
            inc,
            "run `cargo xtask frontend kinds`"
        );
    }

    #[test]
    fn kinds_inc_escapes_and_rejects_bad_rows() {
        let tsv = "enum\tkind\tcontext\tname\tschema\nE\tK\tc\ta\"b\\c\tyes\n";
        assert_eq!(
            kinds_inc(tsv).unwrap().lines().nth(1).unwrap(),
            "{\"E\", \"K\", \"c\", \"a\\\"b\\\\c\", true},"
        );
        assert!(kinds_inc("enum\tkind\tcontext\tname\tschema\nE\tK\tc\n").is_err());
        assert!(kinds_inc("enum\tkind\tcontext\tname\tschema\nE\tK\tc\tn\tmaybe\n").is_err());
        assert!(kinds_inc("E\tK\tc\tn\tyes\n").is_err());
    }

    #[test]
    fn first_difference_names_the_offset() {
        assert_eq!(first_difference(b"abc", b"abc"), None);
        assert_eq!(first_difference(b"abc", b"abd"), Some(2));
        assert_eq!(first_difference(b"ab", b"abc"), Some(2));
    }
}
