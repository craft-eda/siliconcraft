//! The parity harness: a port against the recorded output of the published tool.
//!
//! The reference outputs are data in `tests/data/<pass>/`: an input `<name>_in.aig`, the
//! output of the tool `<name>_out.aig` and `index.tsv` with one row for each file pair, its
//! source (tool, command, commit) and the date. CI reads the data only; [`regenerate`] runs the
//! tool as a process and rewrites it (an ignored test, `--run-ignored only`).
//!
//! A port is checked in one of two ways ([`Compare`]): node for node from the outputs
//! ([`crate::isomorphic`]) where the tool is deterministic, or by function ([`equivalent`]):
//! exhaustive up to [`EXHAUSTIVE_INPUTS`] inputs, else on [`SAMPLE_WORDS`] words of seeded
//! random patterns.
//!
//! A pass whose rows are converted keeps them as case files (`<name>.aag` with `RUN:` and
//! `EXPECT-REF:` lines and the input as ASCII AIGER, `<name>.ref.aig` the recorded output) that the
//! runner `tests/passes.rs` reads; [`rows`] reads both layouts, and [`regenerate_cases`] records
//! the new one.
//!
//! To add a port: record its rows with [`regenerate`], write a test that calls [`check`] with
//! the pass name and a closure from the input model to the network of the port.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use sc_aiger::{Aig, Format};

use crate::inc::IncAig;
use crate::net::{NetError, from_aig, isomorphic, reachable_gates, simulate};
use crate::storage::Storage;

/// The most inputs simulated exhaustively.
pub const EXHAUSTIVE_INPUTS: u32 = 16;

/// The words of 64 random patterns simulated above [`EXHAUSTIVE_INPUTS`].
pub const SAMPLE_WORDS: usize = 256;

const EXHAUSTIVE_INPUT_BITS: u8 = 16;

/// One recorded row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The name of the case.
    pub name: String,
    /// The input file (binary AIGER, the only form ABC reads).
    pub input: PathBuf,
    /// The output of the tool (binary AIGER).
    pub expected: PathBuf,
    /// The tool.
    pub tool: String,
    /// The command line (the script of `-c`), with the file names as `{in}` and `{out}`.
    pub command: String,
    /// The commit of the tool.
    pub commit: String,
    /// The day the row was recorded.
    pub date: String,
}

/// How a port is compared with the reference.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Compare {
    /// The same network from the outputs, node for node ([`crate::isomorphic`]).
    Isomorphic,
    /// The same function of every output ([`equivalent`]).
    Equivalent,
}

/// What the comparison of one row found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The same network.
    Isomorphic,
    /// The same function; `exhaustive` when every input pattern was run.
    Equivalent {
        /// Whether all `2^n` patterns were run.
        exhaustive: bool,
    },
    /// A difference, with the reason.
    Different(String),
}

/// The result for one row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowReport {
    /// The name of the case.
    pub name: String,
    /// The gates of the port's network.
    pub ours: u32,
    /// The gates of the reference network.
    pub reference: u32,
    /// What the comparison found.
    pub verdict: Verdict,
}

/// The folder of the recorded data of this crate, found at run time.
#[must_use]
pub fn data_dir() -> PathBuf {
    let root = std::env::var_os("CARGO_MANIFEST_DIR")
        .map_or_else(|| PathBuf::from("crates/sc-logic"), PathBuf::from);
    root.join("tests").join("data")
}

const HEADER: &str = "name\tinput\texpected\ttool\tcommand\tcommit\tdate";

/// The rows of `pass` in `dir`: the case files `<name>.aag` of the folder (`# EXPECT-REF:` names
/// the recorded output), or, for a pass not converted yet, its `index.tsv`.
///
/// # Errors
/// A missing or malformed index or case.
pub fn rows(dir: &Path, pass: &str) -> Result<Vec<Row>, String> {
    let base = dir.join(pass);
    if !base.join("index.tsv").exists() {
        return case_rows(&base);
    }
    let text = std::fs::read_to_string(base.join("index.tsv"))
        .map_err(|e| format!("{}: {e}", base.join("index.tsv").display()))?;
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err("index.tsv: the header line is not the expected one".to_owned());
    }
    lines
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [name, input, expected, tool, command, commit, date] = f[..] else {
                return Err(format!("index.tsv: a row needs 7 fields: {l}"));
            };
            Ok(Row {
                name: name.to_owned(),
                input: base.join(input),
                expected: base.join(expected),
                tool: tool.to_owned(),
                command: command.to_owned(),
                commit: commit.to_owned(),
                date: date.to_owned(),
            })
        })
        .collect()
}

