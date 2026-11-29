//! Per-command wall time of `RECIPE_A` on AIGER files, against ABC when it is given.
//!
//! Ignored: run in a release build, `SC_LOGIC_FILES` a `:` separated list of AIGER files (job
//! files dumped by the `record` mode of `sc_fake_abc`, or the EPFL AIGs of `SC_EPFL`), and
//! optionally `SC_LOGIC_ABC` the ABC executable to time the same commands on the same files:
//!
//! `cargo nextest run --release -p sc-logic --run-ignored only recipe_time --no-capture`
//!
//! ABC is timed on the whole script in one process, less the process with the reader alone.

use std::path::Path;
use std::process::Command;
use std::time::Instant;

use sc_logic::Xag;
use sc_logic::from_aig;
use sc_logic::recipe::{RECIPE_A_COMMANDS, command};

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

#[test]
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
#[ignore = "timing harness: needs SC_LOGIC_FILES and a release build"]
fn recipe_time() {
    let files = std::env::var("SC_LOGIC_FILES").expect("SC_LOGIC_FILES");
    let abc = std::env::var("SC_LOGIC_ABC").ok();
    for f in files.split(':').filter(|f| !f.is_empty()) {
        let bytes = std::fs::read(f).expect("read file");
        let aig = sc_aiger::read(&bytes, f).expect("parse");
        let mut cur: Xag = from_aig(&aig).expect("net");
        let name = Path::new(f)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        println!("{name}: {} ANDs in", cur.num_gates());
        let (mut total, mut total_cpu) = (0.0, 0.0);
        let mut prev_abc = abc.as_ref().map_or(0.0, |a| abc_run(a, f, &["strash"]).1);
        let (mut abc_wall, mut abc_cpu) = (0.0, 0.0);
        for (i, c) in RECIPE_A_COMMANDS.iter().enumerate() {
            let (t, k) = (Instant::now(), thread_cpu());
            cur = command(&cur, c).expect("command");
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
                "  {c:<16} ours {ours:8.3} s wall {cpu:8.3} s cpu  abc {}  ANDs {}",
                theirs.map_or_else(|| "-".into(), |d| format!("{d:7.3} s cpu")),
                cur.num_gates()
            );
        }
        if abc.is_some() {
            println!("  total abc  {abc_wall:.3} s wall (with the reader) {abc_cpu:.3} s cpu");
        }
        println!("  total ours {total:.3} s wall {total_cpu:.3} s cpu");
    }
}
