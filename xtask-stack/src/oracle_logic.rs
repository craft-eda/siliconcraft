//! `oracle logic`: our logic passes against ABC and mockturtle on the same AIGs.
//!
//! A differential check beside `oracle bookshelf`, run by hand in `nix develop .#ref`. It is not a
//! benchmark and not a record: it prints a table, writes JSON under `target/oracle/logic/` and
//! stores nothing in the repository. A quality claim of a change comes from `bench corpus pnr`
//! rows only.
//!
//! For one pass and each input (`bench/reference/logic/inputs.toml`) it runs the pass of each tool
//! on the AIG, reads the answer back with `craft_aiger` and gives one row: AND count and levels
//! (counted by us on the file, so every tool is counted the same way), the mapped delay and area of
//! ABC's own mapper and timer (the same script for every row, so rows compare), and whether the
//! answer is equal to the input. Equality is decided twice, by the SAT sweep of `sc-check` and by
//! ABC `&cec`; a difference found by either, or two checkers that disagree, fails the run, and so
//! does an answer that `&cec` does not prove. An output that the sweep leaves open within its
//! budget is counted and printed, and does not fail the run while `&cec` proves it.
//!
//! The passes: `balance` and `sop-balance` (ABC and mockturtle) and `recipe` (ABC alone: `strash`
//! and the stages of the first pass of the stage `logic_opt`, to read the loss of depth stage by
//! stage). The rows are the input as read and each external tool; no pass of ours is a row. The
//! inputs are AIG files; the critical regions of a flow run are not inputs yet (#1437). The
//! passes `choices`, `delay-map`, `adders` and `mig-depth` are refused.
//!
//! Every tool is a process (never linked): `abc` of `nix/abc.nix` (`SC_ABC`, berkeley-abc) and the
//! driver built from the pinned mockturtle (`SC_MOCKTURTLE`, `nix/mockturtle-driver`). Seeds and
//! options are fixed, so the same commit gives the same rows. The tests use a fake backend.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use craft_aiger::{Aig, SymKind};
use craft_bit::BitIr;
use craft_bit::aiger::aig_to_module;
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};
use sc_check::{CheckOpts, MEMBER_TRIES, OutStatus, check_comb, comb_cut, id_key, pair};
use serde::{Deserialize, Serialize};

/// The input list, relative to the workspace root.
const INPUTS: &str = "bench/reference/logic/inputs.toml";

/// Where the rows are written, relative to the workspace root.
const OUT_DIR: &str = "target/oracle/logic";

/// The conflict budget of each SAT call of the sweep: `sat.inproc_conflicts`, the measured
/// default (design page `design/platform/sat-solving`). An open call is reported, never retried with more.
const SWEEP_CONFLICTS: u64 = 1000;

/// The conflicts that ABC `&fraig` may spend on one node pair in the `recipe` pass, as the sweep
/// script of the stage `logic_opt` is called with them.
const FRAIG_CONFLICTS: u64 = 3000;

/// The seed of the patterns of the sweep.
const SEED: u64 = 11;

/// The passes that run.
const PASSES: [&str; 3] = ["balance", "sop-balance", "recipe"];

/// The passes that are refused: no tool pair runs them.
const REFUSED: [&str; 4] = ["choices", "delay-map", "adders", "mig-depth"];

/// Who made a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Tool {
    /// The input as read, before any pass.
    Input,
    Abc,
    Mockturtle,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Input => "input",
            Tool::Abc => "abc",
            Tool::Mockturtle => "mockturtle",
        }
    }
}

/// The verdict of one checker on one answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Proved {
    Equal,
    /// The outputs that differ, by name.
    Different(String),
    /// The number of outputs left open.
    Open(u32),
}

impl Proved {
    fn word(&self) -> String {
        match self {
            Proved::Equal => "equal".to_owned(),
            Proved::Different(w) => format!("DIFFERENT ({w})"),
            Proved::Open(n) => format!("open ({n})"),
        }
    }
}

/// The mapped delay and area of one AIG.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Mapped {
    pub delay_ps: f64,
    pub area_um2: f64,
}

/// One row of the table.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub input: String,
    pub pass: String,
    pub tool: Tool,
    pub ands: u32,
    pub levels: u32,
    pub mapped: Option<Mapped>,
    /// By the SAT sweep of `sc-check`.
    pub sc_check: Proved,
    /// By ABC `&cec`.
    pub cec: Proved,
}

impl Row {
    /// Whether the row fails the run: a difference by either checker, or an answer `&cec` does
    /// not prove. The input row proves itself.
    fn failed(&self) -> bool {
        matches!(self.sc_check, Proved::Different(_)) || self.cec != Proved::Equal
    }
}

/// One stage of a pass: a label (empty for a pass of one stage) and the file it wrote.
pub struct Stage {
    pub label: String,
    pub file: PathBuf,
}

/// What a tool did for one pass.
pub struct PassRun {
    pub stages: Vec<Stage>,
    /// The line of JSON the tool printed about its answer, for a tool that prints one.
    pub reported: Option<String>,
}