/// The rows of the case files of a folder, in name order.
fn case_rows(base: &Path) -> Result<Vec<Row>, String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(base)
        .map_err(|e| format!("{}: {e}", base.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "aag"))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let case = sc_lit::Case::parse(&text).map_err(|e| format!("{}: {e}", f.display()))?;
        let Some(r) = case.reference else {
            return Err(format!("{}: no EXPECT-REF line", f.display()));
        };
        out.push(Row {
            name: f
                .file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
            input: f.clone(),
            expected: base.join(&r.file),
            tool: r.tool,
            command: r.command,
            commit: r.commit,
            date: r.date,
        });
    }
    Ok(out)
}

/// Reads an AIGER file (either form).
///
/// # Errors
/// A file that cannot be read or is not valid AIGER.
pub fn read_aig(path: &Path) -> Result<Aig, String> {
    let mut data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if path.extension().is_some_and(|e| e == "aag") {
        // A case file: the lines that are no directive are the ASCII AIGER text.
        let text = String::from_utf8(data).map_err(|e| format!("{}: {e}", path.display()))?;
        let case = sc_lit::Case::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        data = case.input.into_bytes();
    }
    sc_aiger::read(&data, &path.display().to_string()).map_err(|d| {
        format!(
            "{}: {}",
            path.display(),
            d.first().map_or(String::new(), |d| d.message.clone())
        )
    })
}

/// Whether `a` and `b` give the same value at every output, and whether the run was exhaustive.
/// `Err` for networks with different numbers of inputs or outputs.
///
/// # Errors
/// Different interfaces.
pub fn equivalent<A: Storage + Sync, B: Storage + Sync>(
    a: &A,
    b: &B,
) -> Result<(bool, bool), String> {
    if a.num_inputs() != b.num_inputs() || a.num_outputs() != b.num_outputs() {
        return Err("the networks have different inputs or outputs".to_owned());
    }
    let n = a.num_inputs();
    let (rows, exhaustive) = if n <= EXHAUSTIVE_INPUTS {
        let words = ((1usize << n) / 64).max(1);
        let vars = u8::try_from(n.max(1)).unwrap_or(EXHAUSTIVE_INPUT_BITS);
        let t = |i: u32| crate::tt::Tt::var(vars, u8::try_from(i).unwrap_or(0));
        let rows: Vec<Vec<u64>> = (0..n)
            .map(|i| {
                let v = t(i);
                let mut w = v.words().to_vec();
                w.resize(words, 0);
                w
            })
            .collect();
        (rows, true)
    } else {
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let rows = (0..n)
            .map(|_| {
                (0..SAMPLE_WORDS)
                    .map(|_| {
                        s ^= s << 13;
                        s ^= s >> 7;
                        s ^= s << 17;
                        s
                    })
                    .collect()
            })
            .collect();
        (rows, false)
    };
    let mask_last = |w: &mut Vec<Vec<u64>>| {
        if n < 6 {
            let m = (1u64 << (1u32 << n)) - 1;
            for r in w.iter_mut() {
                for x in r.iter_mut() {
                    *x &= m;
                }
            }
        }
    };
    let (mut ra, mut rb) = (simulate(a, &rows), simulate(b, &rows));
    mask_last(&mut ra);
    mask_last(&mut rb);
    Ok((ra == rb, exhaustive))
}

fn compare(ours: &IncAig, reference: &IncAig, how: Compare) -> Verdict {
    match how {
        Compare::Isomorphic => {
            if isomorphic(ours, reference) {
                Verdict::Isomorphic
            } else {
                Verdict::Different(format!(
                    "not the same network: {} gates against {}",
                    reachable_gates(ours),
                    reachable_gates(reference)
                ))
            }
        }
        Compare::Equivalent => match equivalent(ours, reference) {
            Ok((true, exhaustive)) => Verdict::Equivalent { exhaustive },
            Ok((false, _)) => Verdict::Different("an output has another function".to_owned()),
            Err(e) => Verdict::Different(e),
        },
    }
}

