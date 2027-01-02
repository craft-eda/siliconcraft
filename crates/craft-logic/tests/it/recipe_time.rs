//! Per-command wall time of `RECIPE_A` on AIGER files, against ABC when it is given.
//!
//! Ignored: run in a release build, `SC_LOGIC_FILES` a `:` separated list of AIGER files (for example the
//! EPFL AIGs of `SC_EPFL`), and
//! optionally `SC_LOGIC_ABC` the ABC executable to time the same commands on the same files:
//!
//! `cargo nextest run --release -p craft-logic --run-ignored only recipe_time --no-capture`
//!
//! ABC is timed on the whole script in one process, less the process with the reader alone.
//!
//! `SC_NET_IMPS` (default `incaig`) picks the implementations: `incaig` runs the commands on an
//! `IncAig`; `bitbody` opens the same network as a Bit IR module, times the open and the commit
//! at 1, 8 and 16 threads, and runs `rewrite`, `rewrite -z`, `refactor`, `refactor -z` and
//! `resub -K 6 -N 2` on the session (`rewrite_in`, `refactor_in`, `resub_in`) between the two. Each (impl, file) is one process (this test binary again, with
//! `SC_RT_CHILD` set; `SC_RT_NO_CMD` leaves the session unedited), so `VmHWM` belongs to it alone, and runs `SC_NET_REPS` times (default 5);
//! the table has the median and the spread (largest less smallest) of each row. The inputs are
//! files or `gen:<ands>` (the seeded random AIG of `network_time`).
//!
//! `conv` and `session` run one whole job each, with two recipes and 3000 conflicts: `conv` is the
//! script on the networks in memory (`parity::script_via_inc`), `session` the scratch session of
//! the job (`plain::open_job`, then `current_in`, `fraig_script_in`, `dc2_in` and `aig_of`; the rows `setup`, `current`, `fraig`, `dc2` and `answer`). Their rows
//! are the CPU time of the thread and the peak resident set from the parsed job on; the row `job`
//! of `conv` is to be compared with the last row of `session` (the peak is the largest so far).

#![allow(
    clippy::expect_used,
    reason = "a harness that cannot run or read is a failed test"
)]

use craft_logic::inc::IncAig;
use craft_logic::prelude::*;
use std::process::Command;
use std::time::Instant;

use craft_logic::from_aig;
use craft_logic::recipe::{RECIPE_A_COMMANDS, command_owned};

/// The commands of the rows: `SC_RT_CMDS`, a `,` separated list of recipe commands (`rewrite`,
/// `rewrite -z`, `refactor`, `refactor -z`, `resub -K 6 -N 2`) for the session rows and the
/// `incaig` rows alike; without it `RECIPE_A_COMMANDS` on an `IncAig` and the five commands on
/// the session.
fn listed_commands() -> Option<Vec<String>> {
    let l = std::env::var("SC_RT_CMDS").ok()?;
    Some(l.split(',').map(|c| c.trim().to_owned()).collect())
}

/// The CPU seconds the calling thread has run (`/proc/thread-self/schedstat`): a machine under
/// load stretches the wall time, not this.
fn thread_cpu() -> f64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map_or(0.0, |ns| ns / 1e9)
}

/// The wall and the CPU seconds (user and system of the child) of one ABC process: the shell
/// prints the times of its children after the run.
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
fn abc_run(abc: &str, file: &str, cmds: &[&str]) -> (f64, f64) {
    let mut script = format!("read_aiger {file}");
    for c in cmds {
        script.push_str("; ");
        script.push_str(c);
    }
    let t = Instant::now();
    #[allow(
        clippy::expect_used,
        reason = "a measurement that cannot run is a failed test"
    )]
    let out = Command::new("sh")
        .arg("-c")
        .arg("\"$0\" -c \"$1\" >/dev/null && times")
        .arg(abc)
        .arg(&script)
        .output()
        .expect("run abc");
    assert!(out.status.success(), "abc failed on `{script}`");
    let wall = t.elapsed().as_secs_f64();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    // The second line of `times` is the children: `0m1.234s 0m0.056s`.
    let secs = |w: &str| {
        let (m, rest) = w.split_once('m').unwrap_or(("0", "0"));
        m.parse::<f64>().unwrap_or(0.0) * 60.0
            + rest.trim_end_matches('s').parse::<f64>().unwrap_or(0.0)
    };
    let cpu = text
        .lines()
        .nth(1)
        .map_or(0.0, |l| l.split_whitespace().map(secs).sum());
    (wall, cpu)
}

