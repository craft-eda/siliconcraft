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
//! To add a port: record its rows with [`regenerate`], write a test that calls [`check`] with
//! the pass name and a closure from the input model to the network of the port.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use sc_aiger::{Aig, Format};

use crate::net::{NetError, Xag, from_aig, isomorphic};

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

/// The rows of `pass` in `dir`.
///
/// # Errors
/// A missing or malformed index.
pub fn rows(dir: &Path, pass: &str) -> Result<Vec<Row>, String> {
    let base = dir.join(pass);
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

/// Reads an AIGER file (either form).
///
/// # Errors
/// A file that cannot be read or is not valid AIGER.
pub fn read_aig(path: &Path) -> Result<Aig, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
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
pub fn equivalent(a: &Xag, b: &Xag) -> Result<(bool, bool), String> {
    if a.num_inputs() != b.num_inputs() || a.outputs().len() != b.outputs().len() {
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
    let (mut ra, mut rb) = (a.simulate(&rows), b.simulate(&rows));
    mask_last(&mut ra);
    mask_last(&mut rb);
    Ok((ra == rb, exhaustive))
}

fn compare(ours: &Xag, reference: &Xag, how: Compare) -> Verdict {
    match how {
        Compare::Isomorphic => {
            if isomorphic(ours, reference) {
                Verdict::Isomorphic
            } else {
                Verdict::Different(format!(
                    "not the same network: {} gates against {}",
                    ours.cleanup_dangling().num_gates(),
                    reference.cleanup_dangling().num_gates()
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
    ours: &dyn Fn(&Aig) -> Result<Xag, NetError>,
) -> Result<Vec<RowReport>, String> {
    let mut out = Vec::new();
    for row in rows(dir, pass)? {
        let input = read_aig(&row.input)?;
        let reference =
            from_aig(&read_aig(&row.expected)?).map_err(|e| format!("{}: {e}", row.name))?;
        let mine = ours(&input).map_err(|e| format!("{}: {e}", row.name))?;
        out.push(RowReport {
            name: row.name.clone(),
            ours: mine.cleanup_dangling().num_gates(),
            reference: reference.num_gates(),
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
    ours: &dyn Fn(&Aig) -> Result<Xag, NetError>,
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

pub use crate::fixtures::{
    balance_inputs, dc2_inputs, raw_inputs, refactor_inputs, rewrite_inputs, sweep_inputs,
};