/// Runs the port on every row of `pass` and compares with the recorded output. `ours` maps the
/// input model of a row to the network of the port.
///
/// # Errors
/// A file that cannot be read, or a port that refuses an input. A difference is a
/// [`Verdict::Different`] in the report, not an error.
pub fn run(
    dir: &Path,
    pass: &str,
    how: Compare,
    ours: &dyn Fn(&Aig) -> Result<IncAig, NetError>,
) -> Result<Vec<RowReport>, String> {
    let mut out = Vec::new();
    for row in rows(dir, pass)? {
        let input = read_aig(&row.input)?;
        let reference =
            from_aig(&read_aig(&row.expected)?).map_err(|e| format!("{}: {e}", row.name))?;
        let mine = ours(&input).map_err(|e| format!("{}: {e}", row.name))?;
        out.push(RowReport {
            name: row.name.clone(),
            ours: reachable_gates(&mine),
            reference: reachable_gates(&reference),
            verdict: compare(&mine, &reference, how),
        });
    }
    Ok(out)
}

/// [`run`], and an error that lists every row that is different. At least one row is required.
///
/// # Errors
/// As [`run`], and the rows that differ.
pub fn check(
    dir: &Path,
    pass: &str,
    how: Compare,
    ours: &dyn Fn(&Aig) -> Result<IncAig, NetError>,
) -> Result<Vec<RowReport>, String> {
    let reports = run(dir, pass, how, ours)?;
    if reports.is_empty() {
        return Err(format!("pass {pass} has no recorded rows"));
    }
    let bad: Vec<String> = reports
        .iter()
        .filter_map(|r| match &r.verdict {
            Verdict::Different(why) => Some(format!("{}: {why}", r.name)),
            _ => None,
        })
        .collect();
    if bad.is_empty() {
        Ok(reports)
    } else {
        Err(bad.join("; "))
    }
}

/// Runs `cmds` on `aig` in one Bit IR session, as the node ports run on the stored body, and
/// reads the result back: the input is normalised as the other rows are (`from_aig`, then
/// written as a model, ports without symbols), made a module, opened ([`crate::BitNet::open`], serial), run
/// command by command in that one session, committed and read back as an AIG. The result is
/// comparable with the output of `parity::via_inc` on the same input by [`isomorphic`].
///
/// Commands with a generic port: `&dc2` (`&get -n; &dc2; &put`; `&dc2 -l` without the level rule),
/// the steps of its script, labelled `Dar_ManRewrite [-z]`, `Dar_ManRefactor [-z]` and
/// `Dar_ManBalance` (each as `Dar_ManCompress2` runs it, with the level rule; these are labels of
/// the steps, not ABC commands), `balance`, `mt_balance` (mockturtle `balancing`), `fraig`, `par_fraig`, `functional_reduction`,
/// `rewrite`, `rewrite -z`, `refactor`, `refactor -z` and
/// `resub [-K <k>] [-N <n>] [-z]` (defaults `-K 8 -N 1`).
///
/// # Errors
/// An input a pass refuses, a command that has no generic port, an open that is not clean (any
/// duplicate, tie or kept gate in the report), or a Bit IR error.
#[cfg(any(test, feature = "testing"))]
pub fn via_session(aig: &Aig, cmds: &[&str]) -> Result<IncAig, NetError> {
    via_session_with(aig, cmds, crate::storage::Faults::default())
}

/// [`via_session`] with the faults of the tests on from the start of the session.
///
/// # Errors
/// As [`via_session`].
#[cfg(any(test, feature = "testing"))]
pub fn via_session_with(
    aig: &Aig,
    cmds: &[&str],
    faults: crate::storage::Faults,
) -> Result<IncAig, NetError> {
    via_session_ir(aig, cmds, faults).map(|(x, ..)| x)
}