/// The peak resident set (`VmHWM`, KiB) of the process `pid` from `/proc`.
fn peak_kib(pid: u32) -> Option<u64> {
    status_kib(pid, "VmHWM:")
}

/// A `kB` line of `/proc/<pid>/status`.
fn status_kib(pid: u32, key: &str) -> Option<u64> {
    let t = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let l = t.lines().find(|l| l.starts_with(key))?;
    l.split_whitespace().nth(1)?.parse().ok()
}

/// The peak resident set of ABC on the whole script: the last reading of `VmHWM` before it
/// exits (the value never falls, polled every millisecond).
fn abc_peak_kib(abc: &str, file: &str, cmds: &[&str]) -> u64 {
    let mut script = format!("read_aiger {file}");
    for c in cmds {
        script.push_str("; ");
        script.push_str(c);
    }
    #[allow(
        clippy::expect_used,
        reason = "a measurement that cannot run is a failed test"
    )]
    let mut child = Command::new(abc)
        .arg("-c")
        .arg(&script)
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("run abc");
    let mut peak = 0;
    while child.try_wait().ok().flatten().is_none() {
        if let Some(k) = peak_kib(child.id()) {
            peak = peak.max(k);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    peak
}

/// The inputs: the files of `SC_LOGIC_FILES` and the networks of `SC_LOGIC_BLOCKED`
/// (`seed:gates:block,...`, the blocked generator of the sweep tests, written as AIGER under
/// `SC_LOGIC_WORK` or the temporary folder so that ABC reads the same network).
#[allow(
    clippy::expect_used,
    reason = "a harness that cannot read is a failed test"
)]
fn inputs() -> Vec<(String, String)> {
    // `:` separates the files, and `gen:<ands>` keeps its own `:`
    let list = std::env::var("SC_LOGIC_FILES").unwrap_or_default();
    let mut parts = list.split(':').filter(|f| !f.is_empty());
    let mut out: Vec<(String, String)> = Vec::new();
    while let Some(f) = parts.next() {
        let f = if f == "gen" {
            format!("gen:{}", parts.next().unwrap_or("0"))
        } else {
            f.to_string()
        };
        out.push((f.clone(), f));
    }
    let dir = std::env::var("SC_LOGIC_WORK")
        .map_or_else(|_| std::env::temp_dir(), std::path::PathBuf::from);
    for f in &mut out {
        if let Some(n) = f.1.strip_prefix("gen:") {
            let n: usize = n.parse().expect("gen:<ands>");
            // binary AIGER: ABC reads no text form
            let path = dir.join(format!("gen-{n}.aig"));
            let aig = craft_aiger::read(&crate::network_time::gen_aag(n, 7), "gen").expect("read");
            std::fs::write(
                &path,
                craft_aiger::write(&aig, craft_aiger::Format::Binary).expect("write"),
            )
            .expect("write file");
            f.1 = path.display().to_string();
        }
    }
    for spec in std::env::var("SC_LOGIC_BLOCKED")
        .unwrap_or_default()
        .split(',')
        .filter(|f| !f.is_empty())
    {
        let v: Vec<usize> = spec
            .split(':')
            .map(|x| x.parse().expect("seed:gates:block"))
            .collect();
        let x = crate::par_sweep::blocked_net(
            v[0] as u64,
            4096,
            v[1],
            v.get(2).copied().unwrap_or(2000),
        );
        // XOR gates become ANDs: the passes take AIGs.
        let aig = x.to_aig();
        let path = dir.join(format!("blocked-{}-{}.aig", v[0], v[1]));
        std::fs::write(
            &path,
            craft_aiger::write(&aig, craft_aiger::Format::Binary).expect("write"),
        )
        .expect("write file");
        out.push((
            format!("blocked-{}-{}", v[0], v[1]),
            path.display().to_string(),
        ));
    }
    out
}

