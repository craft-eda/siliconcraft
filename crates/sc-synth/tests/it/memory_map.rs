//! The pass `memory_map` and its row check: what text cannot say (the codes with their messages,
//! the budget of the row check, the replay of a model, the thread count over a large memory, the
//! skip of a design with no memory). The one-rule cases are in `tests/passes/memory_map/`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "tests; n rows of w bits, a the address"
)]

use craft_api::diag::Diagnostic;
use craft_kernel::run_at;
use craft_pass::{Check as _, Pass as _, Subject as _, run_pass};
use craft_word::OpKind;
use sc_synth::host::{WordText, host_env};
use sc_synth::{
    MemoryMap, MemoryMapCfg, MemoryMapFault, MemoryMapRefinement, RowHooks, WordSubject,
};

/// A memory of `n` rows of `w` bits with `ports` write ports (a full mask, a byte mask and a
/// computed mask in turn) and two read ports.
pub fn memory(n: u32, w: u32, aw: u32, ports: u32) -> String {
    let kinds: Vec<char> = (0..ports)
        .map(|p| ['f', 'b', 'k'][(p % 3) as usize])
        .collect();
    memory_with(n, w, aw, &kinds)
}

/// The same with the mask of each port named: `f` all ones, `b` a byte mask, `k` an input.
pub fn memory_with(n: u32, w: u32, aw: u32, kinds: &[char]) -> String {
    use std::fmt::Write as _;
    let mut t = String::from("sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n");
    let mut at = 1;
    let mut ids = Vec::new();
    for (p, kind) in kinds.iter().enumerate() {
        let (e, a, d, k) = (at, at + 1, at + 2, at + 3);
        let _ = writeln!(t, "  %{e} = input \"e{p}\" : i1");
        let _ = writeln!(t, "  %{a} = input \"a{p}\" : i{aw}");
        let _ = writeln!(t, "  %{d} = input \"d{p}\" : i{w}");
        let mask = match kind {
            'f' => format!("const 0x{:x} : i{w}", (1u64 << w) - 1),
            'b' => format!("const 0x{:x} : i{w}", ((1u64 << w) - 1) & 0x0f0f_0f0f),
            _ => format!("input \"k{p}\" : i{w}"),
        };
        let _ = writeln!(t, "  %{k} = {mask}");
        ids.push((e, a, d, k));
        at += 4;
    }
    let m = at;
    let _ = writeln!(
        t,
        "  %{m} = memory \"m[0:{}][{}:0]\" keep : !array<{n} x i{w}>",
        n - 1,
        w - 1
    );
    for (p, (e, a, d, k)) in ids.iter().enumerate() {
        let _ = writeln!(t, "  write_port %{m}, %0, %{a}, %{e}, %{d}, %{k} prio {p}");
    }
    let (r0, r1) = (m + 1, m + 2);
    let _ = writeln!(t, "  %{r0} = input \"ra\" : i{aw}");
    let _ = writeln!(t, "  %{r1} = input \"rb\" : i{aw}");
    let _ = writeln!(t, "  %{} = read_port %{m}, %{r0} : i{w} anchor 0", m + 3);
    let _ = writeln!(t, "  %{} = read_port %{m}, %{r1} : i{w} anchor 1", m + 4);
    let _ = writeln!(t, "  output \"o\" %{}", m + 3);
    let _ = writeln!(t, "  output \"p\" %{}", m + 4);
    t.push_str("}\n");
    t
}

fn subject(t: &WordText) -> WordSubject {
    WordSubject {
        ir: t.ir.clone(),
        regions: t.regions(),
        onehot_conflicts: 1000,
    }
}

/// The pass with `fault` through the runner, with the row check `check`.
fn run_with(
    text: &str,
    fault: Option<MemoryMapFault>,
    check: &MemoryMapRefinement,
) -> Result<WordSubject, Diagnostic> {
    let t = WordText::read(text, "case").unwrap();
    let mut env = host_env("test");
    let mut pass = MemoryMap::with(MemoryMapCfg {
        fault,
        evidence: true,
    });
    let mut s = subject(&t);
    run_pass(&mut env, &mut pass, &mut s, check)?;
    Ok(s)
}

fn fails(text: &str, fault: MemoryMapFault) -> Diagnostic {
    run_with(text, Some(fault), &MemoryMapRefinement::default()).unwrap_err()
}

// ---- the next state: SAT, by row ----------------------------------------------------------------

