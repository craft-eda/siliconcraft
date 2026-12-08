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

#[allow(
    clippy::duplicate_mod,
    reason = "the function check of the case runner, shared by path"
)]
#[path = "../shared/case_checks.rs"]
pub(crate) mod case_checks;

use sc_bit::{BModuleId, BitIr, Lit};
use sc_db::Db;
use sc_kernel::Env;
use sc_logic::recipe::command_in;
use sc_logic::{BitNet, KernelPar, Storage};
use sc_synth::{BitSubject, ScriptCommand, run_script, run_script_serial};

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
            let f = sc_synth::StepFaults::default();
            if env_n("SC_CMD_SERIAL", 0) == 1 {
                run_script_serial(&mut env, &mut s, &[cmd], f).unwrap()
            } else {
                run_script(&mut env, &mut s, &[cmd], f).unwrap()
            }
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

/// The threads of this process that are running now, not counting the calling one.
fn running_threads() -> usize {
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    let own = std::fs::read_to_string("/proc/thread-self/stat").unwrap_or_default();
    let own_tid = own.split_whitespace().next().unwrap_or("").to_owned();
    dir.filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy() != own_tid)
        .filter(|e| {
            std::fs::read_to_string(e.path().join("stat"))
                .ok()
                .and_then(|s| s.rsplit(')').next().map(str::to_owned))
                .is_some_and(|rest| rest.trim_start().starts_with('R'))
        })
        .count()
}

/// The gates (AND and XOR rows) and the depth of the largest module.
fn gates_levels(ir: &mut BitIr) -> (usize, u32, String) {
    use sc_logic::Network;
    let mut best = (0usize, 0u32, String::new());
    for m in ir.modules() {
        let name = ir.module_name(m).to_owned();
        let (net, _) = BitNet::open_scratch_with(
            &mut *ir,
            m,
            &sc_bit::flat::Serial,
            sc_logic::Faults::default(),
        )
        .unwrap();
        let gates = (1..net.num_ids())
            .filter(|&n| net.gate_of(n).is_some())
            .count();
        if gates >= best.0 {
            best = (gates, sc_logic::depth(&net), name);
        }
    }
    best
}

/// One round of `g` on `t` with waves of `wave` roots.
fn go<'a, G: sc_pass::rewrite::Generator<sc_synth::rewrite::BitTarget<'a>>>(
    t: &mut sc_synth::rewrite::BitTarget<'a>,
    g: &G,
    wave: usize,
) -> sc_pass::rewrite::RoundOut<u32> {
    sc_pass::rewrite::run_round(
        t,
        g,
        &sc_api::live::Live::none(),
        None,
        &sc_pass::rewrite::RoundCfg { claim_wave: wave },
    )
    .unwrap()
}