/// The CPU seconds of the process, with the threads that exited (`utime` and `stime` of
/// `/proc/self/stat`, ticks of 10 ms).
fn process_cpu() -> f64 {
    let Ok(t) = std::fs::read_to_string("/proc/self/stat") else {
        return 0.0;
    };
    // the fields after the command name (which may hold spaces), `utime` and `stime` are 14 and 15
    let rest = t.rsplit_once(')').map_or("", |x| x.1);
    let f: Vec<f64> = rest
        .split_whitespace()
        .skip(11)
        .take(2)
        .filter_map(|x| x.parse().ok())
        .collect();
    f.iter().sum::<f64>() / 100.0
}

/// Starts the peak (`VmHWM`) of the next row from the resident memory now.
fn reset_peak() {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

/// One row of a child: the label, wall seconds, CPU seconds (the calling thread for a command,
/// the process for a row of threads), the ANDs after it (0 for none) and the peak `VmHWM` in KiB.
fn row(label: &str, wall: f64, cpu: f64, ands: u32) {
    println!(
        "ROW {} {wall:.6} {cpu:.6} {ands} {}",
        label.replace(' ', "_"),
        peak_kib(std::process::id()).unwrap_or(0)
    );
}

#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
fn child_incaig(file: &str) {
    let bytes = std::fs::read(file).expect("read file");
    let aig = craft_aiger::read(&bytes, file).expect("parse");
    let x: IncAig = from_aig(&aig).expect("net");
    let mut cur = x.clone();
    println!("INFO {} ANDs in", x.num_gates());
    drop((bytes, aig, x));
    println!(
        "INFO {} KiB resident with the network alone",
        status_kib(std::process::id(), "VmRSS:").unwrap_or(0)
    );
    let (used, cap) = cur
        .footprint()
        .iter()
        .fold((0, 0), |a, (_, b)| (a.0 + b.used, a.1 + b.cap));
    println!(
        "INFO incaig network {used} B used {cap} B allocated, {} ids",
        cur.num_ids()
    );
    let list = listed_commands()
        .unwrap_or_else(|| RECIPE_A_COMMANDS.iter().map(|c| (*c).to_owned()).collect());
    for c in &list {
        reset_peak();
        let (t, k) = (Instant::now(), thread_cpu());
        if ["fraig", "par_fraig", "functional_reduction"].contains(&c.as_str()) {
            craft_logic::parity::run_sweep_in(&mut cur, c).expect("sweep");
        } else if DAR_COMMANDS.contains(&c.as_str()) {
            craft_logic::parity::run_in_session(&mut cur, c).expect("dar command");
        } else {
            cur = command_owned(cur, c).expect("command");
        }
        row(
            c,
            t.elapsed().as_secs_f64(),
            thread_cpu() - k,
            cur.num_ands(),
        );
    }
}

/// The commands of the `dar` package (`&dc2` and the steps of its script): on the network in
/// memory they are `run_in_session` of an `IncAig`, the one copy of each algorithm.
const DAR_COMMANDS: [&str; 4] = [
    "&dc2",
    "Dar_ManRewrite",
    "Dar_ManRefactor",
    "Dar_ManBalance",
];

/// One command of the session rows; the stats of `rewrite` (the others measure no cut sets).
fn session_command<S: craft_logic::Storage + Sync>(
    net: &mut S,
    label: &str,
    use_zeros: bool,
) -> Option<craft_logic::rwr::RewriteStats> {
    use craft_logic::refactor::{RefactorParams, refactor_in};
    use craft_logic::resub::{ResubParams, resub_in};
    use craft_logic::rwr::{RewriteParams, rewrite_in};
    match label {
        "balance"
        | "fraig"
        | "par_fraig"
        | "functional_reduction"
        | "Dar_ManRewrite"
        | "Dar_ManRefactor"
        | "Dar_ManBalance" => {
            craft_logic::parity::run_in_session(net, label).expect("command");
            None
        }
        "dc2" => {
            craft_logic::parity::run_in_session(net, "&dc2").expect("command");
            None
        }
        "refactor" | "refactor_z" => {
            let p = if use_zeros {
                RefactorParams::zeros()
            } else {
                RefactorParams::default()
            };
            refactor_in(net, p).expect("refactor");
            None
        }
        "resub_k6n2" => {
            resub_in(net, ResubParams::new(6, 2)).expect("resub");
            None
        }
        _ => Some(rewrite_in(
            net,
            RewriteParams {
                use_zeros,
                ..RewriteParams::default()
            },
        )),
    }
}

/// The commands of the session rows, by label, with the zeros flag of the rewriting ones.
const SESSION_ROWS: [(&str, bool); 13] = [
    ("rewrite", false),
    ("rewrite_z", true),
    ("refactor", false),
    ("refactor_z", true),
    ("resub_k6n2", false),
    ("balance", false),
    ("fraig", false),
    ("par_fraig", false),
    ("functional_reduction", false),
    ("Dar_ManRewrite", false),
    ("Dar_ManRefactor", false),
    ("Dar_ManBalance", false),
    ("dc2", false),
];

#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
fn child_bitbody(file: &str) {
    use craft_bit::BitIr;
    use craft_bit::aiger::aig_to_module;
    use craft_bit::flat::Serial;
    use craft_logic::{BitNet, KernelPar};
    let bytes = std::fs::read(file).expect("read file");
    let aig = craft_aiger::read(&bytes, file).expect("parse");
    let x: IncAig = from_aig(&aig).expect("net");
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&x.to_aig(), &mut ir, "m").expect("a module");
    println!("INFO {} ANDs in", x.num_gates());
    drop((bytes, aig, x));
    println!(
        "INFO {} KiB resident with the module alone",
        status_kib(std::process::id(), "VmRSS:").unwrap_or(0)
    );
    // `SC_RT_THREADS`: a `,` separated list of thread counts of the rows
    let counts: Vec<usize> = std::env::var("SC_RT_THREADS").map_or_else(
        |_| vec![1, 8, 16],
        |l| l.split(',').filter_map(|t| t.parse().ok()).collect(),
    );
    for threads in counts {
        // the pool is made outside the timed part; CPU is the process's, exited threads included
        let pool = craft_kernel::pool(threads).expect("a pool");
        let mut copy = ir.clone();
        copy.unshare();
        reset_peak();
        let (t, k) = (Instant::now(), process_cpu());
        let (mut net, _) = if threads == 1 {
            BitNet::open(Box::new(copy), m, &Serial).expect("opens")
        } else {
            pool.install(|| BitNet::open(Box::new(copy), m, &KernelPar))
                .expect("opens")
        };
        row(
            &format!("open@{threads}"),
            t.elapsed().as_secs_f64(),
            process_cpu() - k,
            net.num_ands(),
        );
        // the commands are serial (the walk over the ids is the loop of ABC): on this thread
        // `SC_RT_NO_CMD` set: the open and the commit alone (the session is not edited)
        let all: Vec<(&str, bool)> = SESSION_ROWS.to_vec();
        let cmds: Vec<(&str, bool)> = if std::env::var_os("SC_RT_NO_CMD").is_some() {
            Vec::new()
        } else if let Some(list) = listed_commands() {
            list.iter()
                .map(|c| {
                    let name = c
                        .replace("&dc2", "dc2")
                        .replace(" -z", "_z")
                        .replace("resub -K 6 -N 2", "resub_k6n2");
                    *all.iter()
                        .find(|(l, _)| *l == name)
                        .unwrap_or_else(|| panic!("`{c}` is not a command of the rows"))
                })
                .collect()
        } else {
            all
        };
        for (label, use_zeros) in cmds {
            reset_peak();
            let (t, k) = (Instant::now(), thread_cpu());
            let stats = session_command(&mut net, label, use_zeros);
            let (used, cap) = net
                .footprint()
                .iter()
                .fold((0, 0), |a, (_, b)| (a.0 + b.used, a.1 + b.cap));
            // the cut sets are measured by `rewrite` only
            let cuts = stats.map_or_else(String::new, |s| {
                format!(
                    ", cut sets {} B used {} B allocated",
                    s.cut_bytes.used, s.cut_bytes.cap
                )
            });
            println!(
                "INFO {label}@{threads} session {used} B used {cap} B allocated{cuts}, {} ids",
                net.num_ids()
            );
            row(
                &format!("{label}@{threads}"),
                t.elapsed().as_secs_f64(),
                thread_cpu() - k,
                net.num_ands(),
            );
        }
        reset_peak();
        let (t, k) = (Instant::now(), process_cpu());
        let _ = if threads == 1 {
            net.commit_with(&Serial).expect("commits")
        } else {
            pool.install(|| net.commit_with(&KernelPar))
                .expect("commits")
        };
        row(
            &format!("commit@{threads}"),
            t.elapsed().as_secs_f64(),
            process_cpu() - k,
            0,
        );
    }
}

