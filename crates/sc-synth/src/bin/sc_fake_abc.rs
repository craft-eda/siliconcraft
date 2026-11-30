//! A stand-in for the `abc` worker, for tests and CI. CI never runs ABC.
//!
//! It requires the arguments `-q "read_aiger in.aig; <script>; write_aiger out.aig"` and exits
//! with code 2 on anything else. It reads `in.aig` and writes `out.aig`. What it writes is set
//! by the text of the file `<this executable>.mode` (a missing file or an empty text is
//! `copy`):
//!
//! - `copy`: the input, unchanged.
//! - `strash`: the same function with equal ANDs merged and constants folded.
//! - `sweep`: as `strash`, but only when the script ends its commands with `resub -K 6 -N 2;
//!   write_aiger first.aig; &get -n; &fraig -x -C <n>; &dc2; &put` (the current script and then
//!   the SAT sweeping script with a conflict bound); any other script gets the answer of `fail`.
//! - `late_shape` and `late_hard`: the current script alone gives `strash`. A script that goes on
//!   with the SAT sweeping script writes `strash` to `first.aig` (`late_hard`: the input with 70
//!   redundant ANDs on each output, larger than the hard answer) and the answer of `zero` or of
//!   `hard` to `out.aig`, so the answer of the whole run is refused and the first one is not.
//!
//! - `late_shape_copy`: as `late_shape`, but the current script alone gives the input unchanged
//!   (an answer without a gain, so the whole script's refusal is not covered by it).
//! - `fail_large` and `shape_large`: an input of more than 400 ANDs gets the answer of `fail` or
//!   of `zero`, a smaller one the answer of `strash` (a job that is refused whole, the windows
//!   that cut it are not).
//! - `late_copy`: the current script alone gives `strash`; a script that goes on gives the input
//!   unchanged in `out.aig` and `strash` in `first.aig`.
//! - `first_missing`, `first_garbage`, `first_huge`: `strash` as the answer, and `first.aig` is
//!   not written, is not AIGER, or is 2 MiB of zeros.
//!
//! A script that writes `first.aig` (the current script and then the SAT sweeping script) gets
//! that file too: the same bytes as `out.aig`, except in the `late_` modes.
//! - `swap`: the first two outputs swapped.
//! - `extra_input`: one input more than the job.
//! - `garbage`: bytes that are not AIGER.
//! - `zero`: no gates, every output the constant 0 (a smaller answer with another function).
//! - `hard`: a multiplier of the first half of the inputs by the second half, with the
//!   partial products added in the reverse order, so a proof that it equals an array
//!   multiplier of the same operands is beyond a budget of one conflict. The worker is given the
//!   canonical form of a window, so its inputs and outputs are in another order than the
//!   window's; the file `<this executable>.perm` (two lines: for each input and then each output
//!   of the answer, the position in the order the multiplier is built in) puts the multiplier in
//!   that order. Without the file the order is the natural one.
//! - `record`: the input, unchanged (as `copy`), and the input is also written to the folder that
//!   the first line of the file `<this executable>.record_dir` names, as `job-<hash>.aig`
//!   (the hash of the bytes, so equal jobs are one file). It dumps the jobs that the stage `logic_opt`
//!   sends to the worker; `cargo xtask oracle logic-script` grades them.
//! - `fail`: an empty output, exit code 3 and a line on standard output.
//! - `no_output`: no output, exit code 0.

#![allow(
    clippy::many_single_char_names,
    reason = "a, b, p, q, x, y are the operands of gates"
)]

use std::collections::HashMap;
use std::process::ExitCode;

use sc_bit::aiger::{Aig, AigAnd, Format, read, write};

/// An AIG under construction, with structural hashing when `hash` is set.
struct Builder {
    inputs: u32,
    ands: Vec<AigAnd>,
    table: HashMap<(u32, u32), u32>,
    hash: bool,
}

