//! Time and peak memory of one command pass on the stored body (ignored, a measurement).
//!
//! The harness builds seeded random XAG modules (shared cones, every gate live) and measures
//! with `/proc/self/status` (`VmHWM` reset by `clear_refs` before each part). Memory does not
//! depend on the profile; run it in the dev profile of the repository (optimised, `opt-level` 1),
//! which is what the page "Logic optimisation" states. Run one process for each row so that the
//! peaks do not mix: the first run of a process is the clean figure, later runs reuse memory that
//! the allocator kept.
//!
//! `logic_command_peak`: the whole pass through the runner on one module of `SC_CMD_GATES` gates
//! (default 300000), command `SC_CMD` (default `balance`), `SC_CMD_THREADS` threads (default 1),
//! the self-check on with `SC_CMD_CHECK=1` (the default of the flow) and off with 0.
//!
//! `logic_command_parts`: the parts of the peak on a module of `SC_CMD_GATES` gates: the session
//! arrays (the open), the command (the cut store of `rewrite`), the write of the commit, the
//! compaction (its lists), what stays resident because the copy that the runner keeps for the
//! undo shares columns that were written, and the same run on the small module of a design that
//! also holds a large one (`SC_SCENARIO=small_in_big`, `SC_BIG_GATES` gates in the large module,
//! `SC_CMD_GATES` in the small one) against the small module alone (`small_alone`).
//!
//! `SC_CMD_THREADS=8 cargo nextest run -p sc-synth --run-ignored only --no-capture
//! logic_command_peak`

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::print_stderr,
    clippy::many_single_char_names,
    clippy::verbose_bit_mask,
    clippy::disallowed_methods,
    reason = "a measurement harness, run by hand"
)]

use std::time::Instant;

use sc_bit::{BModuleId, BitIr, Lit};
use sc_db::Db;
use sc_kernel::Env;
use sc_logic::recipe::command_in;
use sc_logic::{BitNet, KernelPar};
use sc_synth::{BitSubject, ScriptCommand, run_script};

fn status_kb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

fn reset_peak() {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

fn cpu_s() -> f64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let f: Vec<&str> = s
        .rsplit(')')
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect();
    let t = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    (t(11) + t(12)) / 100.0
}

fn env_n(k: &str, d: usize) -> usize {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}

/// Adds the module `name` of `gates` gates to `ir`.
fn add_module(ir: &mut BitIr, name: &str, gates: u32) -> BModuleId {
    let mut x = 0x9E37_79B9_7F4A_7C15u64 ^ u64::from(gates);
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let m = ir.add_module(name);
    let mut pool: Vec<Lit> = (0..64)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    let mut read = vec![false; pool.len()];
    for _ in 0..gates {
        let n = pool.len() as u64;
        // operands near the end make deep, shared cones
        let near = |v: u64| (n - 1 - (v % n.min(2000))) as usize;
        let (ia, ib) = (near(next()), (next() % n) as usize);
        let (mut a, mut b) = (pool[ia], pool[ib]);
        if next() & 1 == 1 {
            a = a.not();
        }
        if next() & 3 == 0 {
            b = b.not();
        }
        if a.node() == b.node() {
            continue;
        }
        let g = if next() % 7 == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        read[ia] = true;
        read[ib] = true;
        pool.push(g);
        read.push(false);
    }
    // every gate that nothing reads is an output, so the whole module is live
    let mut o = 0;
    for (i, &l) in pool.iter().enumerate() {
        if !read[i] && i >= 64 {
            ir.add_output(m, &format!("o{o}"), 0, l).unwrap();
            o += 1;
        }
    }
    m
}

fn env(check: bool) -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.knobs.insert(
        "run.self_check".into(),
        sc_api::knob::KnobValue::Bool(check),
    );
    env
}