/// The whole job on the networks in memory (`parity::script_via_inc`), with two recipes: the
/// reference of the session, not a path of the flow.
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
fn child_conv(file: &str) {
    let bytes = std::fs::read(file).expect("read file");
    let aig = craft_aiger::read(&bytes, file).expect("parse");
    println!("INFO {} ANDs in", aig.ands.len());
    drop(bytes);
    reset_peak();
    let (t, k) = (Instant::now(), thread_cpu());
    let (first, last) =
        craft_logic::parity::script_via_inc(&aig, 2, 3000, &craft_kernel::Job::default())
            .expect("script");
    std::hint::black_box(&first);
    row(
        "job",
        t.elapsed().as_secs_f64(),
        thread_cpu() - k,
        u32::try_from(last.ands.len()).unwrap_or(u32::MAX),
    );
}

/// The bytes of an empty Bit IR with one module: the struct and the resident growth of many.
fn child_emptyir() {
    use craft_bit::BitIr;
    let before = status_kib(std::process::id(), "VmRSS:").unwrap_or(0);
    let many: Vec<BitIr> = (0..2000)
        .map(|_| {
            let mut ir = BitIr::new();
            ir.add_module("job");
            ir
        })
        .collect();
    let after = status_kib(std::process::id(), "VmRSS:").unwrap_or(0);
    println!(
        "INFO empty BitIr + one module: {} B of struct, about {} B resident each",
        std::mem::size_of::<BitIr>(),
        (after - before) * 1024 / many.len() as u64
    );
    drop(many);
}