/// The processes the oracle runs. The real one starts ABC and the mockturtle driver; the tests
/// use a fake.
pub trait Backend {
    /// Runs `pass` of `tool` on `input`, writing the answer files under `work` with names that
    /// start with `tag`.
    fn pass(&self, tool: Tool, pass: &str, input: &Path, work: &Path, tag: &str)
    -> Result<PassRun>;
    /// ABC `&cec` of two AIGER files.
    fn cec(&self, a: &Path, b: &Path) -> Result<Proved>;
    /// The mapped delay and area of an AIGER file, when a library is known.
    fn map(&self, aig: &Path) -> Result<Option<Mapped>>;
}

/// One input of the list.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputSpec {
    name: String,
    /// A path relative to the workspace root, or to the folder that `env` names.
    file: String,
    env: Option<String>,
    /// Where it comes from (and, for a made input, the command that made it).
    #[allow(dead_code, reason = "recorded in the list for the reader of the file")]
    source: String,
    #[allow(dead_code, reason = "recorded in the list for the reader of the file")]
    licence: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputList {
    input: Vec<InputSpec>,
}

/// An input with its resolved file.
#[derive(Debug, PartialEq, Eq)]
pub struct Input {
    pub name: String,
    pub file: PathBuf,
}

/// Reads the input list; `env` resolves a variable name to its value.
pub fn parse_inputs(
    text: &str,
    root: &Path,
    env: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<Vec<Input>> {
    let list: InputList = toml::from_str(text).context("the input list")?;
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for s in list.input {
        if !seen.insert(s.name.clone()) {
            bail!("input `{}` is listed twice", s.name);
        }
        let base = match &s.env {
            Some(var) => env(var).with_context(|| {
                format!(
                    "input `{}` needs {var}, which is not set (run inside `nix develop .#ref`)",
                    s.name
                )
            })?,
            None => root.to_path_buf(),
        };
        out.push(Input {
            name: s.name,
            file: base.join(s.file),
        });
    }
    Ok(out)
}

/// What the mockturtle driver reports: the pass, the ANDs and the levels. The line comes from a
/// process, so every field is checked and nothing panics on a bad one.
pub fn parse_driver_line(line: &str, pass: &str) -> Result<(u32, u32)> {
    let v: serde_json::Value = serde_json::from_str(line.trim())
        .with_context(|| format!("the driver line `{}` is not JSON", line.trim()))?;
    let obj = v
        .as_object()
        .with_context(|| format!("the driver line `{}` is not an object", line.trim()))?;
    let field = |name: &str| {
        obj.get(name)
            .with_context(|| format!("the driver line is missing the field `{name}`"))
    };
    let got = field("pass")?
        .as_str()
        .context("the driver field `pass` is not a string")?;
    if got != pass {
        bail!("the driver ran pass `{got}`, not `{pass}`");
    }
    let num = |name: &str| -> Result<u32> {
        field(name)?
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .with_context(|| format!("the driver field `{name}` is not a count that fits u32"))
    };
    Ok((num("ands")?, num("levels")?))
}

/// The verdict of `abc &cec` from its text: the line `Networks are <verdict>.`, read without
/// regard to case (`equivalent`, `NOT equivalent`, `undecided (resource limits is reached)`).
/// Any other text is an error.
pub fn parse_cec(text: &str, outputs: u32) -> Result<Proved> {
    for line in text.lines() {
        let l = line.trim();
        let lower = l.to_ascii_lowercase();
        let Some(verdict) = lower.strip_prefix("networks are ") else {
            continue;
        };
        if verdict.starts_with("not equivalent") {
            return Ok(Proved::Different(format!("ABC: {l}")));
        }
        if verdict.starts_with("undecided") {
            return Ok(Proved::Open(outputs));
        }
        if verdict.starts_with("equivalent") {
            return Ok(Proved::Equal);
        }
    }
    bail!("cannot read the verdict of `&cec` from: {}", text.trim())
}

/// The number after `key` (`Area =`) in the text of `stime`.
fn number_after(text: &str, key: &str) -> Option<f64> {
    let rest = text.split(key).nth(1)?.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e'))
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// The delay (ps) and area of the `stime` line.
pub fn parse_stime(text: &str) -> Result<Mapped> {
    let area = number_after(text, "Area =");
    let delay = number_after(text, "Delay =");
    match (area, delay) {
        (Some(a), Some(d)) => Ok(Mapped {
            delay_ps: d,
            area_um2: a,
        }),
        _ => bail!("cannot read area and delay from `stime`: {}", text.trim()),
    }
}

fn read_aig(path: &Path) -> Result<Aig> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    craft_aiger::read(&bytes, &path.display().to_string()).map_err(|ds| {
        anyhow::anyhow!(
            "{}: {}",
            path.display(),
            ds.first().map_or("unreadable", |d| d.message.as_str())
        )
    })
}

/// The names of the outputs of `aig`: its symbols, else `o<position>`.
fn output_names(aig: &Aig) -> Vec<String> {
    (0..aig.outputs.len())
        .map(|k| {
            aig.symbols
                .iter()
                .find(|s| s.kind == SymKind::Output && s.pos as usize == k)
                .map_or_else(|| format!("o{k}"), |s| s.name.clone())
        })
        .collect()
}

fn module_of(aig: &Aig) -> Result<(BitIr, craft_bit::BModuleId)> {
    // Ports are named by position, so two files with different or no symbols pair up.
    let mut bare = aig.clone();
    bare.symbols.clear();
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&bare, &mut ir, "m").map_err(|d| anyhow::anyhow!(d.message))?;
    Ok((ir, m))
}