#[test]
fn a_swapped_row_is_syn1701_from_the_row_check_and_names_the_row() {
    let d = fails(&memory(4, 2, 2, 1), MemoryMapFault::SwapRows);
    assert_eq!(d.code().as_str(), "SYN1701");
    assert!(
        d.message.starts_with("module top: next contents of row ")
            && d.message.contains("of memory \"m[0:3][1:0]\"")
            && d.message.contains("the evaluator confirms it")
            && d.message.contains("inputs "),
        "{}",
        d.message
    );
}

#[test]
fn a_priority_that_is_swapped_is_syn1701() {
    let d = fails(
        &memory_with(4, 1, 2, &['f', 'f']),
        MemoryMapFault::SwapPriority,
    );
    assert_eq!(d.code().as_str(), "SYN1701", "{}", d.message);
}

#[test]
fn an_inverted_mask_is_syn1701_for_a_constant_and_a_computed_mask() {
    // Port 1 has the byte mask, port 2 the computed one.
    for ports in [2, 3] {
        let d = fails(&memory(2, 16, 1, ports), MemoryMapFault::MaskInvert);
        assert_eq!(d.code().as_str(), "SYN1701", "{ports}: {}", d.message);
    }
}

#[test]
fn a_merged_read_of_another_row_is_syn1701_from_the_row_that_it_leaves_free() {
    // The constraint of the row names the array and the index of the read itself, so a read of
    // the next row leaves the merged value free where the write needs it.
    let d = fails(&memory(4, 16, 2, 2), MemoryMapFault::MergeOtherRow);
    assert_eq!(d.code().as_str(), "SYN1701", "{}", d.message);
    assert!(
        d.message.contains("next contents of row ")
            && d.message.contains("of memory \"m[0:3][15:0]\""),
        "{}",
        d.message
    );
}

#[test]
fn a_starved_budget_is_syn1702_and_the_result_stays() {
    let check = MemoryMapRefinement::with_hooks(RowHooks {
        conflicts: Some(0),
        ..RowHooks::default()
    });
    let s = run_with(&memory(4, 2, 2, 1), None, &check).unwrap();
    assert_ne!(s.ir.ops_of(s.ir.modules()[0]).len(), 0);
    let rest = check.take_rest();
    assert_eq!(rest.len(), 1, "{rest:?}");
    assert_eq!(rest[0].code().as_str(), "SYN1702");
    assert!(
        rest[0].message.contains("the first top "),
        "{}",
        rest[0].message
    );
    assert!(check.take_undecided() > 0);
}

#[test]
fn a_model_that_the_evaluator_does_not_confirm_is_syn1703() {
    let check = MemoryMapRefinement::with_hooks(RowHooks {
        blind_replay: true,
        ..RowHooks::default()
    });
    let d = run_with(&memory(4, 2, 2, 1), Some(MemoryMapFault::SwapRows), &check).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1703");
}

// ---- the structure -------------------------------------------------------------------------------

#[test]
fn a_dropped_keep_flag_tag_or_anchor_is_syn1705_and_says_which() {
    let text = "sc.word 1
dp_region #0 \"p\"
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = input \"a\" : i1
  %3 = input \"d\" : i2
  %4 = memory \"m[0:1][1:0]\" keep : !array<2 x i2> #0
  %5 = const 0x3 : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0 #0
  %6 = input \"ra\" : i1
  %7 = read_port %4, %6 : i2 #0 anchor 0
  output \"o\" %7
}
";
    for (fault, what) in [
        (
            MemoryMapFault::DropKeep,
            "the register has another keep flag than the memory",
        ),
        (
            MemoryMapFault::DropTag,
            "the register has another region tag than the memory",
        ),
        (
            MemoryMapFault::DropAnchor,
            "was rebuilt with another anchor",
        ),
    ] {
        let d = fails(text, fault);
        assert_eq!(d.code().as_str(), "SYN1705", "{fault:?}");
        assert!(
            d.message
                .starts_with("module top: memory \"m[0:1][1:0]\": ")
                && d.message.contains(what),
            "{fault:?}: {}",
            d.message
        );
    }
}

#[test]
fn an_op_made_for_a_port_without_its_tag_is_syn1705() {
    // The register is untagged here, so only the ops of the port show the lost tag.
    let text = "sc.word 1
dp_region #0 \"p\"
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = input \"a\" : i1
  %3 = input \"d\" : i2
  %4 = memory \"m[0:1][1:0]\" : !array<2 x i2>
  %5 = const 0x3 : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0 #0
  %6 = input \"ra\" : i1
  %7 = read_port %4, %6 : i2 anchor 0
  output \"o\" %7
}
";
    let d = fails(text, MemoryMapFault::DropTag);
    assert_eq!(d.code().as_str(), "SYN1705");
    assert!(
        d.message.contains("with another region tag"),
        "{}",
        d.message
    );
}

