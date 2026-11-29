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

fn abc_wall(abc: &str, file: &str, cmds: &[&str]) -> f64 {
    let mut script = format!("read_aiger {file}");
    for c in cmds {
        script.push_str("; ");
        script.push_str(c);
    }
    let t = Instant::now();
    let st = Command::new(abc)
        .arg("-c")
        .arg(&script)
        .output()
        .expect("run abc");
    assert!(st.status.success(), "abc failed on `{script}`");
    t.elapsed().as_secs_f64()
}

#[test]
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
        let mut total = 0.0;
        for c in RECIPE_A_COMMANDS {
            let t = Instant::now();
            cur = command(&cur, c).expect("command");
            let ours = t.elapsed().as_secs_f64();
            total += ours;
            println!("  {c:<16} ours {ours:8.3} s  ANDs {}", cur.num_gates());
        }
        if let Some(a) = &abc {
            // The whole script in one process, as the worker runs it, less the reader alone.
            let mut cmds = vec!["strash"];
            cmds.extend_from_slice(&RECIPE_A_COMMANDS);
            let theirs = abc_wall(a, f, &cmds) - abc_wall(a, f, &["strash"]);
            println!("  total abc  {theirs:.3} s");
        }
        println!("  total ours {total:.3} s");
    }
}