/// `rewrite`, `refactor` or `resub` (`SC_CMD`, default `rewrite`; `rewrite -z` and `refactor -z`
/// too) on a Bit
/// IR text (`SC_CMD_BIT`), by the driver host (`SC_MODE=host`, default) or the
/// serial loop (`serial`), with the self-check off: gates and levels before and after, wall, CPU,
/// peak, the parallel efficiency and the share of the wall time in which at most one thread runs
/// (sampled every 2 ms from `/proc/self/task`). `SC_MODE=identity` runs the host at 1, 8 and 16
/// threads and compares the printed bodies; `SC_MODE=check` proves the result equal to the input
/// with `sc-check` (`bit_same_function`).
/// `SC_MODE=wave` runs `refactor` or `resub` with waves of `SC_WAVE` roots. `SC_MODE=serial_stats` is for `rewrite` only.
#[test]
#[ignore = "a measurement"]
#[allow(clippy::too_many_lines, reason = "one measurement with its modes")]
fn logic_host_measure() {
    let path = std::env::var("SC_CMD_BIT").expect("SC_CMD_BIT");
    let cmd_name = std::env::var("SC_CMD").unwrap_or_else(|_| "rewrite".to_owned());
    let cmd = ScriptCommand::parse(&cmd_name, None).unwrap();
    let mode = std::env::var("SC_MODE").unwrap_or_else(|_| "host".to_owned());
    let threads = env_n("SC_CMD_THREADS", 1);
    let text = std::fs::read_to_string(path).unwrap();
    let parsed = sc_synth::host::BitText::read(&text, "bit").unwrap();
    let design = parsed.db().snapshot().design.clone();
    let regions = design.dp_regions.clone();
    let subject = |ir: BitIr| BitSubject {
        ir,
        regions: regions.clone(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let run = |ir: BitIr, serial: bool, t: usize| {
        let mut s = subject(ir);
        let mut env = env(false);
        let f = sc_synth::StepFaults {
            ..sc_synth::StepFaults::default()
        };
        let rep = sc_kernel::run_at(t, || {
            if serial {
                run_script_serial(&mut env, &mut s, &[cmd], f).unwrap()
            } else {
                run_script(&mut env, &mut s, &[cmd], f).unwrap()
            }
        })
        .unwrap();
        (s.ir, rep)
    };
    if mode == "serial_stats" {
        let mut ir = parsed.ir.clone();
        let (_, _, name) = gates_levels(&mut ir);
        let m = ir
            .modules()
            .into_iter()
            .find(|&m| ir.module_name(m) == name)
            .unwrap();
        let (mut net, _) = BitNet::open_scratch_with(
            &mut ir,
            m,
            &sc_bit::flat::Serial,
            sc_logic::Faults::default(),
        )
        .unwrap();
        let st = sc_logic::rwr::rewrite_in(&mut net, sc_logic::rwr::RewriteParams::default());
        eprintln!("SERIALSTATS {st:?}");
        return;
    }
    if mode == "wave" {
        // `refactor` (`SC_CMD=refactor`, `refactor_z`) on the host with waves of `SC_WAVE` roots:
        // the gates and levels after, to separate the cost of the order of a wave
        use sc_logic::AigOps as _;
        let wave = env_n("SC_WAVE", 256);
        let mut ir = parsed.ir.clone();
        let (g0, d0, name) = gates_levels(&mut ir);
        let m = ir
            .modules()
            .into_iter()
            .find(|&m| ir.module_name(m) == name)
            .unwrap();
        let o = sc_kernel::run_at(threads, || {
            let mut t = sc_synth::rewrite::BitTarget::open(
                &mut ir,
                m,
                sc_synth::rewrite::BitCfg::default(),
                &[],
            )
            .unwrap();
            sc_logic::Edit::cleanup(t.net_mut());
            t.net_mut().start_reverse_levels();
            let mut t = t.without_cuts();
            let o = if cmd == ScriptCommand::Resub {
                let g = sc_synth::rewrite::ResubGen::new(sc_logic::resub::ResubParams::new(6, 2))
                    .unwrap();
                go(&mut t, &g, wave)
            } else {
                let params = if cmd == ScriptCommand::RefactorZ {
                    sc_logic::refactor::RefactorParams::zeros()
                } else {
                    sc_logic::refactor::RefactorParams::default()
                };
                let g = sc_synth::rewrite::RefactorGen::new(params).unwrap();
                go(&mut t, &g, wave)
            };
            t.finish().unwrap();
            o
        })
        .unwrap();
        let (g1, d1, _) = gates_levels(&mut ir);
        eprintln!(
            "WAVE wave={wave} cmd={cmd_name} gates {g0}->{g1} levels {d0}->{d1} windows={} proposed={} spliced={} conflicts={}",
            o.windows, o.proposed, o.spliced, o.conflicts
        );
        return;
    }
    if mode == "cut" {
        // `balance` of mockturtle with `SC_MT_CUT` leaves (default 4) on the module of the text
        let size = u8::try_from(env_n("SC_MT_CUT", 4)).unwrap();
        let mut ir = parsed.ir.clone();
        let (g0, d0, name) = gates_levels(&mut ir);
        let m = ir
            .modules()
            .into_iter()
            .find(|&m| ir.module_name(m) == name)
            .unwrap();
        let (t0, c0) = (Instant::now(), cpu_s());
        let st = sc_kernel::run_at(threads, || {
            let (mut net, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
            let st = sc_logic::mt_balance::mt_balance_in(
                &mut net,
                sc_logic::mt_balance::MtBalanceParams {
                    cut_size: size,
                    ..sc_logic::mt_balance::MtBalanceParams::default()
                },
            )
            .unwrap();
            net.commit_with(&KernelPar).unwrap();
            st
        })
        .unwrap();
        let (wall, cpu) = (t0.elapsed().as_secs_f64(), cpu_s() - c0);
        let (g1, d1, _) = gates_levels(&mut ir);
        eprintln!(
            "CUT size={size} threads={threads} gates {g0}->{g1} levels {d0}->{d1} wall_s={wall:.2} cpu_s={cpu:.2} cuts_tried={} nodes={}",
            st.cuts, st.nodes
        );
        return;
    }
    if mode == "check" {
        let (after, rep) = run(parsed.ir.clone(), false, threads);
        let t0 = Instant::now();
        let res = case_checks::bit_same_function(&parsed.ir, &after, false);
        eprintln!(
            "CHECK spliced={} result={res:?} wall_s={:.1}",
            rep.steps[0].spliced,
            t0.elapsed().as_secs_f64()
        );
        assert!(res.is_ok());
        return;
    }
    if mode == "identity" {
        let mut first = None;
        for t in [1, 8, 16] {
            let (ir, rep) = run(parsed.ir.clone(), false, t);
            let printed = sc_bit::text::print(&ir, &design);
            eprintln!(
                "IDENT threads={t} bytes={} spliced={} conflicts={}",
                printed.len(),
                rep.steps[0].spliced,
                rep.steps[0].conflicts
            );
            match &first {
                None => first = Some(printed),
                Some(f) => assert!(
                    *f == printed,
                    "the body at {t} threads differs from the one at 1"
                ),
            }
        }
        return;
    }
    let mut ir = parsed.ir.clone();
    let (g0, d0, name) = gates_levels(&mut ir);
    reset_peak();
    let start_kb = status_kb("VmRSS");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (low, all) = (
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
    );
    let sampler = {
        let (stop, low, all) = (stop.clone(), low.clone(), all.clone());
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let r = running_threads();
                all.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if r <= 1 {
                    low.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        })
    };
    let (t0, c0) = (Instant::now(), cpu_s());
    let (mut after, rep) = run(parsed.ir.clone(), mode == "serial", threads);
    let (wall, cpu) = (t0.elapsed().as_secs_f64(), cpu_s() - c0);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    sampler.join().unwrap();
    let peak_kb = status_kb("VmHWM").saturating_sub(start_kb);
    let (g1, d1, _) = gates_levels(&mut after);
    let (low, all) = (
        low.load(std::sync::atomic::Ordering::Relaxed),
        all.load(std::sync::atomic::Ordering::Relaxed),
    );
    let r = &rep.steps[0];
    eprintln!(
        "RESULT mode={mode} cmd={cmd_name} module={name} threads={threads} gates {g0}->{g1} levels {d0}->{d1} wall_s={wall:.2} cpu_s={cpu:.2} eff={:.2} one_thread_share={:.2} peak_above_start_kb={peak_kb} windows={} proposed={} spliced={} conflicts={} cuts_bad={} load={}",
        cpu / (wall * threads as f64),
        low as f64 / all.max(1) as f64,
        r.windows,
        r.proposed,
        r.spliced,
        r.conflicts,
        r.cuts_bad,
        std::fs::read_to_string("/proc/loadavg")
            .unwrap_or_default()
            .trim()
    );
}

/// The sweep of `fraig` on the module of a stored Bit IR text (`SC_SWEEP_IN`, the first module):
/// `SC_SWEEP_MODE` is `serial` (`fraig_in`) or `par` (`par_fraig_in`, the shards of the command),
/// `SC_CMD_THREADS` threads, `SC_SWEEP_CONFLICTS` the budget of a call (default the one of
/// `FraigParams`). One process for each row. Prints the gates, the counts, the CPU and wall time,
/// the efficiency (CPU over wall times threads), the share of the sampled wall time in which one
/// thread was busy, and the peak RSS.
///
/// `SC_SWEEP_IN=/build/ibexfull-sweep.sb SC_SWEEP_MODE=par SC_CMD_THREADS=16 cargo nextest run
/// -p sc-synth --release --run-ignored only --no-capture logic_sweep_peak`
#[test]
#[ignore = "a measurement, run by hand"]
fn logic_sweep_peak() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let path = std::env::var("SC_SWEEP_IN").expect("SC_SWEEP_IN");
    let mode = std::env::var("SC_SWEEP_MODE").unwrap_or_else(|_| "par".to_owned());
    let threads = env_n("SC_CMD_THREADS", 1);
    let mut fp = sc_logic::FraigParams::default();
    if let Some(c) = std::env::var("SC_SWEEP_CONFLICTS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        fp.conflicts = Some(c);
    }
    let text = std::fs::read_to_string(path).unwrap();
    let mut db = Db::new();
    let mut txn = db.begin();
    let mut ir = sc_bit::text::parse(&text, "in.sb", &mut txn).unwrap();
    drop(txn);
    let m = ir.modules()[0];
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let (mut net, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
    let before = net.num_ands();
    let tasks = || {
        let mut v: Vec<(String, u64)> = std::fs::read_dir("/proc/self/task")
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let t = e.file_name().to_string_lossy().into_owned();
                let ns = std::fs::read_to_string(format!("/proc/self/task/{t}/schedstat"))
                    .ok()?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()?;
                Some((t, ns))
            })
            .collect();
        v.sort();
        v
    };
    let rss0 = status_kb("VmRSS");
    reset_peak();
    let cpu0 = cpu_s();
    let finished = AtomicBool::new(false);
    let t0 = Instant::now();
    let (line, hist) = std::thread::scope(|sc| {
        let sampler = sc.spawn(|| {
            let mut hist = vec![0u32; 65];
            let mut last = tasks();
            while !finished.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
                let now = tasks();
                let busy = now
                    .iter()
                    .filter(|(id, ns)| {
                        last.iter()
                            .find(|(i, _)| i == id)
                            .is_some_and(|(_, o)| ns > o)
                    })
                    .count()
                    .saturating_sub(1);
                hist[busy.min(64)] += 1;
                last = now;
            }
            hist
        });
        let line = sc_kernel::run_at(threads, || {
            let job = sc_kernel::Job::default();
            if mode == "serial" {
                let st = sc_logic::fraig_in(&mut net, &fp, &job).unwrap();
                format!("{st:?}")
            } else {
                let mut p = sc_logic::ParParams {
                    fraig: fp,
                    ..sc_logic::ParParams::default()
                };
                if let Some(c) = std::env::var("SC_SWEEP_SHARD")
                    .ok()
                    .and_then(|v| v.parse().ok())
                {
                    p.shard_cost = c;
                }
                let st = sc_logic::par_fraig_in(&mut net, &p, &job).unwrap();
                format!("{st:?}")
            }
        })
        .unwrap();
        finished.store(true, Ordering::Relaxed);
        (line, sampler.join().unwrap())
    });
    let wall = t0.elapsed().as_secs_f64();
    let cpu = cpu_s() - cpu0;
    let active: u32 = hist[1..].iter().sum();
    eprintln!(
        "SWEEP mode={mode} threads={threads} gates {before} -> {} wall {wall:.2}s cpu {cpu:.2}s efficiency {:.2} one_thread_share {:.2} peak_above_start_mb {} load {}",
        net.num_ands(),
        cpu / (wall * threads as f64),
        f64::from(hist[1]) / f64::from(active.max(1)),
        status_kb("VmHWM").saturating_sub(rss0) / 1024,
        load.trim()
    );
    eprintln!("SWEEP {line}");
}