#[test]
fn a_reader_that_reads_another_read_is_syn1705_and_names_the_reader() {
    // Two reads, each read by an output: the fault swaps the values that replace them.
    let d = fails(&memory(4, 2, 2, 1), MemoryMapFault::MisrouteRead);
    assert_eq!(d.code().as_str(), "SYN1705");
    assert!(
        d.message
            .starts_with("module top: memory \"m[0:3][1:0]\": ")
            && d.message
                .contains("reads another value than the one that replaced the read"),
        "{}",
        d.message
    );
}

#[test]
fn the_check_takes_the_write_ports_from_the_input_not_from_the_pass() {
    // Ports listed out of priority order by the text are sorted by `memory_ports`; a pass that
    // applies them the other way round is caught by the rows (`swap_priority` is that pass).
    let d = fails(
        &memory_with(4, 1, 2, &['f', 'f']),
        MemoryMapFault::SwapPriority,
    );
    assert_eq!(d.code().as_str(), "SYN1701");
}

/// The pass on `text` and its evidence, with the subjects before and after.
fn with_evidence(text: &str) -> (WordSubject, WordSubject, sc_synth::MemoryMapEvidence) {
    let t = WordText::read(text, "case").unwrap();
    let mut env = host_env("test");
    let mut pass = MemoryMap::with(MemoryMapCfg {
        fault: None,
        evidence: true,
    });
    let before = subject(&t);
    let mut after = before.clone();
    let ev = pass.run(&mut after, &mut env).unwrap();
    (before, after, ev)
}

#[test]
fn a_read_port_dropped_from_the_evidence_is_syn1705() {
    let (before, after, mut ev) = with_evidence(&memory(4, 2, 2, 1));
    ev.mems[0].reads.pop();
    let env = host_env("test");
    let d = MemoryMapRefinement::default()
        .check(&before, &after, &ev, &env, 0)
        .unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1705");
    assert!(
        d.message
            .contains("the reads that the pass replaced are not the read ports of the memory"),
        "{}",
        d.message
    );
}

#[test]
fn a_memory_dropped_from_the_evidence_is_syn1705() {
    let (before, after, mut ev) = with_evidence(&memory(4, 2, 2, 1));
    ev.mems.clear();
    let env = host_env("test");
    let d = MemoryMapRefinement::default()
        .check(&before, &after, &ev, &env, 0)
        .unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1705");
    assert!(
        d.message.contains("are not the memories of the module"),
        "{}",
        d.message
    );
}

#[test]
fn a_read_of_another_memory_listed_under_a_memory_is_syn1705() {
    let root =
        std::env::var("CARGO_MANIFEST_DIR").expect("run the tests with cargo test or nextest");
    let text = std::fs::read_to_string(format!(
        "{root}/tests/passes/memory_map/the_read_of_one_memory_is_the_address_of_another.sw"
    ))
    .unwrap();
    let kept: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
    let text = kept.join("\n") + "\n";
    let d = fails(&text, MemoryMapFault::ReadOtherMemory);
    assert_eq!(d.code().as_str(), "SYN1705", "{}", d.message);
    assert!(
        d.message
            .contains("the reads that the pass replaced are not the read ports of the memory"),
        "{}",
        d.message
    );
}

/// One write port whose data is a chain of `n` xors over an input.
fn with_cone(n: u32) -> String {
    use std::fmt::Write as _;
    let mut t = String::from("sc.word 1\nmodule \"top\" {\n");
    t.push_str("  %0 = input \"clk\" : i1\n  %1 = input \"we\" : i1\n  %2 = input \"a\" : i2\n");
    t.push_str("  %3 = input \"x\" : i2\n");
    let mut prev = 3;
    for i in 0..n {
        let id = 4 + i;
        let _ = writeln!(t, "  %{id} = xor %{prev}, %3 : i2");
        let _ = writeln!(t, "  %{} = not %{id} : i2", 4 + n + i);
        prev = 4 + n + i;
    }
    let c = 4 + 2 * n;
    let _ = writeln!(t, "  %{c} = const 0x3 : i2");
    let _ = writeln!(t, "  %{} = memory \"m[0:3][1:0]\" : !array<4 x i2>", c + 1);
    let _ = writeln!(
        t,
        "  write_port %{}, %0, %2, %1, %{prev}, %{c} prio 0",
        c + 1
    );
    let _ = writeln!(t, "  %{} = input \"ra\" : i2", c + 2);
    let _ = writeln!(t, "  %{} = read_port %{}, %{} : i2", c + 3, c + 1, c + 2);
    let _ = writeln!(t, "  output \"o\" %{}", c + 3);
    t.push_str("}\n");
    t
}

