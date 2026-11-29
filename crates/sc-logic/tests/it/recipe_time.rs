//! Per-command wall time of `RECIPE_A` on AIGER files, against ABC when it is given.
//!
//! Ignored: run in a release build, `SC_LOGIC_FILES` a `:` separated list of AIGER files (job
//! files dumped by the `record` mode of `sc_fake_abc`, or the EPFL AIGs of `SC_EPFL`), and
//! optionally `SC_LOGIC_ABC` the ABC executable to time the same commands on the same files:
//!
//! `cargo nextest run --release -p sc-logic --run-ignored only recipe_time --no-capture`
//!
//! ABC is timed on the whole script in one process, less the process with the reader alone.

use sc_logic::prelude::*;
use std::process::Command;
use std::time::Instant;

use sc_logic::Xag;
use sc_logic::from_aig;
use sc_logic::recipe::{RECIPE_A_COMMANDS, command_owned};
use sc_logic::rwr::to_inc;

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
    let mut out: Vec<(String, String)> = std::env::var("SC_LOGIC_FILES")
        .unwrap_or_default()
        .split(':')
        .filter(|f| !f.is_empty())
        .map(|f| (f.to_string(), f.to_string()))
        .collect();
    let dir = std::env::var("SC_LOGIC_WORK")
        .map_or_else(|_| std::env::temp_dir(), std::path::PathBuf::from);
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
            sc_aiger::write(&aig, sc_aiger::Format::Binary).expect("write"),
        )
        .expect("write file");
        out.push((
            format!("blocked-{}-{}", v[0], v[1]),
            path.display().to_string(),
        ));
    }
    out
}

#[test]
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
#[ignore = "timing harness: needs SC_LOGIC_FILES or SC_LOGIC_BLOCKED and a release build"]
fn recipe_time() {
    let abc = std::env::var("SC_LOGIC_ABC").ok();
    println!(
        "load average: {}",
        std::fs::read_to_string("/proc/loadavg")
            .unwrap_or_default()
            .trim()
    );
    for (name, f) in inputs() {
        let f = f.as_str();
        let bytes = std::fs::read(f).expect("read file");
        let aig = sc_aiger::read(&bytes, f).expect("parse");
        let x: Xag = from_aig(&aig).expect("net");
        println!("{name}: {} ANDs in", x.num_gates());
        // One network through the whole script, as the passes hand it on.
        let mut cur = to_inc(&x).expect("net");
        drop((bytes, aig, x));
        let loaded = status_kib(std::process::id(), "VmRSS:").unwrap_or(0);
        // The peak counts from here, not from the generator and the readers before it.
        let _ = std::fs::write("/proc/self/clear_refs", "5");
        let (mut total, mut total_cpu) = (0.0, 0.0);
        let mut prev_abc = abc.as_ref().map_or(0.0, |a| abc_run(a, f, &["strash"]).1);
        let (mut abc_wall, mut abc_cpu) = (0.0, 0.0);
        for (i, c) in RECIPE_A_COMMANDS.iter().enumerate() {
            let (t, k) = (Instant::now(), thread_cpu());
            cur = command_owned(cur, c).expect("command");
            let (ours, cpu) = (t.elapsed().as_secs_f64(), thread_cpu() - k);
            total += ours;
            total_cpu += cpu;
            // ABC on the prefix up to this command: the CPU time of the command is the
            // difference of two runs, which holds under load where the wall time does not.
            let theirs = abc.as_ref().map(|a| {
                let mut cmds = vec!["strash"];
                cmds.extend_from_slice(&RECIPE_A_COMMANDS[..=i]);
                let (w, k) = abc_run(a, f, &cmds);
                let d = k - prev_abc;
                prev_abc = k;
                abc_wall = w;
                abc_cpu += d;
                d
            });
            println!(
                "  {c:<16} ours {ours:8.3} s wall {cpu:8.3} s cpu  abc {}  ANDs {}  peak {} KiB",
                theirs.map_or_else(|| "-".into(), |d| format!("{d:7.3} s cpu")),
                cur.num_ands(),
                peak_kib(std::process::id()).unwrap_or(0)
            );
        }
        println!("  total ours {total:.3} s wall {total_cpu:.3} s cpu");
        if let Some(a) = &abc {
            println!("  total abc  {abc_wall:.3} s wall (with the reader) {abc_cpu:.3} s cpu");
            let mut cmds = vec!["strash"];
            cmds.extend_from_slice(&RECIPE_A_COMMANDS);
            println!("  peak RSS abc {} KiB", abc_peak_kib(a, f, &cmds));
        }
        // The peak of the process: run one input for a number that is its own.
        println!(
            "  peak RSS ours {} KiB (the process from the loaded network on; {} KiB resident with the network alone)",
            peak_kib(std::process::id()).unwrap_or(0),
            loaded
        );
    }
}