impl Builder {
    fn new(inputs: u32, hash: bool) -> Builder {
        Builder {
            inputs,
            ands: Vec::new(),
            table: HashMap::new(),
            hash,
        }
    }

    /// The literal of input `k` (from 0).
    fn input(k: u32) -> u32 {
        2 * (k + 1)
    }

    fn and(&mut self, a: u32, b: u32) -> u32 {
        let (a, b) = if a >= b { (a, b) } else { (b, a) };
        if self.hash {
            if b == 0 || a == b ^ 1 {
                return 0;
            }
            if b == 1 || a == b {
                return a;
            }
            if let Some(&l) = self.table.get(&(a, b)) {
                return l;
            }
        }
        let lhs = 2 * (self.inputs + 1 + u32::try_from(self.ands.len()).unwrap_or(0));
        self.ands.push(AigAnd {
            lhs,
            rhs0: a,
            rhs1: b,
        });
        if self.hash {
            self.table.insert((a, b), lhs);
        }
        lhs
    }

    fn xor(&mut self, a: u32, b: u32) -> u32 {
        let x = self.and(a, b ^ 1);
        let y = self.and(a ^ 1, b);
        self.and(x ^ 1, y ^ 1) ^ 1
    }

    fn finish(self, outputs: Vec<u32>) -> Aig {
        let max_var = self.inputs + u32::try_from(self.ands.len()).unwrap_or(0);
        Aig {
            max_var,
            inputs: (0..self.inputs).map(Builder::input).collect(),
            outputs,
            ands: self.ands,
            ..Aig::default()
        }
    }
}

/// The same function with equal ANDs merged. The AIG must be in binary order.
fn strash(aig: &Aig) -> Aig {
    let n = u32::try_from(aig.inputs.len()).unwrap_or(0);
    let mut b = Builder::new(n, true);
    // The literal in the new AIG of each variable of the old one.
    let mut map: HashMap<u32, u32> = HashMap::new();
    map.insert(0, 0);
    for (k, &l) in aig.inputs.iter().enumerate() {
        map.insert(l >> 1, Builder::input(u32::try_from(k).unwrap_or(0)));
    }
    let at = |map: &HashMap<u32, u32>, l: u32| map.get(&(l >> 1)).copied().unwrap_or(0) ^ (l & 1);
    for g in &aig.ands {
        let (x, y) = (at(&map, g.rhs0), at(&map, g.rhs1));
        let l = b.and(x, y);
        map.insert(g.lhs >> 1, l);
    }
    let outs = aig.outputs.iter().map(|&l| at(&map, l)).collect();
    b.finish(outs)
}

/// The same function with `k` redundant ANDs with the constant true on each output, so that
/// the answer is larger than the job and a proof against the job is trivial.
fn pad(aig: &Aig, k: u32) -> Aig {
    let mut a = aig.clone();
    let mut next = a.max_var;
    for out in &mut a.outputs {
        for _ in 0..k {
            next += 1;
            a.ands.push(AigAnd {
                lhs: 2 * next,
                rhs0: *out,
                rhs1: 1,
            });
            *out = 2 * next;
        }
    }
    a.max_var = next;
    a
}

/// The sum of two bit vectors of equal length with a ripple adder, without the carry out.
fn add(b: &mut Builder, x: &[u32], y: &[u32]) -> Vec<u32> {
    let mut carry = 0u32;
    let mut out = Vec::new();
    for (&p, &q) in x.iter().zip(y) {
        let s = b.xor(p, q);
        out.push(b.xor(s, carry));
        let g = b.and(p, q);
        let t = b.and(carry, s);
        carry = b.xor(g, t);
    }
    out
}

/// The product of the first `n` inputs by the last `n`, rows added from the last to the first.
fn multiplier(n: u32) -> Aig {
    let mut b = Builder::new(2 * n, false);
    let width = 2 * n as usize;
    let mut acc = vec![0u32; width];
    for i in (0..n).rev() {
        let mut row = vec![0u32; width];
        for j in 0..n {
            let at = (i + j) as usize;
            row[at] = b.and(Builder::input(j), Builder::input(n + i));
        }
        acc = add(&mut b, &acc, &row);
    }
    b.finish(acc)
}