#[test]
#[ignore = "a measurement"]
fn logic_command_peak() {
    let gates = env_n("SC_CMD_GATES", 300_000) as u32;
    let threads = env_n("SC_CMD_THREADS", 1);
    let reps = env_n("SC_CMD_REPS", 3);
    let check = env_n("SC_CMD_CHECK", 1) == 1;
    let name = std::env::var("SC_CMD").unwrap_or_else(|_| "balance".to_owned());
    let cmd = ScriptCommand::parse(&name, Some(3000)).unwrap();
    let before_build = status_kb("VmRSS");
    let mut ir = BitIr::new();
    add_module(&mut ir, "top", gates);
    let module_kb = status_kb("VmRSS").saturating_sub(before_build);
    let rows = ir.node_count();
    let mut db = Db::new();
    let _ = db.begin();
    let mut env = env(check);
    let subject = BitSubject {
        ir,
        regions: db.snapshot().design.dp_regions.clone(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    for rep in 0..reps {
        let mut s = subject.clone();
        reset_peak();
        let start_kb = status_kb("VmRSS");
        let (t0, c0) = (Instant::now(), cpu_s());
        let rep_out = sc_kernel::run_at(threads, || {
            run_script(&mut env, &mut s, &[cmd], sc_synth::StepFaults::default()).unwrap()
        })
        .unwrap();
        let (wall, cpu) = (t0.elapsed().as_secs_f64(), cpu_s() - c0);
        let peak_kb = status_kb("VmHWM").saturating_sub(start_kb);
        eprintln!(
            "REP {rep} cmd={name} check={check} rows={rows} module_kb={module_kb} threads={threads} peak_above_start_kb={peak_kb} ratio={:.2} wall_s={wall:.2} cpu_s={cpu:.2} eff={:.2} rows_dropped={} load={}",
            peak_kb as f64 / module_kb.max(1) as f64,
            cpu / (wall * threads as f64),
            rep_out.steps[0].rows_dropped,
            load.trim()
        );
    }
}

/// The parts of the peak of one command on one module, in the order the pass does them.
#[test]
#[ignore = "a measurement"]
fn logic_command_parts() {
    let gates = env_n("SC_CMD_GATES", 300_000) as u32;
    let big = env_n("SC_BIG_GATES", 300_000) as u32;
    let threads = env_n("SC_CMD_THREADS", 1);
    let scenario = std::env::var("SC_SCENARIO").unwrap_or_else(|_| "alone".to_owned());
    let name = std::env::var("SC_CMD").unwrap_or_else(|_| "balance".to_owned());
    let text = ScriptCommand::parse(&name, Some(3000)).unwrap().text();
    let mut ir = BitIr::new();
    if scenario == "small_in_big" {
        add_module(&mut ir, "big", big);
    }
    let rss_before = status_kb("VmRSS");
    let m = add_module(&mut ir, "target", gates);
    let module_kb = status_kb("VmRSS").saturating_sub(rss_before);
    let design_kb = status_kb("VmRSS");
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    sc_kernel::run_at(threads, || {
        // the copy that the runner keeps for the undo: columns shared until written
        let saved = ir.clone();
        let base = status_kb("VmRSS");
        let part = |what: &str, kb: u64| eprintln!("PART {what} {kb}");
        reset_peak();
        let (mut net, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
        part("session_open", status_kb("VmHWM").saturating_sub(base));
        let after_open = status_kb("VmRSS");
        reset_peak();
        command_in(&mut net, text).unwrap();
        part("command", status_kb("VmHWM").saturating_sub(after_open));
        let after_cmd = status_kb("VmRSS");
        reset_peak();
        let mut at_hook = (0, 0);
        let _ = net
            .commit_compact_hooked(&KernelPar, |_, _| {
                at_hook = (status_kb("VmHWM"), status_kb("VmRSS"));
                Ok(())
            })
            .unwrap();
        let end = status_kb("VmHWM");
        part("commit_write", at_hook.0.saturating_sub(after_cmd));
        part("compaction", end.saturating_sub(at_hook.1));
        let after = status_kb("VmRSS");
        eprintln!(
            "STATE scenario={scenario} cmd={name} threads={threads} module_kb={module_kb} design_kb={design_kb} rss_after_commit_with_undo_copy_above_base_kb={} load={}",
            after.saturating_sub(base),
            load.trim()
        );
        drop(saved);
        eprintln!(
            "STATE rss_after_dropping_undo_copy_above_base_kb={}",
            status_kb("VmRSS").saturating_sub(base)
        );
    })
    .unwrap();
}