/// The SAT sweep of `sc-check` on two AIGs, outputs paired by position.
pub fn prove_sc(reference: &Aig, answer: &Aig) -> Result<Proved> {
    if reference.inputs.len() != answer.inputs.len()
        || reference.outputs.len() != answer.outputs.len()
    {
        return Ok(Proved::Different(format!(
            "interface: {} inputs and {} outputs against {} and {}",
            reference.inputs.len(),
            reference.outputs.len(),
            answer.inputs.len(),
            answer.outputs.len()
        )));
    }
    let names = output_names(reference);
    let (a, am) = module_of(reference)?;
    let (b, bm) = module_of(answer)?;
    let (ka, kb) = (id_key(&a), id_key(&b));
    let pairs = pair(&comb_cut(&a, am), &comb_cut(&b, bm), &ka, &kb)
        .map_err(|d| anyhow::anyhow!(d.message))?;
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(SWEEP_CONFLICTS),
        escalation: 0,
        members: MEMBER_TRIES,
        local: true,
        seed: SEED,
    };
    let mut solver = BatSolver::new();
    let report = check_comb(
        (&a, am),
        (&b, bm),
        &pairs,
        &opts,
        &mut solver,
        &Job::default(),
    )
    .map_err(|d| anyhow::anyhow!(d.message))?;
    let mut different = Vec::new();
    let mut open = 0u32;
    for (point, status) in &report.outputs {
        match status {
            OutStatus::Equal => {}
            OutStatus::Undecided => open += 1,
            OutStatus::Differs(_) => {
                let label = match point {
                    sc_check::CutPoint::Port { name, bit: _ } => {
                        let n = a.str(*name);
                        n.strip_prefix('o')
                            .and_then(|k| k.parse::<usize>().ok())
                            .and_then(|k| names.get(k))
                            .map_or_else(|| n.to_owned(), Clone::clone)
                    }
                    other => format!("{other:?}"),
                };
                different.push(label);
            }
        }
    }
    Ok(if !different.is_empty() {
        Proved::Different(format!("output {}", different.join(", ")))
    } else if open > 0 {
        Proved::Open(open)
    } else {
        Proved::Equal
    })
}

/// The two checkers must not contradict each other: one proving equal what the other proves
/// different is a fault of the harness or of a checker, and an error.
pub fn agree(sc: &Proved, cec: &Proved) -> Result<()> {
    match (sc, cec) {
        (Proved::Equal, Proved::Different(_)) | (Proved::Different(_), Proved::Equal) => {
            bail!(
                "the checkers disagree: sc-check says {}, &cec says {}",
                sc.word(),
                cec.word()
            )
        }
        _ => Ok(()),
    }
}

fn row_of(
    be: &dyn Backend,
    input: &Input,
    reference: &Aig,
    pass: &str,
    tool: Tool,
    label: &str,
    file: &Path,
) -> Result<Row> {
    let aig = read_aig(file)?;
    let sc_check = prove_sc(reference, &aig)?;
    let cec = if tool == Tool::Input {
        Proved::Equal
    } else {
        be.cec(&input.file, file)?
    };
    agree(&sc_check, &cec).with_context(|| format!("{} {pass} {}", input.name, tool.name()))?;
    Ok(Row {
        input: input.name.clone(),
        pass: if label.is_empty() {
            pass.to_owned()
        } else {
            format!("{pass}/{label}")
        },
        tool,
        ands: u32::try_from(aig.ands.len()).unwrap_or(u32::MAX),
        levels: aig.levels(),
        mapped: be.map(file)?,
        sc_check,
        cec,
    })
}

/// The tools that run a pass.
fn tools_of(pass: &str) -> &'static [Tool] {
    if pass == "recipe" {
        &[Tool::Abc]
    } else {
        &[Tool::Abc, Tool::Mockturtle]
    }
}

/// The rows of one input and pass: the input, then each tool.
pub fn rows(be: &dyn Backend, input: &Input, pass: &str, work: &Path) -> Result<Vec<Row>> {
    let reference = read_aig(&input.file)?;
    let mut out = vec![row_of(
        be,
        input,
        &reference,
        "input",
        Tool::Input,
        "",
        &input.file,
    )?];
    for &tool in tools_of(pass) {
        let tag = format!("{}-{}-{pass}", input.name, tool.name());
        // A fresh folder for each run, so no file of an earlier run can stand for an answer.
        let dir = work.join(&tag);
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("cannot remove {}", dir.display()))?;
        }
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
        let run = be
            .pass(tool, pass, &input.file, &dir, &tag)
            .with_context(|| format!("{} {pass} {}", input.name, tool.name()))?;
        for st in &run.stages {
            if !st.file.is_file() {
                bail!(
                    "{} {pass} {}: the tool wrote no {}",
                    input.name,
                    tool.name(),
                    st.file.display()
                );
            }
        }
        let reported = match (&run.reported, tool) {
            (Some(line), _) => Some(parse_driver_line(line, pass)?),
            (None, Tool::Mockturtle) => bail!("the mockturtle driver printed no line"),
            (None, _) => None,
        };
        for st in &run.stages {
            let row = row_of(be, input, &reference, pass, tool, &st.label, &st.file)?;
            if let Some((ands, levels)) = reported
                && (ands != row.ands || levels != row.levels)
            {
                bail!(
                    "{} {pass} {}: the tool reports {ands} ANDs and {levels} levels, we count {} and {} on its file",
                    input.name,
                    tool.name(),
                    row.ands,
                    row.levels
                );
            }
            out.push(row);
        }
    }
    Ok(out)
}