#[test]
fn the_cost_of_the_check_does_not_grow_with_the_cone_of_the_write_data() {
    let peak = |n: u32| {
        let t = WordText::read(&with_cone(n), "case").unwrap();
        let mut env = host_env("test");
        let mut pass = MemoryMap::with(MemoryMapCfg {
            fault: None,
            evidence: true,
        });
        let check = MemoryMapRefinement::default();
        let mut s = subject(&t);
        run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
        assert_eq!(check.take_rest(), vec![]);
        check.take_peak_copy()
    };
    // The data is one free input of the check whatever it is made of.
    assert_eq!(peak(2), peak(500));
}

// ---- no undef is refined, the stage ----------------------------------------------------------------

#[test]
fn the_output_is_in_the_stage_and_refines_no_free_value() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = undef : i2 anchor 0
  %3 = input \"d\" : i4
  %4 = memory \"m[0:3][3:0]\" : !array<4 x i4>
  %5 = const 0xc : i4
  write_port %4, %0, %2, %1, %3, %5 prio 0
  %6 = input \"ra\" : i2
  %7 = read_port %4, %6 : i4 anchor 1
  output \"o\" %7
}
";
    let check = MemoryMapRefinement::default();
    let s = run_with(text, None, &check).unwrap();
    assert_eq!(check.take_rest(), vec![]);
    assert_eq!(
        craft_word::check_stage(&s.ir, craft_word::Stage::MemoryMap),
        vec![]
    );
    // The free address is read twice (the inject and the read of the row): one `freeze`.
    assert_eq!(craft_word::check_undef_single_use(&s.ir), vec![]);
    let m = s.ir.modules()[0];
    let freezes =
        s.ir.ops_of(m)
            .into_iter()
            .filter(|o| s.ir.op_kind(*o) == OpKind::Freeze)
            .count();
    assert_eq!(freezes, 1);
    // No record: the pass has no field that could hold one.
    assert!(s.ir.ops_of(m).into_iter().all(|o| !matches!(
        s.ir.op_kind(o),
        OpKind::Memory | OpKind::ReadPort | OpKind::WritePort
    )));
}

#[test]
fn a_design_with_no_memory_skips_the_pass() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i2
  output \"o\" %0
}
";
    let t = WordText::read(text, "case").unwrap();
    let s = subject(&t);
    let meta = MemoryMap::META;
    assert!(!s.holds_kinds(meta.input_kinds));
    let t = WordText::read(&memory(4, 2, 2, 1), "case").unwrap();
    assert!(subject(&t).holds_kinds(meta.input_kinds));
}

// ---- threads ---------------------------------------------------------------------------------------

fn at_threads(text: &str, threads: usize) -> (String, sc_synth::MemoryMapCounts, u32) {
    run_at(threads, || {
        let t = WordText::read(text, "case").unwrap();
        let mut env = host_env("test");
        let mut pass = MemoryMap::with(MemoryMapCfg {
            fault: None,
            evidence: true,
        });
        let check = MemoryMapRefinement::default();
        let mut s = subject(&t);
        run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
        let rest = check.take_rest();
        assert!(rest.is_empty(), "{rest:?}");
        let units = check.take_units();
        (
            craft_word::text::print(&s.ir, &t.db().snapshot().design),
            pass.counts,
            units,
        )
    })
    .unwrap()
}

#[test]
fn a_memory_of_1024_rows_with_three_ports_gives_the_same_text_counts_and_units_at_1_and_4_threads()
{
    let text = memory(1024, 32, 10, 3);
    let (one, counts, units) = at_threads(&text, 1);
    assert_eq!(
        (
            counts.memories,
            counts.rows,
            counts.write_ports,
            counts.read_ports
        ),
        (1, 1024, 3, 2)
    );
    assert_eq!(units, 1024);
    let (four, c, u) = at_threads(&text, 4);
    assert_eq!((c, u), (counts, units));
    assert_eq!(four, one);
}