/// The answer in the order of the file `perm`: input `j` is the input `in_perm[j]` of `aig`
/// and output `k` is the output `out_perm[k]`.
fn permute(aig: &Aig, perm: &str) -> Aig {
    let mut lines = perm.lines().map(|l| {
        l.split_whitespace()
            .filter_map(|w| w.parse::<u32>().ok())
            .collect::<Vec<u32>>()
    });
    let (in_perm, out_perm) = (
        lines.next().unwrap_or_default(),
        lines.next().unwrap_or_default(),
    );
    let n = aig.inputs.len();
    if in_perm.len() != n || out_perm.len() != aig.outputs.len() {
        return aig.clone();
    }
    let mut at = vec![0u32; n];
    for (j, &k) in in_perm.iter().enumerate() {
        at[k as usize] = u32::try_from(j).unwrap_or(0);
    }
    let remap = |l: u32| {
        let v = (l >> 1) as usize;
        if (1..=n).contains(&v) {
            (2 * (at[v - 1] + 1)) | (l & 1)
        } else {
            l
        }
    };
    let mut out = aig.clone();
    for g in &mut out.ands {
        let (x, y) = (remap(g.rhs0), remap(g.rhs1));
        g.rhs0 = x.max(y);
        g.rhs1 = x.min(y);
    }
    out.outputs = out_perm
        .iter()
        .map(|&k| remap(aig.outputs[k as usize]))
        .collect();
    out
}