/// `&dc2` on the module of a stored Bit IR text (`SC_DC2_IN`, the first module): `SC_DC2_MODE` is
/// `serial` (`dc2_in` on the whole session) or `units` (`par_dc2_in`), `SC_CMD_THREADS` threads.
/// One process for each row. Prints the gates and the depth before and after, the units, the gates
/// of the largest unit, the time of the largest unit, the CPU and wall time, the efficiency, the
/// share of the sampled wall time in which one thread was busy, and the peak RSS.
///
/// `SC_DC2_IN=/build/ibexfull-sweep.sb SC_DC2_MODE=units SC_CMD_THREADS=16 cargo nextest run
/// -p sc-synth --release --features testing --run-ignored only --no-capture logic_dc2_units`
#[test]
#[ignore = "a measurement, run by hand"]
fn logic_dc2_units() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let path = std::env::var("SC_DC2_IN").expect("SC_DC2_IN");
    let mode = std::env::var("SC_DC2_MODE").unwrap_or_else(|_| "units".to_owned());
    let threads = env_n("SC_CMD_THREADS", 1);
    let text = std::fs::read_to_string(path).unwrap();
    let mut db = Db::new();
    let mut txn = db.begin();
    let mut ir = sc_bit::text::parse(&text, "in.sb", &mut txn).unwrap();
    drop(txn);
    let m = ir.modules()[0];
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let (mut net, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
    let before = net.num_ands();
    let depth0 = sc_logic::depth(&net);
    // the largest unit alone, serial: the serial share of the pass
    let big_t = Instant::now();
    let big_ands = sc_logic::dc2_units::run_largest_unit(&net, sc_logic::dar::Dc2Params::default())
        .unwrap()
        .ands
        .len();
    let big_s = big_t.elapsed().as_secs_f64();
    let tasks = || {
        let mut v: Vec<(String, u64)> = std::fs::read_dir("/proc/self/task")
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let t = e.file_name().to_string_lossy().into_owned();
                let ns = std::fs::read_to_string(format!("/proc/self/task/{t}/schedstat"))
                    .ok()?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()?;
                Some((t, ns))
            })
            .collect();
        v.sort();
        v
    };
    let rss0 = status_kb("VmRSS");
    reset_peak();
    let cpu0 = cpu_s();
    let finished = AtomicBool::new(false);
    let t0 = Instant::now();
    let (line, hist) = std::thread::scope(|sc| {
        let sampler = sc.spawn(|| {
            let mut hist = vec![0u32; 65];
            let mut last = tasks();
            while !finished.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
                let now = tasks();
                let busy = now
                    .iter()
                    .filter(|(id, ns)| {
                        last.iter()
                            .find(|(i, _)| i == id)
                            .is_some_and(|(_, o)| ns > o)
                    })
                    .count()
                    .saturating_sub(1);
                hist[busy.min(64)] += 1;
                last = now;
            }
            hist
        });
        let line = sc_kernel::run_at(threads, || {
            let job = sc_kernel::Job::default();
            if mode == "serial" {
                sc_logic::dar::dc2_in(&mut net, sc_logic::dar::Dc2Params::default());
                String::new()
            } else {
                let st = sc_logic::dc2_units::par_dc2_in(
                    &mut net,
                    sc_logic::dar::Dc2Params::default(),
                    &job,
                )
                .unwrap();
                format!("{st:?}")
            }
        })
        .unwrap();
        finished.store(true, Ordering::Relaxed);
        (line, sampler.join().unwrap())
    });
    let wall = t0.elapsed().as_secs_f64();
    let cpu = cpu_s() - cpu0;
    let active: u32 = hist[1..].iter().sum();
    eprintln!(
        "DC2 mode={mode} threads={threads} gates {before} -> {} levels {depth0} -> {} wall {wall:.2}s cpu {cpu:.2}s efficiency {:.2} one_thread_share {:.2} peak_above_start_mb {} load {}",
        net.num_ands(),
        sc_logic::depth(&net),
        cpu / (wall * threads as f64),
        f64::from(hist[1]) / f64::from(active.max(1)),
        status_kb("VmHWM").saturating_sub(rss0) / 1024,
        load.trim()
    );
    eprintln!("DC2 {line}");
    eprintln!(
        "DC2 largest unit alone: answer {big_ands} gates, {big_s:.2}s, share of this run's wall {:.2}",
        big_s / wall
    );
}