/// The whole job in a scratch session of the job (`plain::open_job`, as `sc-synth` runs it) and
/// `script_in` (both answers). The row `setup` is the part before the script.
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
fn child_session(file: &str) {
    use craft_logic::plain::{ReadFaults, open_job};
    use craft_logic::recipe::current_in;
    let bytes = std::fs::read(file).expect("read file");
    let aig = craft_aiger::read(&bytes, file).expect("parse");
    println!("INFO {} ANDs in", aig.ands.len());
    drop(bytes);
    reset_peak();
    let (t, k) = (Instant::now(), thread_cpu());
    let mut net =
        open_job(&aig, craft_logic::Faults::default(), ReadFaults::default()).expect("opens");
    row("setup", t.elapsed().as_secs_f64(), thread_cpu() - k, 0);
    // the two parts of `script_in`, a row for each
    let (t, k) = (Instant::now(), thread_cpu());
    let first = current_in(&mut net).expect("the current script");
    row(
        "current",
        t.elapsed().as_secs_f64(),
        thread_cpu() - k,
        u32::try_from(first.ands.len()).unwrap_or(u32::MAX),
    );
    let (t, k) = (Instant::now(), thread_cpu());
    craft_logic::recipe::fraig_script_in(&mut net, 3000, &craft_kernel::Job::default())
        .expect("fraig");
    row("fraig", t.elapsed().as_secs_f64(), thread_cpu() - k, 0);
    let (t, k) = (Instant::now(), thread_cpu());
    craft_logic::dar::dc2_in(&mut net, craft_logic::dar::Dc2Params::default());
    row("dc2", t.elapsed().as_secs_f64(), thread_cpu() - k, 0);
    let (t, k) = (Instant::now(), thread_cpu());
    let last = craft_logic::plain::aig_of(&net).expect("answer");
    std::hint::black_box(&first);
    row(
        "answer",
        t.elapsed().as_secs_f64(),
        thread_cpu() - k,
        u32::try_from(last.ands.len()).unwrap_or(u32::MAX),
    );
}