#[test]
fn many_memories_give_the_same_text_at_1_and_4_threads() {
    let mut text = String::from("sc.word 1\n");
    for i in 0..24 {
        let m = memory(16, 8, 4, 2)
            .replace("\"top\"", &format!("\"top{i}\""))
            .replace("m[0:15]", &format!("m{i}[0:15]"));
        text.push_str(m.strip_prefix("sc.word 1\n").unwrap());
    }
    let (one, counts, units) = at_threads(&text, 1);
    assert_eq!(counts.memories, 24);
    assert_eq!(units, 24 * 16);
    let (four, c, u) = at_threads(&text, 4);
    assert_eq!((c, u), (counts, units));
    assert_eq!(four, one);
}

// ---- the measurement (by hand: `cargo nextest run -p sc-synth --run-ignored only measure`) ----------

/// The wall time, the CPU time of the process and the wall time with at most one thread running,
/// of `f`, sampled every 10 ms from `/proc/self/task`.
#[allow(
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    reason = "a measurement: it carries times and is in no deterministic output"
)]
fn sampled<T>(f: impl FnOnce() -> T) -> (T, f64, f64, f64) {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let cpu = || -> f64 {
        let s = std::fs::read_to_string("/proc/self/stat").unwrap();
        let rest = &s[s.rfind(')').unwrap() + 2..];
        let f: Vec<&str> = rest.split_whitespace().collect();
        (f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) / 100.0
    };
    let running = || -> usize {
        std::fs::read_dir("/proc/self/task")
            .unwrap()
            .filter_map(Result::ok)
            .filter(|t| {
                std::fs::read_to_string(t.path().join("stat"))
                    .is_ok_and(|s| s.rfind(')').is_some_and(|i| s[i + 2..].starts_with('R')))
            })
            .count()
    };
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let one = std::sync::Arc::new(AtomicU64::new(0));
    let (s2, o2) = (stop.clone(), one.clone());
    let h = std::thread::spawn(move || {
        while !s2.load(Ordering::Relaxed) {
            // The sampler itself runs when it looks.
            if running() <= 2 {
                o2.fetch_add(1, Ordering::Relaxed);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
    let (c0, t0) = (cpu(), std::time::Instant::now());
    let out = f();
    let (c1, wall) = (cpu(), t0.elapsed().as_secs_f64());
    stop.store(true, Ordering::Relaxed);
    h.join().unwrap();
    (
        out,
        wall,
        c1 - c0,
        one.load(Ordering::Relaxed) as f64 * 0.01,
    )
}

#[test]
#[ignore = "a measurement, run by hand"]
fn measure_the_pass_and_its_check_on_1024_rows_of_32_bits() {
    // The rows come from `MEMORY_MAP_ROWS` (a power of two, 1024 by default).
    let rows: u32 = std::env::var("MEMORY_MAP_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1024);
    let text = memory(rows, 32, rows.ilog2(), 3);
    for threads in [1usize, 4] {
        let t = WordText::read(&text, "case").unwrap();
        let ((), wall_p, cpu_p, one_p) = run_at(threads, || {
            sampled(|| {
                let mut env = host_env("test");
                let mut pass = MemoryMap::with(MemoryMapCfg {
                    fault: None,
                    evidence: false,
                });
                let mut s = subject(&t);
                craft_pass::Pass::run(&mut pass, &mut s, &mut env).unwrap();
            })
        })
        .unwrap();
        let ((), wall, cpu, one) = run_at(threads, || {
            sampled(|| {
                let mut env = host_env("test");
                let mut pass = MemoryMap::with(MemoryMapCfg {
                    fault: None,
                    evidence: true,
                });
                let check = MemoryMapRefinement::default();
                let mut s = subject(&t);
                run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
            })
        })
        .unwrap();
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let hwm = status
            .lines()
            .find(|l| l.starts_with("VmHWM"))
            .unwrap_or("VmHWM: ?");
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        println!(
            "rows {rows} threads {threads}: pass alone wall {wall_p:.3} s cpu {cpu_p:.3} s one-thread {one_p:.3} s; with check wall {wall:.3} s cpu {cpu:.3} s one-thread {one:.3} s ({:.0} % of the wall), efficiency {:.0} %, {hwm} (process so far), load {}",
            100.0 * one / wall,
            100.0 * cpu / (wall * f64::from(u32::try_from(threads).unwrap())),
            load.split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
}