/// The function of the command `dc2` on the module of a stored Bit IR text (`SC_DC2_IN`): the
/// command runs through the pass with the self-check on (`run.self_check`), `SC_CMD_THREADS`
/// threads (default 8); the result is committed and compacted by the pass, opened again as a
/// session (a loop is refused there, `BIT0103`) and proved equal to the input with `sc-check`
/// (`bit_same_function`). Prints the verdict and the time of each step.
///
/// `SC_DC2_IN=/build/cva6-sweep.sb cargo nextest run -p sc-synth --release --features testing
/// --run-ignored only --no-capture logic_dc2_check`
#[test]
#[ignore = "a measurement, run by hand"]
fn logic_dc2_check() {
    let path = std::env::var("SC_DC2_IN").expect("SC_DC2_IN");
    let threads = env_n("SC_CMD_THREADS", 8);
    let text = std::fs::read_to_string(path).unwrap();
    let parsed = sc_synth::host::BitText::read(&text, "bit").unwrap();
    let design = parsed.db().snapshot().design.clone();
    let mut s = BitSubject {
        ir: parsed.ir.clone(),
        regions: design.dp_regions.clone(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let mut e = env(true);
    let t0 = Instant::now();
    let rep = sc_kernel::run_at(threads, || {
        run_script(
            &mut e,
            &mut s,
            &[ScriptCommand::Dc2],
            sc_synth::StepFaults::default(),
        )
    })
    .unwrap()
    .unwrap();
    let run_s = t0.elapsed().as_secs_f64();
    let step = &rep.steps[0];
    eprintln!(
        "CHECKRUN threads={threads} self_check=on wall_s={run_s:.1} units={} unit_gates={} largest_unit={} retried={}",
        step.units, step.unit_gates, step.largest_unit, step.units_retried
    );
    let t1 = Instant::now();
    let mut after = s.ir.clone();
    let mut reopened = Vec::new();
    for m in after.modules() {
        let r = BitNet::open(&mut after, m, &KernelPar).map(|_| ());
        reopened.push(r.map_err(|d| format!("{}: {}", d.code().as_str(), d.message)));
    }
    eprintln!(
        "REOPEN result={reopened:?} wall_s={:.1}",
        t1.elapsed().as_secs_f64()
    );
    let t2 = Instant::now();
    let res = case_checks::bit_same_function(&parsed.ir, &s.ir, false);
    eprintln!(
        "SCCHECK verdict={res:?} wall_s={:.1}",
        t2.elapsed().as_secs_f64()
    );
    assert!(reopened.iter().all(Result::is_ok), "{reopened:?}");
    assert!(res.is_ok(), "{res:?}");
}

/// The time of the scans of a step on the largest module of a stored Bit IR text (`SC_CMD_BIT`):
/// `cleanup`, `start_reverse_levels`, `aig_dup_dfs` (a rebuild in place, which ends in
/// `commit_rebuild`) and `renumber` (the permute), each on a fresh session, at the threads of
/// `SC_SCAN_THREADS` (default `1,8,16`), the median of `SC_SCAN_REPS` runs (default 5), wall
/// time in milliseconds with the load average of the start.
///
/// `SC_CMD_BIT=/build/ibexfull-sweep.sb cargo nextest run -p sc-synth --release --run-ignored only
/// --no-capture logic_scan_times`
#[test]
#[ignore = "a measurement"]
fn logic_scan_times() {
    use sc_logic::{AigOps, AigPackage, Edit};
    let path = std::env::var("SC_CMD_BIT").expect("SC_CMD_BIT");
    let text = std::fs::read_to_string(path).unwrap();
    let parsed = sc_synth::host::BitText::read(&text, "bit").unwrap();
    let mut ir = parsed.ir.clone();
    let (gates, levels, name) = gates_levels(&mut ir);
    let m = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == name)
        .unwrap();
    let reps = env_n("SC_SCAN_REPS", 5);
    let threads: Vec<usize> = std::env::var("SC_SCAN_THREADS")
        .unwrap_or_else(|_| "1,8,16".to_owned())
        .split(',')
        .filter_map(|t| t.parse().ok())
        .collect();
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    for t in threads {
        let mut rows: Vec<(&str, Vec<f64>)> =
            ["cleanup", "reverse_levels", "aig_dup_dfs", "renumber"]
                .into_iter()
                .map(|n| (n, Vec::new()))
                .collect();
        for _ in 0..reps {
            let mut copy = ir.clone();
            copy.unshare();
            sc_kernel::run_at(t, || {
                let (mut net, _) = BitNet::open_scratch_with(
                    &mut copy,
                    m,
                    &sc_bit::flat::Serial,
                    sc_logic::Faults::default(),
                )
                .unwrap();
                let mut time = |k: usize, f: &mut dyn FnMut(&mut BitNet<&mut BitIr>)| {
                    let t0 = Instant::now();
                    f(&mut net);
                    rows[k].1.push(t0.elapsed().as_secs_f64() * 1e3);
                };
                time(0, &mut |n| n.cleanup());
                time(1, &mut |n| n.start_reverse_levels());
                time(2, &mut |n| n.aig_dup_dfs());
                time(3, &mut |n| n.renumber());
            })
            .unwrap();
        }
        for (n, v) in &mut rows {
            v.sort_by(f64::total_cmp);
            eprintln!(
                "SCAN {n} threads={t} gates={gates} levels={levels} median_ms={:.2} min_ms={:.2} load={}",
                v[v.len() / 2],
                v[0],
                load.trim()
            );
        }
    }
}

/// One row of the rewrite or refactor step of `&dc2` (`rw`, `rwz`, `rf` or `rfz` of `Dar_ManCompress2`) on the module of a
/// stored Bit IR text (`SC_DAR_IN`, the first module), at the state before step `SC_DAR_STEP`
/// (1 to 8 but 3 and 6; the steps before it run serially and are not timed; the state is written to
/// `SC_DAR_STATE` when the file is missing and read from it when it is there).
/// `SC_DAR_MODE` is `serial` (`dar_rewrite_with`, the loop of ABC), `variant` (the loop with the
/// session `replace`, no visit of the first new gate), `host` (the driver host, bank, waves of
/// 256) or `ladder` (the host with every switch on). `SC_CMD_THREADS` threads. One process for
/// each row. Prints gates and levels after the step and after the copy in the order of a walk from
/// the outputs, wall and CPU time, efficiency, the share of the sampled wall time with one thread
/// busy, the peak RSS above the start and the counters of the round.
///
/// `SC_DAR_IN=/build/ibexfull-sweep.sb SC_DAR_STEP=1 SC_DAR_MODE=host SC_CMD_THREADS=16 cargo
/// nextest run -p sc-synth --release --features testing --run-ignored only --no-capture
/// logic_dar_rw`
#[test]
#[ignore = "a measurement, run by hand"]
#[allow(clippy::too_many_lines, reason = "one measurement with its modes")]
fn logic_dar_rw() {
    use super::dar_host::{
        SCRIPT, Switches, VARIANT, host_refactor_step, host_step, prepare, serial_refactor_step,
        serial_step,
    };
    use sc_logic::dar::{DarStep, RwrParams, SerialOpts};
    use sc_logic::dar_refactor::RefactorParams as RefParams;
    use std::sync::atomic::{AtomicBool, Ordering};
    let path = std::env::var("SC_DAR_IN").expect("SC_DAR_IN");
    let mode = std::env::var("SC_DAR_MODE").unwrap_or_else(|_| "host".to_owned());
    let k = env_n("SC_DAR_STEP", 1);
    let threads = env_n("SC_CMD_THREADS", 1);
    let state = std::env::var("SC_DAR_STATE").ok();
    let text = match state
        .as_deref()
        .filter(|p| std::path::Path::new(p).exists())
    {
        Some(p) => std::fs::read_to_string(p).unwrap(),
        None => std::fs::read_to_string(&path).unwrap(),
    };
    let mut db = Db::new();
    let mut txn = db.begin();
    let mut ir = sc_bit::text::parse(&text, "in.sb", &mut txn).unwrap();
    drop(txn);
    let m = ir.modules()[0];
    if state
        .as_deref()
        .is_some_and(|p| !std::path::Path::new(p).exists())
    {
        prepare(&mut ir, m, k);
        let design = Db::new().snapshot().design;
        std::fs::write(state.unwrap(), sc_bit::text::print(&ir, &design)).unwrap();
        eprintln!("DAR state of step {k} written");
        return;
    }
    let (step, level, zeros) = SCRIPT[k - 1];
    let refactor = step == DarStep::Refactor;
    let p = RwrParams {
        update_level: level,
        use_zeros: zeros,
    };
    let rp = RefParams {
        update_level: level,
        use_zeros: zeros,
    };
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let tasks = || {
        let mut v: Vec<(String, u64)> = std::fs::read_dir("/proc/self/task")
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let t = e.file_name().to_string_lossy().into_owned();
                let ns = std::fs::read_to_string(format!("/proc/self/task/{t}/schedstat"))
                    .ok()?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()?;
                Some((t, ns))
            })
            .collect();
        v.sort();
        v
    };
    let before = {
        let (net, _) = BitNet::open_scratch_with(
            &mut ir,
            m,
            &sc_bit::flat::Serial,
            sc_logic::Faults::default(),
        )
        .unwrap();
        (net.num_ands(), sc_logic::depth(&net))
    };
    let rss0 = status_kb("VmRSS");
    reset_peak();
    let cpu0 = cpu_s();
    let finished = AtomicBool::new(false);
    let t0 = Instant::now();
    let (line, hist) = std::thread::scope(|sc| {
        let sampler = sc.spawn(|| {
            let mut hist = vec![0u32; 65];
            let mut last = tasks();
            while !finished.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
                let now = tasks();
                let busy = now
                    .iter()
                    .filter(|(id, ns)| {
                        last.iter()
                            .find(|(i, _)| i == id)
                            .is_some_and(|(_, o)| ns > o)
                    })
                    .count()
                    .saturating_sub(1);
                hist[busy.min(64)] += 1;
                last = now;
            }
            hist
        });
        let line = sc_kernel::run_at(threads, || {
            // `ladder` is the host with every switch on; `ladder_a`, `ladder_b` and `ladder_f` turn
            // one departure back on (waves of 256, the bank, sites by level), `variant_i` is the
            // serial variant that visits the first new gate
            let mut sw = Switches::ALL;
            match mode.as_str() {
                "ladder_a" => sw.wave_one = false,
                "ladder_b" => sw.lazy_sets = None,
                "ladder_f" => sw.by_id = false,
                "ladder" | "variant" | "variant_i" => {}
                _ => {
                    sw = Switches {
                        wave_one: false,
                        lazy_sets: None,
                        by_id: false,
                    };
                }
            }
            if mode == "serial" || mode.starts_with("variant") {
                let o = match mode.as_str() {
                    "serial" => SerialOpts::default(),
                    "variant_i" => SerialOpts {
                        visit_first_new: true,
                        ..VARIANT
                    },
                    _ => VARIANT,
                };
                if refactor {
                    let net = serial_refactor_step(&mut ir, m, rp, o);
                    (String::new(), (net.num_ands(), sc_logic::depth(&net)))
                } else {
                    let net = serial_step(&mut ir, m, p, o);
                    (String::new(), (net.num_ands(), sc_logic::depth(&net)))
                }
            } else {
                let (net, out) = if refactor {
                    host_refactor_step(&mut ir, m, rp, sw)
                } else {
                    host_step(&mut ir, m, p, sw)
                };
                (
                    format!(
                        "windows={} proposed={} spliced={} conflicts={} cycles={} refused_at_splice={}",
                        out.windows,
                        out.proposed,
                        out.spliced,
                        out.conflicts,
                        out.cycles,
                        out.refused_at_splice
                    ),
                    (net.num_ands(), sc_logic::depth(&net)),
                )
            }
        })
        .unwrap();
        finished.store(true, Ordering::Relaxed);
        (line, sampler.join().unwrap())
    });
    let wall = t0.elapsed().as_secs_f64();
    let cpu = cpu_s() - cpu0;
    let active: u32 = hist[1..].iter().sum();
    eprintln!(
        "DAR step={k} mode={mode} threads={threads} gates {} -> {} (after copy) levels {} -> {} wall {wall:.2}s cpu {cpu:.2}s efficiency {:.2} one_thread_share {:.2} peak_above_start_mb {} load {}",
        before.0,
        line.1.0,
        before.1,
        line.1.1,
        cpu / (wall * threads as f64),
        f64::from(hist[1]) / f64::from(active.max(1)),
        status_kb("VmHWM").saturating_sub(rss0) / 1024,
        load.trim()
    );
    eprintln!("DAR {}", line.0);
}