#[test]
#[ignore = "started by recipe_time"]
fn recipe_child() {
    let Ok(spec) = std::env::var("SC_RT_CHILD") else {
        return;
    };
    let (imp, file) = spec.split_once('|').expect("impl|file");
    match imp {
        "incaig" => child_incaig(file),
        "bitbody" => child_bitbody(file),
        "conv" => child_conv(file),
        "session" => child_session(file),
        "emptyir" => child_emptyir(),
        other => panic!("unknown impl {other}"),
    }
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// The rows of one (impl, file) over `reps` processes: label, then the series of each column.
#[allow(
    clippy::expect_used,
    reason = "a harness that cannot run is a failed test"
)]
fn child_rows(imp: &str, file: &str, reps: usize) -> Vec<(String, [Vec<f64>; 4])> {
    let exe = std::env::current_exe().expect("the test binary");
    let mut rows: Vec<(String, [Vec<f64>; 4])> = Vec::new();
    for rep in 0..reps {
        let out = Command::new(&exe)
            .args([
                "--exact",
                "recipe_time::recipe_child",
                "--ignored",
                "--nocapture",
            ])
            .env("SC_RT_CHILD", format!("{imp}|{file}"))
            .output()
            .expect("the child runs");
        assert!(
            out.status.success(),
            "the child failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        for (i, l) in text.lines().filter(|l| l.starts_with("ROW ")).enumerate() {
            let w: Vec<&str> = l.split_whitespace().collect();
            let v: Vec<f64> = w[2..].iter().map(|x| x.parse().unwrap_or(0.0)).collect();
            if rows.len() <= i {
                rows.push((w[1].to_owned(), Default::default()));
            }
            for (col, x) in rows[i].1.iter_mut().zip(v) {
                col.push(x);
            }
        }
        if rep == 0 {
            for l in text.lines().filter(|l| l.starts_with("INFO ")) {
                println!("  {l}");
            }
        }
    }
    rows
}

#[test]
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
#[ignore = "timing harness: needs SC_LOGIC_FILES or SC_LOGIC_BLOCKED and a release build"]
fn recipe_time() {
    let abc = std::env::var("SC_LOGIC_ABC").ok();
    let reps: usize = std::env::var("SC_NET_REPS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(5);
    let imps = std::env::var("SC_NET_IMPS").unwrap_or_else(|_| "incaig".to_owned());
    for i in imps.split(',').filter(|i| !i.is_empty()) {
        assert!(
            ["incaig", "bitbody", "conv", "session", "emptyir"].contains(&i),
            "unknown implementation {i} in SC_NET_IMPS (incaig, bitbody, conv, session)"
        );
    }
    let load = || std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!("load average: {}", load().trim());
    for (name, f) in inputs() {
        let f = f.as_str();
        for imp in imps.split(',').filter(|i| !i.is_empty()) {
            println!("{name} {imp}: {reps} processes, median and spread");
            let mut totals = (0.0, 0.0);
            for (label, [wall, cpu, ands, peak]) in child_rows(imp, f, reps) {
                let (mut wall, mut cpu, mut ands, mut peak) = (wall, cpu, ands, peak);
                let spread = |v: &[f64]| {
                    v.iter().copied().fold(f64::MIN, f64::max)
                        - v.iter().copied().fold(f64::MAX, f64::min)
                };
                let (ws, cs, ps) = (spread(&wall), spread(&cpu), spread(&peak));
                let (w, c) = (median(&mut wall), median(&mut cpu));
                totals = (totals.0 + w, totals.1 + c);
                println!(
                    "  {label:<16} {w:9.4} s wall (spread {ws:.4}) {c:9.4} s cpu (spread {cs:.4})  ANDs {}  peak {} KiB (spread {ps})",
                    median(&mut ands),
                    median(&mut peak)
                );
            }
            println!(
                "  total {:.3} s wall {:.3} s cpu (sum of medians)",
                totals.0, totals.1
            );
        }
        if let Some(a) = &abc {
            let mut prev = abc_run(a, f, &["strash"]).1;
            let (mut wall, mut cpu) = (0.0, 0.0);
            for (i, c) in RECIPE_A_COMMANDS.iter().enumerate() {
                let mut cmds = vec!["strash"];
                cmds.extend_from_slice(&RECIPE_A_COMMANDS[..=i]);
                let (w, k) = abc_run(a, f, &cmds);
                println!("  abc {c:<16} {:7.3} s cpu", k - prev);
                cpu += k - prev;
                prev = k;
                wall = w;
            }
            println!("  total abc  {wall:.3} s wall (with the reader) {cpu:.3} s cpu");
            let mut cmds = vec!["strash"];
            cmds.extend_from_slice(&RECIPE_A_COMMANDS);
            println!("  peak RSS abc {} KiB", abc_peak_kib(a, f, &cmds));
        }
    }
    println!("load average: {}", load().trim());
}