#[allow(clippy::too_many_lines, reason = "one arm for each mode")]
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [flag, script] = args.as_slice() else {
        eprintln!("sc-fake-abc: expected `-q \"read_aiger in.aig; ...; write_aiger out.aig\"`");
        return ExitCode::from(2);
    };
    if flag != "-q"
        || !script.starts_with("read_aiger in.aig; ")
        || !script.ends_with("; write_aiger out.aig")
    {
        eprintln!("sc-fake-abc: expected `-q \"read_aiger in.aig; ...; write_aiger out.aig\"`");
        return ExitCode::from(2);
    }
    let mode = std::env::current_exe()
        .ok()
        .and_then(|exe| std::fs::read_to_string(format!("{}.mode", exe.display())).ok())
        .unwrap_or_default();
    let mode = mode.trim();
    let Ok(bytes) = std::fs::read("in.aig") else {
        eprintln!("sc-fake-abc: cannot read in.aig");
        return ExitCode::from(2);
    };
    if mode == "record" {
        let dir = std::env::current_exe()
            .ok()
            .and_then(|exe| std::fs::read_to_string(format!("{}.record_dir", exe.display())).ok())
            .unwrap_or_default();
        let dir = dir.lines().next().unwrap_or("").trim().to_owned();
        if dir.is_empty() || std::fs::create_dir_all(&dir).is_err() {
            eprintln!("sc-fake-abc: record mode needs the file <exe>.record_dir");
            return ExitCode::from(2);
        }
        let mut h = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&bytes, &mut h);
        let name = format!("{dir}/job-{:016x}.aig", std::hash::Hasher::finish(&h));
        if std::fs::write(&name, &bytes).is_err() {
            eprintln!("sc-fake-abc: cannot write {name}");
            return ExitCode::from(2);
        }
    }
    // What `first.aig` holds when it is not the same as `out.aig`.
    let mut first: Option<Vec<u8>> = None;
    let out: Vec<u8> = match mode {
        "" | "copy" | "record" => bytes,
        "garbage" => b"this is not an AIG\n".to_vec(),
        "fail" => {
            // The runner reads the declared output before the exit code, so write one.
            let _ = std::fs::write("out.aig", "");
            let _ = std::fs::write("first.aig", "");
            println!("Error: the fake worker was told to fail");
            return ExitCode::from(3);
        }
        "no_output" => return ExitCode::SUCCESS,
        "sweep"
            if !script
                .contains("resub -K 6 -N 2; write_aiger first.aig; &get -n; &fraig -x -C ")
                || !script.contains("; &dc2; &put; write_aiger") =>
        {
            let _ = std::fs::write("out.aig", "");
            let _ = std::fs::write("first.aig", "");
            println!("Error: the script lacks the SAT sweeping commands after the current script");
            return ExitCode::from(3);
        }
        "strash" | "sweep" | "swap" | "extra_input" | "hard" | "zero" | "late_shape"
        | "late_shape_copy" | "late_hard" | "late_copy" | "first_missing" | "first_garbage"
        | "first_huge" | "fail_large" | "shape_large" => {
            let Ok(aig) = read(&bytes, "in.aig") else {
                eprintln!("sc-fake-abc: in.aig is not AIGER");
                return ExitCode::from(2);
            };
            // The current script alone, and a run of the whole script, differ in the `late_`
            // modes only.
            let whole = script.contains("write_aiger first.aig");
            if mode == "fail_large" && aig.ands.len() > 400 {
                let _ = std::fs::write("out.aig", "");
                let _ = std::fs::write("first.aig", "");
                println!("Error: the fake worker was told to fail on a large job");
                return ExitCode::from(3);
            }
            if whole && mode.starts_with("late_") {
                // `late_hard` falls back to a larger answer than the hard one, so that the
                // price sends the hard one to the check first.
                let a = match mode {
                    "late_hard" => pad(&aig, 70),
                    "late_shape_copy" => aig.clone(),
                    _ => strash(&aig),
                };
                first = write(&a, Format::Binary).ok();
            }
            if whole {
                match mode {
                    "first_garbage" => first = Some(b"not AIGER\n".to_vec()),
                    "first_huge" => first = Some(vec![0; 2 << 20]),
                    _ => {}
                }
            }
            let large = aig.ands.len() > 400;
            let mode = match mode {
                "late_shape" | "late_shape_copy" if whole => "extra_input",
                "shape_large" if large => "extra_input",
                "late_copy" if whole => "copy",
                "late_hard" if whole => "hard",
                "late_shape" | "late_shape_copy" | "late_hard" | "late_copy" | "first_missing"
                | "first_garbage" | "first_huge" | "shape_large" | "fail_large" => "strash",
                m => m,
            };
            let changed = match mode {
                "strash" | "sweep" => strash(&aig),
                "copy" => aig,
                "swap" => {
                    let mut a = aig;
                    if a.outputs.len() >= 2 {
                        a.outputs.swap(0, 1);
                    }
                    a
                }
                "zero" => {
                    let mut a = aig;
                    a.ands.clear();
                    a.outputs.iter_mut().for_each(|o| *o = 0);
                    a.reencode()
                }
                "extra_input" => {
                    let mut a = aig;
                    a.max_var += 1;
                    a.inputs.push(2 * a.max_var);
                    a.reencode()
                }
                _ => {
                    let m = multiplier(u32::try_from(aig.inputs.len() / 2).unwrap_or(0));
                    let perm = std::env::current_exe().ok().and_then(|exe| {
                        std::fs::read_to_string(format!("{}.perm", exe.display())).ok()
                    });
                    perm.map_or(m.clone(), |p| permute(&m, &p))
                }
            };
            match write(&changed, Format::Binary) {
                Ok(b) => b,
                Err(_) => return ExitCode::from(2),
            }
        }
        other => {
            eprintln!("sc-fake-abc: unknown mode `{other}`");
            return ExitCode::from(2);
        }
    };
    if script.contains("write_aiger first.aig")
        && mode != "first_missing"
        && std::fs::write("first.aig", first.as_ref().unwrap_or(&out)).is_err()
    {
        return ExitCode::from(2);
    }
    match std::fs::write("out.aig", out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(2),
    }
}