/// [`via_session_with`] that also hands back the committed Bit IR and its module, for the tests
/// that check the IR itself.
///
/// # Errors
/// As [`via_session`].
#[cfg(any(test, feature = "testing"))]
pub fn via_session_ir(
    aig: &Aig,
    cmds: &[&str],
    faults: crate::storage::Faults,
) -> Result<(IncAig, sc_bit::BitIr, sc_bit::BModuleId), NetError> {
    use crate::bitnet::{BitNet, OpenReport};
    use sc_bit::BitIr;
    use sc_bit::aiger::{aig_to_module, module_to_aig};
    use sc_bit::flat::Serial;

    let err = |what: &str, d: &dyn std::fmt::Debug| NetError(format!("{what}: {d:?}"));
    let x = from_aig(aig)?;
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&x.to_aig(), &mut ir, "m").map_err(|d| err("module", &d))?;
    {
        let (mut net, rep) =
            BitNet::open_with(&mut ir, m, &Serial, faults).map_err(|d| err("open", &d))?;
        if rep != OpenReport::default() {
            return Err(NetError(format!("the open is not clean: {rep:?}")));
        }
        for c in cmds {
            run_in_session(&mut net, c)?;
        }
        net.commit().map_err(|d| err("commit", &d))?;
    }
    let out = module_to_aig(&ir, m).map_err(|d| err("read back", &d))?;
    Ok((from_aig(&out)?, ir, m))
}

/// One command of [`via_session`] on the session.
///
/// # Errors
/// An unknown command or options outside the ranges of the command.
#[cfg(any(test, feature = "testing"))]
pub fn run_in_session<S: crate::storage::Storage + Sync>(
    net: &mut S,
    cmd: &str,
) -> Result<(), NetError> {
    use crate::dar::{DarStep, Dc2Params, dar_step_in, dc2_in};

    match cmd {
        "fraig" | "par_fraig" | "functional_reduction" => run_sweep_in(net, cmd)?,
        "&dc2" => dc2_in(net, Dc2Params::default()),
        "&dc2 -l" => dc2_in(
            net,
            Dc2Params {
                update_level: false,
            },
        ),
        "Dar_ManRewrite" => dar_step_in(net, DarStep::Rewrite, true, false),
        "Dar_ManRewrite -z" => dar_step_in(net, DarStep::Rewrite, true, true),
        "Dar_ManRefactor" => dar_step_in(net, DarStep::Refactor, true, false),
        "Dar_ManRefactor -z" => dar_step_in(net, DarStep::Refactor, true, true),
        "Dar_ManBalance" => dar_step_in(net, DarStep::Balance, true, false),
        "mt_balance" => {
            crate::mt_balance::mt_balance_in(net, crate::mt_balance::MtBalanceParams::default())
                .map_err(|d| NetError(format!("{d:?}")))?;
        }
        _ => crate::recipe::command_in(net, cmd)?,
    }
    Ok(())
}

/// `cmds` on `x` one after the other on an [`IncAig`] in memory, as ABC hands the network from one
/// command to the next ([`crate::recipe::command_owned`]): the reference that the session is
/// compared with. No session, no Bit IR.
///
/// # Errors
/// A network a pass refuses, or a command that has no port on an `IncAig`.
#[cfg(any(test, feature = "testing"))]
pub fn via_inc(x: &IncAig, cmds: &[&str]) -> Result<IncAig, NetError> {
    let mut cur = x.clone();
    for c in cmds {
        cur = crate::recipe::command_owned(cur, c)?;
    }
    Ok(cur)
}

/// `&get -n; &dc2; &put` on `x` as an [`IncAig`] in memory.
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn dc2_via_inc(x: &IncAig, params: crate::dar::Dc2Params) -> IncAig {
    let mut a = x.clone();
    crate::dar::dc2_in(&mut a, params);
    a
}