/// The time of each part of one refactor step on the host (`SC_DAR_STATE` of the step `SC_DAR_STEP`,
/// 2 or 7, written by `logic_dar_rw`): the phases the round opens through `Live::phase`, summed
/// by name. A wrapper of the target and of the generator opens a phase around the serial parts
/// (`seeds`, `prepare`, `closes_cycle`, `splice`), the engine opens `rewrite` around the parallel
/// decisions; what is left of the round is the claims and the sort of the seeds. The wrapper only
/// delegates. `SC_CMD_THREADS` threads.
#[test]
#[ignore = "a measurement, run by hand"]
#[allow(clippy::too_many_lines, reason = "one measurement with its wrappers")]
fn logic_dar_phases() {
    use super::dar_host::SCRIPT;
    use sc_api::live::Live;
    use sc_pass::rewrite::{
        Edits, Fail, Footprint, Gain, Generator, Layout, Phases, Priority, RoundCfg, Seeding,
        Target, run_round,
    };
    use sc_synth::rewrite::{BitCfg, BitRepl, BitTarget, BitWindow, DarRefactorGen};
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::layer::SubscriberExt as _;

    #[derive(Default)]
    struct Sum(Arc<Mutex<BTreeMap<String, (f64, u64)>>>);
    struct Start(Instant, String);
    #[derive(Default)]
    struct Pick(String);
    impl tracing::field::Visit for Pick {
        fn record_str(&mut self, f: &tracing::field::Field, v: &str) {
            if f.name() == "name" {
                v.clone_into(&mut self.0);
            }
        }
        fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
            if f.name() == "name" {
                self.0 = format!("{v:?}");
            }
        }
    }
    impl<S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>>
        tracing_subscriber::Layer<S> for Sum
    {
        fn on_new_span(
            &self,
            attrs: &tracing::span::Attributes<'_>,
            id: &tracing::span::Id,
            ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            if attrs.metadata().name() != "phase" {
                return;
            }
            let mut pick = Pick::default();
            attrs.record(&mut pick);
            if let Some(span) = ctx.span(id) {
                span.extensions_mut().insert(Start(Instant::now(), pick.0));
            }
        }
        fn on_close(&self, id: tracing::span::Id, ctx: tracing_subscriber::layer::Context<'_, S>) {
            let Some(span) = ctx.span(&id) else { return };
            let Some(s) = span.extensions_mut().remove::<Start>() else {
                return;
            };
            let mut m = self.0.lock().unwrap();
            let e = m.entry(s.1).or_default();
            e.0 += s.0.elapsed().as_secs_f64();
            e.1 += 1;
        }
    }

    struct Timed<'l, T>(T, &'l Live);
    impl<T: Target> Target for Timed<'_, T> {
        type Site = T::Site;
        type Window = T::Window;
        type Replacement = T::Replacement;
        type Spliced = T::Spliced;
        fn prepare(
            &mut self,
            first: usize,
            sites: &[Self::Site],
        ) -> Result<Vec<Option<Self::Window>>, Fail> {
            let _p = self.1.phase("prepare");
            self.0.prepare(first, sites)
        }
        fn splice(
            &mut self,
            w: &Self::Window,
            r: Self::Replacement,
        ) -> Result<Option<Self::Spliced>, Fail> {
            let _p = self.1.phase("splice");
            self.0.splice(w, r)
        }
        fn closes_cycle(&self, w: &Self::Window, r: &Self::Replacement) -> bool {
            let _p = self.1.phase("closes_cycle");
            self.0.closes_cycle(w, r)
        }
        fn splices_in_place(&self) -> bool {
            self.0.splices_in_place()
        }
        fn end_round(&mut self) -> Result<(), Fail> {
            self.0.end_round()
        }
        fn edits(&self, s: &Self::Spliced, into: &mut Edits) {
            self.0.edits(s, into);
        }
        fn readers(&self, node: u32, out: &mut Vec<u32>) {
            self.0.readers(node, out);
        }
        fn site_of(&self, node: u32) -> Option<Self::Site> {
            self.0.site_of(node)
        }
    }
    struct TimedGen<'l, G>(G, &'l Live);
    impl<'a, 'l> Generator<Timed<'l, BitTarget<'a>>> for TimedGen<'l, DarRefactorGen> {
        fn layout(&self) -> Layout {
            self.0.layout()
        }
        fn seeding(&self) -> Seeding {
            self.0.seeding()
        }
        fn phases(&self) -> Phases {
            Generator::<BitTarget<'a>>::phases(&self.0)
        }
        fn checks(&self) -> bool {
            false
        }
        fn seeds(
            &self,
            t: &mut Timed<'l, BitTarget<'a>>,
            dirty: Option<&[u32]>,
        ) -> Result<Vec<(u32, Priority)>, Fail> {
            let _p = self.1.phase("seeds");
            self.0.seeds(&mut t.0, dirty)
        }
        fn rewrite(
            &self,
            t: &Timed<'l, BitTarget<'a>>,
            w: &BitWindow,
        ) -> Result<Option<(BitRepl, Gain)>, sc_api::diag::Diagnostic> {
            self.0.rewrite(&t.0, w)
        }
        fn footprint(&self, w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
            self.0.footprint(w, r, into);
        }
    }

    let k = env_n("SC_DAR_STEP", 2);
    let threads = env_n("SC_CMD_THREADS", 1);
    let text =
        std::fs::read_to_string(std::env::var("SC_DAR_STATE").expect("SC_DAR_STATE")).unwrap();
    let mut db = Db::new();
    let mut txn = db.begin();
    let mut ir = sc_bit::text::parse(&text, "in.sb", &mut txn).unwrap();
    drop(txn);
    let m = ir.modules()[0];
    let (_, level, zeros) = SCRIPT[k - 1];
    let p = sc_logic::dar_refactor::RefactorParams {
        update_level: level,
        use_zeros: zeros,
    };
    let sum = Sum::default();
    let table = sum.0.clone();
    let sub = tracing_subscriber::registry().with(sum);
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let t0 = Instant::now();
    let cpu0 = cpu_s();
    let (wall, spliced) = {
        sc_kernel::run_at(threads, || {
            // the round runs on this thread: the phases open here
            let _g = tracing::subscriber::set_default(sub);
            let live = Live::for_step(
                1,
                "dar".to_owned(),
                "dc2",
                &[
                    "seeds",
                    "prepare",
                    "rewrite",
                    "closes_cycle",
                    "splice",
                    "round",
                ],
                &[],
                &[],
            );
            let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
            sc_logic::Edit::cleanup(t.net_mut());
            sc_logic::AigOps::start_reverse_levels(t.net_mut());
            let t = t.without_cuts();
            let mut t = Timed(t, &live);
            let g = TimedGen(DarRefactorGen::new(p), &live);
            let r0 = Instant::now();
            let out = {
                let _r = live.phase("round");
                run_round(&mut t, &g, &live, None, &RoundCfg::default()).unwrap()
            };
            (r0.elapsed().as_secs_f64(), out.spliced)
        })
        .unwrap()
    };
    let cpu = cpu_s() - cpu0;
    eprintln!(
        "DARPH step={k} threads={threads} total {:.2}s round {wall:.2}s cpu {cpu:.2}s spliced {spliced} load {}",
        t0.elapsed().as_secs_f64(),
        load.trim()
    );
    for (n, (secs, calls)) in table.lock().unwrap().iter() {
        eprintln!("DARPH phase {n:14} {secs:8.3}s  calls {calls}");
    }
}