/// The note about the rows that the sweep of `sc-check` left open (and `&cec` proved), if any.
pub fn open_note(rows: &[Row]) -> Option<String> {
    let open = rows
        .iter()
        .filter(|r| matches!(r.sc_check, Proved::Open(_)))
        .count();
    (open > 0).then(|| {
        format!(
            "note: {open} rows left open by the sweep of sc-check within {SWEEP_CONFLICTS} conflicts; &cec proved them"
        )
    })
}

/// The table, one line per row.
pub fn table(rows: &[Row]) -> String {
    let mut s = format!(
        "{:<12} {:<22} {:<11} {:>8} {:>6} {:>10} {:>10}  {:<12} {}\n",
        "input", "pass", "tool", "ands", "levels", "delay_ps", "area_um2", "sc-check", "cec"
    );
    for r in rows {
        let (d, a) = r.mapped.map_or_else(
            || ("-".to_owned(), "-".to_owned()),
            |m| (format!("{:.1}", m.delay_ps), format!("{:.1}", m.area_um2)),
        );
        let _ = writeln!(
            s,
            "{:<12} {:<22} {:<11} {:>8} {:>6} {:>10} {:>10}  {:<12} {}",
            r.input,
            r.pass,
            r.tool.name(),
            r.ands,
            r.levels,
            d,
            a,
            r.sc_check.word(),
            r.cec.word()
        );
    }
    s
}

/// The real processes.
struct Real {
    abc: PathBuf,
    mockturtle: PathBuf,
    lib: Option<PathBuf>,
}

/// The first line of ABC's text that says a command failed. ABC exits with 0 when a command
/// fails, so the text is what tells.
fn abc_failure(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|l| {
        let low = l.to_ascii_lowercase();
        low.contains("** cmd error") || low.starts_with("error:")
    })
}