/// The script of the worker on `aig` through the networks in memory: `from_aig`,
/// [`via_inc`] over the commands of the recipe, and with two `recipes` `&get -n`, the sweep
/// (`fraig -x -C conflicts` on the network) and `&dc2` ([`dc2_via_inc`]). The answers are
/// `(first, last)` as [`crate::recipe::script_in`] gives them.
///
/// # Errors
/// An input a pass refuses, or a sweep that stops.
#[cfg(any(test, feature = "testing"))]
pub fn script_via_inc(
    aig: &Aig,
    recipes: u32,
    conflicts: u64,
    job: &sc_kernel::Job,
) -> Result<(Option<Aig>, Aig), NetError> {
    use crate::fraig::{FraigParams, fraig_in};
    use crate::prelude::AigPackage;
    let mut cur = via_inc(&from_aig(aig)?, &crate::recipe::RECIPE_A_COMMANDS)?;
    if recipes < 2 {
        return Ok((None, cur.to_aig()));
    }
    let first = cur.to_aig();
    let p = FraigParams {
        conflicts: Some(conflicts.max(1)),
        ..FraigParams::default()
    };
    cur.aig_dup_dfs();
    fraig_in(&mut cur, &p, job).map_err(|e| NetError(e.to_string()))?;
    let last = dc2_via_inc(&cur, crate::dar::Dc2Params::default());
    Ok((Some(first), last.to_aig()))
}

/// The name of the tool of the rows of the mockturtle driver (`nix/mockturtle-driver`).
pub const MOCKTURTLE: &str = "mockturtle";

/// The commit of mockturtle of the nix pin (`nix/mockturtle-src.nix`).
pub const MOCKTURTLE_COMMIT: &str = "a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7";

/// How a tool is run to make the reference rows.
#[derive(Clone, Copy, Debug)]
pub struct Recipe<'a> {
    /// The binary.
    pub tool: &'a Path,
    /// The name of the tool in the rows. [`MOCKTURTLE`] runs the driver as `tool <script> <in>
    /// <out>`, with the pass name as the script.
    pub tool_name: &'a str,
    /// The text after `-c`, with `{in}` and `{out}` for the files. For the mockturtle driver,
    /// the name of the pass.
    pub script: &'a str,
    /// The commit of the tool.
    pub commit: &'a str,
    /// The day of the run.
    pub date: &'a str,
}