fn run_abc(abc: &Path, script: &str) -> Result<String> {
    let out = Command::new(abc)
        .arg("-c")
        .arg(script)
        .output()
        .with_context(|| format!("cannot start {}", abc.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!(
            "abc `{script}` failed with {}: {}",
            out.status,
            text.lines().last().unwrap_or("")
        );
    }
    if let Some(l) = abc_failure(&text) {
        bail!("abc `{script}` failed: {l}");
    }
    Ok(text)
}

/// The ABC script of the `recipe` pass: `strash`, the current script of the first pass of
/// the stage `logic_opt`, then its sweep script, with a file written after each of its stages
/// (`files[0]` after `strash`, then one per stage: the current script, `&fraig`, `&dc2`).
fn recipe_script(input: &Path, files: &[PathBuf; 4]) -> String {
    let w = |f: &PathBuf| format!("write_aiger {}", f.display());
    let mut parts = vec![
        format!("read {}", input.display()),
        "strash".to_owned(),
        w(&files[0]),
        craft_logic::recipe::RECIPE_A.to_owned(),
        w(&files[1]),
    ];
    let mut next = 2;
    for seg in craft_logic::recipe::sat_sweep(FRAIG_CONFLICTS).split("; ") {
        parts.push(seg.to_owned());
        if (seg.starts_with("&fraig") || seg.starts_with("&dc2")) && next < files.len() {
            parts.extend(["&put".to_owned(), w(&files[next]), "&get -n".to_owned()]);
            next += 1;
        }
    }
    parts.join("; ")
}

impl Backend for Real {
    fn pass(
        &self,
        tool: Tool,
        pass: &str,
        input: &Path,
        work: &Path,
        tag: &str,
    ) -> Result<PassRun> {
        let file = |i: usize| work.join(format!("{tag}.{i}.aig"));
        let inp = input.display();
        match tool {
            Tool::Input => bail!("the input is not a tool"),
            Tool::Abc => {
                let (script, labels): (String, &[&str]) = match pass {
                    "balance" => (
                        format!(
                            "read {inp}; strash; balance; write_aiger {}",
                            file(0).display()
                        ),
                        &[""],
                    ),
                    "sop-balance" => (
                        format!(
                            "read {inp}; strash; if -g -K 6 -C 8; strash; write_aiger {}",
                            file(0).display()
                        ),
                        &[""],
                    ),
                    "recipe" => (
                        recipe_script(input, &[file(0), file(1), file(2), file(3)]),
                        &["strash", "current-script", "fraig", "dc2"],
                    ),
                    other => bail!("pass `{other}` has no ABC script"),
                };
                run_abc(&self.abc, &script)?;
                Ok(PassRun {
                    stages: labels
                        .iter()
                        .enumerate()
                        .map(|(i, l)| Stage {
                            label: (*l).to_owned(),
                            file: file(i),
                        })
                        .collect(),
                    reported: None,
                })
            }
            Tool::Mockturtle => {
                let out = Command::new(&self.mockturtle)
                    .arg(pass)
                    .arg(input)
                    .arg(file(0))
                    .output()
                    .with_context(|| format!("cannot start {}", self.mockturtle.display()))?;
                if !out.status.success() {
                    bail!(
                        "the mockturtle driver failed with {}: {}",
                        out.status,
                        String::from_utf8_lossy(&out.stderr).trim()
                    );
                }
                Ok(PassRun {
                    stages: vec![Stage {
                        label: String::new(),
                        file: file(0),
                    }],
                    reported: Some(String::from_utf8_lossy(&out.stdout).into_owned()),
                })
            }
        }
    }

    fn cec(&self, a: &Path, b: &Path) -> Result<Proved> {
        let outputs = u32::try_from(read_aig(a)?.outputs.len()).unwrap_or(u32::MAX);
        let text = run_abc(
            &self.abc,
            &format!("read {}; &get -n; &cec {}", a.display(), b.display()),
        )?;
        parse_cec(&text, outputs)
    }

    fn map(&self, aig: &Path) -> Result<Option<Mapped>> {
        let Some(lib) = &self.lib else {
            return Ok(None);
        };
        let text = run_abc(
            &self.abc,
            &format!(
                "read_lib {}; read {}; strash; map; topo; buffer -c; upsize -c; dnsize -c; stime",
                lib.display(),
                aig.display()
            ),
        )?;
        parse_stime(&text).map(Some)
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

/// `cargo xtask oracle logic`.
pub fn run(root: &Path, pass: &str, wanted: &[String]) -> Result<()> {
    if REFUSED.contains(&pass) {
        bail!("pass `{pass}` is not run by this command");
    }
    if !PASSES.contains(&pass) {
        bail!(
            "unknown pass `{pass}`; run: {}; refused: {}",
            PASSES.join(", "),
            REFUSED.join(", ")
        );
    }
    let text = std::fs::read_to_string(root.join(INPUTS)).with_context(|| INPUTS.to_owned())?;
    let all = parse_inputs(&text, root, &env_path)?;
    for w in wanted {
        if !all.iter().any(|i| &i.name == w) {
            bail!(
                "unknown input `{w}`; listed: {}",
                all.iter()
                    .map(|i| i.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    let inputs: Vec<&Input> = all
        .iter()
        .filter(|i| wanted.is_empty() || wanted.contains(&i.name))
        .collect();
    let abc = env_path("SC_ABC").context("SC_ABC is not set (run inside `nix develop .#ref`)")?;
    let mockturtle = env_path("SC_MOCKTURTLE")
        .context("SC_MOCKTURTLE is not set (run inside `nix develop .#ref`)")?
        .join("bin/mockturtle-driver");
    let lib = env_path("SC_SKY130_HD").map(|d| d.join("sky130_fd_sc_hd__tt_025C_1v80.lib"));
    let be = Real {
        abc: abc.join("bin/abc"),
        mockturtle,
        lib,
    };
    let work = root.join(OUT_DIR);
    std::fs::create_dir_all(&work).with_context(|| format!("cannot create {}", work.display()))?;
    let mut all_rows = Vec::new();
    for input in inputs {
        all_rows.extend(rows(&be, input, pass, &work)?);
    }
    print!("{}", table(&all_rows));
    let json = serde_json::to_string_pretty(&all_rows)?;
    let out = work.join(format!("{pass}.json"));
    std::fs::write(&out, json).with_context(|| format!("cannot write {}", out.display()))?;
    println!("rows written to {}", out.display());
    let bad: Vec<String> = all_rows
        .iter()
        .filter(|r| r.failed())
        .map(|r| format!("{} {} {}", r.input, r.pass, r.tool.name()))
        .collect();
    if !bad.is_empty() {
        bail!("not proved equal to the input: {}", bad.join("; "));
    }
    if let Some(n) = open_note(&all_rows) {
        println!("{n}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_aiger::{AigAnd, Format, Symbol};
    use std::cell::RefCell;

    /// The workspace root, from the run time value of `CARGO_MANIFEST_DIR` (a test binary may be
    /// cloned to another worktree).
    fn repo_root() -> PathBuf {
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..")
    }

    /// The AIG of figure 3.2.1 of Mishchenko et al. 2011: ab + c(d + ef), 6 inputs, 4 levels.
    fn figure_3_2_1() -> Aig {
        // variables: a..f = 1..6, then ANDs 7..
        let and = |lhs, rhs0, rhs1| AigAnd { lhs, rhs0, rhs1 };
        Aig {
            max_var: 11,
            inputs: vec![2, 4, 6, 8, 10, 12],
            outputs: vec![23],
            ands: vec![
                and(14, 10, 12), // 7 = e f
                and(16, 9, 15),  // 8 = !d & !(ef)
                and(18, 6, 17),  // 9 = c & (d + ef)
                and(20, 2, 4),   // 10 = a b
                and(22, 21, 19), // 11 = !(ab) & !(c(d+ef))
            ],
            symbols: vec![Symbol {
                kind: SymKind::Output,
                pos: 0,
                name: "f".to_owned(),
            }],
            ..Aig::default()
        }
    }

    /// A circuit of two outputs, `sum[0]` and `sum[1]`, over two inputs.
    fn two_outputs() -> Aig {
        Aig {
            max_var: 3,
            inputs: vec![2, 4],
            outputs: vec![6, 7],
            ands: vec![AigAnd {
                lhs: 6,
                rhs0: 2,
                rhs1: 4,
            }],
            symbols: vec![
                Symbol {
                    kind: SymKind::Output,
                    pos: 0,
                    name: "sum[0]".to_owned(),
                },
                Symbol {
                    kind: SymKind::Output,
                    pos: 1,
                    name: "sum[1]".to_owned(),
                },
            ],
            ..Aig::default()
        }
    }

    fn write(dir: &Path, name: &str, aig: &Aig) -> PathBuf {
        let p = dir.join(name);
        // ASCII: the hand-built AIGs are not in binary order
        std::fs::write(&p, craft_aiger::write(aig, Format::Ascii).unwrap()).unwrap();
        p
    }

    /// A backend whose tool answers with a given AIG and a given report line.
    struct Fake {
        answer: Aig,
        line: Option<String>,
        cec: Proved,
        calls: RefCell<Vec<String>>,
    }

    impl Backend for Fake {
        fn pass(
            &self,
            tool: Tool,
            pass: &str,
            _: &Path,
            work: &Path,
            tag: &str,
        ) -> Result<PassRun> {
            self.calls
                .borrow_mut()
                .push(format!("{}:{pass}", tool.name()));
            let file = write(work, &format!("{tag}.0.aig"), &self.answer);
            Ok(PassRun {
                stages: vec![Stage {
                    label: String::new(),
                    file,
                }],
                reported: self.line.clone(),
            })
        }
        fn cec(&self, _: &Path, _: &Path) -> Result<Proved> {
            Ok(self.cec.clone())
        }
        fn map(&self, _: &Path) -> Result<Option<Mapped>> {
            Ok(None)
        }
    }

    fn fake(answer: Aig, line: Option<&str>) -> Fake {
        Fake {
            answer,
            line: line.map(str::to_owned),
            cec: Proved::Equal,
            calls: RefCell::new(Vec::new()),
        }
    }

    #[test]
    fn a_driver_row_with_a_missing_field_is_an_error_naming_the_field() {
        let e = parse_driver_line(r#"{"pass":"balance","ands":5}"#, "balance").unwrap_err();
        assert!(e.to_string().contains("`levels`"), "{e}");
        let e = parse_driver_line(r#"{"pass":"balance","levels":5}"#, "balance").unwrap_err();
        assert!(e.to_string().contains("`ands`"), "{e}");
        let e = parse_driver_line(r#"{"ands":1,"levels":5}"#, "balance").unwrap_err();
        assert!(e.to_string().contains("`pass`"), "{e}");
    }

    #[test]
    fn a_driver_line_that_is_hostile_is_an_error_and_never_a_panic() {
        for bad in [
            "",
            "not json",
            "[1,2]",
            "null",
            r#"{"pass":1,"ands":1,"levels":1}"#,
            r#"{"pass":"balance","ands":-1,"levels":1}"#,
            r#"{"pass":"balance","ands":4294967296,"levels":1}"#,
            r#"{"pass":"balance","ands":"7","levels":1}"#,
            r#"{"pass":"balance","ands":1.5,"levels":1}"#,
            r#"{"pass":"other","ands":1,"levels":1}"#,
        ] {
            assert!(parse_driver_line(bad, "balance").is_err(), "{bad}");
        }
        assert_eq!(
            parse_driver_line(r#"{"pass":"balance","ands":7,"levels":3}"#, "balance").unwrap(),
            (7, 3)
        );
    }

    #[test]
    fn an_output_that_differs_is_reported_as_different_with_the_output_name() {
        let dir = tempfile::tempdir().unwrap();
        let reference = two_outputs();
        let mut flipped = reference.clone();
        flipped.outputs[1] ^= 1;
        let input = Input {
            name: "t".to_owned(),
            file: write(dir.path(), "in.aig", &reference),
        };
        let be = fake(flipped, None);
        let be = Fake {
            cec: Proved::Different("ABC: NOT EQUIVALENT".to_owned()),
            ..be
        };
        let r = rows(&be, &input, "recipe", dir.path()).unwrap();
        let bad = r.iter().find(|r| r.tool == Tool::Abc).unwrap();
        assert!(bad.failed());
        match &bad.sc_check {
            Proved::Different(w) => assert!(w.contains("sum[1]") && !w.contains("sum[0]"), "{w}"),
            other => panic!("{other:?}"),
        }
        assert!(!r[0].failed(), "the input row proves itself");
    }

    fn row_with(sc_check: Proved, cec: Proved) -> Row {
        Row {
            input: "t".to_owned(),
            pass: "balance".to_owned(),
            tool: Tool::Abc,
            ands: 1,
            levels: 1,
            mapped: None,
            sc_check,
            cec,
        }
    }

    #[test]
    fn an_undecided_cec_fails_the_run() {
        assert!(row_with(Proved::Equal, Proved::Open(3)).failed());
        assert!(row_with(Proved::Open(1), Proved::Open(3)).failed());
        assert!(row_with(Proved::Different("o0".to_owned()), Proved::Equal).failed());
    }

    #[test]
    fn a_sweep_left_open_with_cec_equal_passes_with_a_note() {
        let r = row_with(Proved::Open(2), Proved::Equal);
        assert!(!r.failed());
        let note = open_note(&[r]).unwrap();
        assert!(
            note.contains("1 rows left open") && note.contains("1000 conflicts"),
            "{note}"
        );
        assert_eq!(open_note(&[row_with(Proved::Equal, Proved::Equal)]), None);
    }

    #[test]
    fn a_stage_that_the_tool_did_not_write_fails_and_an_old_file_is_not_served() {
        /// Writes the first stage and lists a second that it never wrote.
        struct Short(Aig);
        impl Backend for Short {
            fn pass(&self, _: Tool, _: &str, _: &Path, work: &Path, tag: &str) -> Result<PassRun> {
                let first = write(work, &format!("{tag}.0.aig"), &self.0);
                Ok(PassRun {
                    stages: vec![
                        Stage {
                            label: "a".to_owned(),
                            file: first,
                        },
                        Stage {
                            label: "b".to_owned(),
                            file: work.join(format!("{tag}.1.aig")),
                        },
                    ],
                    reported: None,
                })
            }
            fn cec(&self, _: &Path, _: &Path) -> Result<Proved> {
                Ok(Proved::Equal)
            }
            fn map(&self, _: &Path) -> Result<Option<Mapped>> {
                Ok(None)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let aig = figure_3_2_1();
        let input = Input {
            name: "fig".to_owned(),
            file: write(dir.path(), "in.aig", &aig),
        };
        // an old file of the second stage, left by an earlier run
        let old = dir.path().join("fig-abc-recipe");
        std::fs::create_dir_all(&old).unwrap();
        write(&old, "fig-abc-recipe.1.aig", &aig);
        let e = rows(&Short(aig), &input, "recipe", dir.path()).unwrap_err();
        assert!(
            e.to_string().contains("wrote no") && e.to_string().contains(".1.aig"),
            "{e:#}"
        );
    }

    #[test]
    fn abc_text_that_reports_a_failed_command_is_a_failure() {
        assert!(abc_failure("ABC: ** cmd error: aborting 'source'").is_some());
        assert!(abc_failure("Error: Cannot open file \"x.aig\".").is_some());
        assert!(abc_failure("some line\n  error: indented").is_some());
        assert!(abc_failure("The network has no error in it").is_none());
        assert!(abc_failure("x.aig: i/o = 2 lat = 0 and = 5 lev = 3").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn an_abc_that_exits_zero_after_an_error_is_a_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("abc");
        std::fs::write(
            &fake,
            "#!/bin/sh\necho 'Error: Cannot read file.'\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = run_abc(&fake, "read x.aig").unwrap_err();
        assert!(e.to_string().contains("Cannot read file"), "{e}");
    }

    #[test]
    fn the_recipe_script_follows_the_first_pass_and_writes_each_stage() {
        let files = [0, 1, 2, 3].map(|i| PathBuf::from(format!("/w/s{i}.aig")));
        let script = recipe_script(Path::new("/w/in.aig"), &files);
        assert!(script.contains(craft_logic::recipe::RECIPE_A), "{script}");
        assert!(script.contains("&fraig -x -C 3000"), "{script}");
        // each file is written once, in stage order
        let at = |f: &str| script.find(&format!("write_aiger {f}")).unwrap();
        assert!(at("/w/s0.aig") < at("/w/s1.aig"));
        assert!(at("/w/s1.aig") < at("/w/s2.aig"));
        assert!(at("/w/s2.aig") < at("/w/s3.aig"));
        assert!(script.find("&fraig").unwrap() < at("/w/s2.aig"));
        assert!(script.find("&dc2").unwrap() < at("/w/s3.aig"));
        assert!(at("/w/s2.aig") < script.find("&dc2").unwrap());
    }

    #[test]
    fn a_difference_by_one_checker_alone_is_a_disagreement_error() {
        let e = agree(&Proved::Equal, &Proved::Different("x".to_owned())).unwrap_err();
        assert!(e.to_string().contains("disagree"), "{e}");
        assert!(agree(&Proved::Open(2), &Proved::Equal).is_ok());
    }

    #[test]
    fn ours_and_the_fake_tool_agree_on_levels_of_a_known_aig() {
        let dir = tempfile::tempdir().unwrap();
        let aig = figure_3_2_1();
        assert_eq!(aig.levels(), 4);
        let input = Input {
            name: "fig".to_owned(),
            file: write(dir.path(), "in.aig", &aig),
        };
        let line = r#"{"pass":"balance","ands":5,"levels":4}"#;
        let be = fake(aig.clone(), Some(line));
        let r = rows(&be, &input, "balance", dir.path()).unwrap();
        assert_eq!(r.len(), 3, "the input, abc and mockturtle");
        assert!(r.iter().all(|r| r.levels == 4 && r.ands == 5));
        assert!(r.iter().all(|r| !r.failed()), "{r:?}");
        // a tool that reports other levels than the ones we count on its file is an error
        let wrong = fake(aig, Some(r#"{"pass":"balance","ands":5,"levels":3}"#));
        let e = rows(&wrong, &input, "balance", dir.path()).unwrap_err();
        assert!(e.to_string().contains("3 levels"), "{e:#}");
    }

    #[test]
    fn the_recipe_pass_has_no_mockturtle_arm() {
        let dir = tempfile::tempdir().unwrap();
        let aig = figure_3_2_1();
        let input = Input {
            name: "fig".to_owned(),
            file: write(dir.path(), "in.aig", &aig),
        };
        let be = fake(aig, None);
        rows(&be, &input, "recipe", dir.path()).unwrap();
        assert_eq!(*be.calls.borrow(), ["abc:recipe"]);
    }

    #[test]
    fn the_verdict_of_cec_and_the_line_of_stime_are_read() {
        assert_eq!(
            parse_cec("Networks are equivalent.  Time = 0.01 sec", 3).unwrap(),
            Proved::Equal
        );
        assert!(matches!(
            parse_cec("Networks are NOT EQUIVALENT.", 3).unwrap(),
            Proved::Different(_)
        ));
        assert_eq!(
            parse_cec("Networks are UNDECIDED.", 3).unwrap(),
            Proved::Open(3)
        );
        assert!(parse_cec("something else", 3).is_err());
        assert_eq!(
            parse_cec("NETWORKS ARE EQUIVALENT.", 3).unwrap(),
            Proved::Equal
        );
        assert!(matches!(
            parse_cec("Networks are NOT equivalent.", 3).unwrap(),
            Proved::Different(_)
        ));
        assert_eq!(
            parse_cec("Networks are undecided (resource limits is reached).", 3).unwrap(),
            Proved::Open(3)
        );
        let m = parse_stime(
            "WireLoad = \"none\"  Gates =   12 ( 1.0 %)   Area =  123.45 ( 100.0 %)   Delay =  678.9 ps  (  1.0 %)",
        )
        .unwrap();
        assert_eq!((m.delay_ps, m.area_um2), (678.9, 123.45));
        assert!(parse_stime("no numbers").is_err());
    }

    #[test]
    fn the_input_list_names_the_missing_variable_and_refuses_repeats() {
        let list =
            "[[input]]\nname=\"a\"\nfile=\"x.aig\"\nenv=\"SC_NOPE\"\nsource=\"s\"\nlicence=\"l\"\n";
        let e = parse_inputs(list, Path::new("/r"), &|_| None).unwrap_err();
        assert!(e.to_string().contains("SC_NOPE"), "{e}");
        let ok = parse_inputs(list, Path::new("/r"), &|_| Some(PathBuf::from("/e"))).unwrap();
        assert_eq!(ok[0].file, Path::new("/e/x.aig"));
        let twice = format!("{list}{list}");
        let e = parse_inputs(&twice, Path::new("/r"), &|_| Some(PathBuf::new())).unwrap_err();
        assert!(e.to_string().contains("twice"), "{e}");
        let e = parse_inputs("[[input]]\nname=\"a\"\n", Path::new("/r"), &|_| None).unwrap_err();
        assert!(format!("{e:#}").contains("file"), "{e:#}");
    }

    #[test]
    fn the_committed_input_list_parses() {
        let root = repo_root();
        let text = std::fs::read_to_string(root.join(INPUTS)).unwrap();
        let v = parse_inputs(&text, &root, &|_| Some(PathBuf::from("/epfl"))).unwrap();
        assert!(
            v.iter().any(|i| i.name == "dp-probe" && i.file.exists()),
            "{v:?}"
        );
    }

    /// The stages of the first pass on the committed probe AIG, with the real tools.
    #[test]
    #[ignore = "needs `nix develop .#ref` (SC_ABC, SC_MOCKTURTLE)"]
    fn the_probe_table_is_reproduced() {
        let root = repo_root();
        let abc = env_path("SC_ABC").unwrap();
        let be = Real {
            abc: abc.join("bin/abc"),
            mockturtle: env_path("SC_MOCKTURTLE")
                .unwrap()
                .join("bin/mockturtle-driver"),
            lib: None,
        };
        let input = Input {
            name: "dp-probe".to_owned(),
            file: root.join("bench/reference/logic/dp-probe.aig"),
        };
        let dir = tempfile::tempdir().unwrap();
        let r = rows(&be, &input, "recipe", dir.path()).unwrap();
        let got: Vec<(String, u32, u32)> = r
            .iter()
            .map(|r| (r.pass.clone(), r.ands, r.levels))
            .collect();
        assert_eq!(
            got,
            [
                ("input".to_owned(), 2912, 57),
                ("recipe/strash".to_owned(), 2366, 53),
                ("recipe/current-script".to_owned(), 2046, 51),
                ("recipe/fraig".to_owned(), 1939, 51),
                ("recipe/dc2".to_owned(), 1836, 70),
            ]
        );
        assert!(r.iter().all(|r| !r.failed()), "{r:?}");
    }
}