impl<'a> Recipe<'a> {
    /// The recipe of a pass of the mockturtle driver, at the pinned commit of mockturtle.
    #[must_use]
    pub fn mockturtle(driver: &'a Path, pass: &'a str, date: &'a str) -> Recipe<'a> {
        Recipe {
            tool: driver,
            tool_name: MOCKTURTLE,
            script: pass,
            commit: MOCKTURTLE_COMMIT,
            date,
        }
    }
}

/// Records the rows of `pass`: writes each input, runs the tool as a process with the script of
/// `recipe` and writes `index.tsv`. Nothing is linked.
///
/// # Errors
/// A file that cannot be written or a tool that fails.
pub fn regenerate(
    dir: &Path,
    pass: &str,
    recipe: &Recipe<'_>,
    inputs: &[(String, Aig)],
) -> Result<(), String> {
    let base = dir.join(pass);
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let mut index = format!("{HEADER}\n");
    for (name, aig) in inputs {
        let (inp, outp) = (format!("{name}_in.aig"), format!("{name}_out.aig"));
        let bytes = sc_aiger::write(aig, Format::Binary).map_err(|d| d.message)?;
        std::fs::write(base.join(&inp), bytes).map_err(|e| e.to_string())?;
        let text = recipe.script.replace("{in}", &inp).replace("{out}", &outp);
        // Run in the folder with plain file names: ABC finds the format by the text after the
        // first dot of the path.
        let mut cmd = Command::new(recipe.tool);
        cmd.current_dir(&base);
        if recipe.tool_name == MOCKTURTLE {
            cmd.arg(&text).arg(&inp).arg(&outp);
        } else {
            cmd.arg("-c").arg(&text);
        }
        let run = cmd
            .output()
            .map_err(|e| format!("{}: {e}", recipe.tool.display()))?;
        if !run.status.success() || !base.join(&outp).exists() {
            return Err(format!(
                "{name}: the tool failed: {}",
                String::from_utf8_lossy(&run.stdout)
            ));
        }
        writeln!(
            index,
            "{name}\t{inp}\t{outp}\t{}\t{}\t{}\t{}",
            recipe.tool_name, recipe.script, recipe.commit, recipe.date
        )
        .map_err(|e| e.to_string())?;
    }
    // ABC leaves its command history in the folder it ran in.
    std::fs::remove_file(base.join("abc.history")).ok();
    std::fs::write(base.join("index.tsv"), index).map_err(|e| e.to_string())
}

/// Moves the recorded rows of `pass` from the files of `index.tsv` to case files: for each row
/// `<name>.aag` (a `RUN:` line, the `EXPECT-REF:` line, the input as ASCII AIGER) and
/// `<name>.ref.aig` (the recorded output); the old files go. `run` is the pass and its options as
/// the `RUN:` line writes them (`balance`, `resub -K 6 -N 2`), `compare` is `isomorphic` or
/// `equivalent`. The `CHECK` lines are written by the runner with `SC_BLESS=1`.
///
/// # Errors
/// A file that cannot be read or written.
pub fn convert_to_cases(dir: &Path, pass: &str, run: &str, compare: &str) -> Result<(), String> {
    let base = dir.join(pass);
    for row in rows(dir, pass)? {
        let aig = read_aig(&row.input)?;
        let ascii = sc_aiger::write(&aig, Format::Ascii).map_err(|d| d.message)?;
        let reference = format!("{}.ref.aig", row.name);
        let line = sc_lit::Reference {
            tool: row.tool.clone(),
            command: row.command.clone(),
            commit: row.commit.clone(),
            file: reference.clone(),
            compare: compare.to_owned(),
            date: row.date.clone(),
        }
        .text();
        let text = format!(
            "# RUN: {run}\n# EXPECT-REF: {line}\n{}",
            String::from_utf8_lossy(&ascii)
        );
        std::fs::write(base.join(format!("{}.aag", row.name)), text).map_err(|e| e.to_string())?;
        std::fs::rename(&row.expected, base.join(&reference)).map_err(|e| e.to_string())?;
        std::fs::remove_file(&row.input).map_err(|e| e.to_string())?;
    }
    std::fs::remove_file(base.join("index.tsv")).map_err(|e| e.to_string())
}

/// [`regenerate`] in the layout of case files: records the rows, then [`convert_to_cases`]. This
/// is how a converted pass is recorded again; the `CHECK` lines are blessed afterwards.
///
/// # Errors
/// As [`regenerate`] and [`convert_to_cases`].
pub fn regenerate_cases(
    dir: &Path,
    pass: &str,
    run: &str,
    compare: &str,
    recipe: &Recipe<'_>,
    inputs: &[(String, Aig)],
) -> Result<(), String> {
    // The old case files and their references go first, so a case that is no longer an input
    // does not stay.
    if let Ok(list) = std::fs::read_dir(dir.join(pass)) {
        for f in list.filter_map(Result::ok) {
            let p = f.path();
            let ext = |e: &str| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if ext("aag")
                || (ext("aig")
                    && Path::new(stem)
                        .extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("ref")))
            {
                std::fs::remove_file(f.path()).map_err(|e| e.to_string())?;
            }
        }
    }
    regenerate(dir, pass, recipe, inputs)?;
    convert_to_cases(dir, pass, run, compare)
}

pub use crate::fixtures::{
    balance_inputs, dc2_inputs, raw_inputs, refactor_inputs, rewrite_inputs, sweep_inputs,
};

#[cfg(any(test, feature = "testing"))]
/// A sweep with the default parameters in place on any storage: `fraig`, `par_fraig` or
/// `functional_reduction`.
///
/// # Errors
/// A sweep that stops (a job error, a network the simulation cannot hold) or another command.
pub fn run_sweep_in<S: crate::storage::Storage>(net: &mut S, cmd: &str) -> Result<(), NetError> {
    use crate::fraig::{FraigParams, fraig_in};
    use crate::functional_reduction::{FrParams, functional_reduction_in};
    use crate::par_sweep::{ParParams, par_fraig_in};
    let job = sc_kernel::Job::default();
    let stop = |e: crate::sweep::SweepError| NetError(e.to_string());
    match cmd {
        "fraig" => fraig_in(net, &FraigParams::default(), &job).map(|_| ()),
        "par_fraig" => par_fraig_in(net, &ParParams::default(), &job).map(|_| ()),
        "functional_reduction" => {
            functional_reduction_in(net, &FrParams::default(), &job).map(|_| ())
        }
        _ => return Err(NetError(format!("`{cmd}` is not a sweep"))),
    }
    .map_err(stop)
}
