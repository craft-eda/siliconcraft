//! Memory of `memory_map` and its row check. A counting global allocator measures the bytes alive
//! at the peak while the pass and its check run at 4 threads on a memory of 1024 and of 4096 rows
//! of 32 bits with three write ports (a full, a byte and a computed mask) and two reads, and
//! checks that the peak does not grow with the rows. The bound the code states: the plans (a few
//! ops for each port and read, whatever the rows), the output ops, and for each thread one range
//! of rows (the scratch modules and their model, at most `RANGE_COST` bit-ports) and one solver
//! for the cone of one row. The test is a process of its own because the allocator is global.

#![allow(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::cast_precision_loss,
    clippy::disallowed_methods,
    clippy::many_single_char_names,
    reason = "a test panics on failure and prints its measurement"
)]

use std::fmt::Write as _;

use craft_alloc_probe::Live;
use craft_kernel::run_at;
use craft_pass::run_pass;
use sc_synth::host::{WordText, host_env};
use sc_synth::{MemoryMap, MemoryMapCfg, MemoryMapRefinement, WordSubject};

#[global_allocator]
static ALLOC: Live = Live::new();

/// A memory of `n` rows of 32 bits, three write ports and two reads.
fn memory(n: u32, aw: u32) -> String {
    let mut t = String::from("sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n");
    let mut at = 1;
    let mut ports = Vec::new();
    for p in 0..3 {
        let (e, a, d, k) = (at, at + 1, at + 2, at + 3);
        let _ = writeln!(t, "  %{e} = input \"e{p}\" : i1");
        let _ = writeln!(t, "  %{a} = input \"a{p}\" : i{aw}");
        let _ = writeln!(t, "  %{d} = input \"d{p}\" : i32");
        let _ = match p {
            0 => writeln!(t, "  %{k} = const 0xffffffff : i32"),
            1 => writeln!(t, "  %{k} = const 0xffffff00 : i32"),
            _ => writeln!(t, "  %{k} = input \"k\" : i32"),
        };
        ports.push((e, a, d, k));
        at += 4;
    }
    let _ = writeln!(
        t,
        "  %{at} = memory \"m[0:{}][31:0]\" : !array<{n} x i32>",
        n - 1
    );
    for (p, (e, a, d, k)) in ports.iter().enumerate() {
        let _ = writeln!(t, "  write_port %{at}, %0, %{a}, %{e}, %{d}, %{k} prio {p}");
    }
    let _ = writeln!(t, "  %{} = input \"ra\" : i{aw}", at + 1);
    let _ = writeln!(t, "  %{} = input \"rb\" : i{aw}", at + 2);
    let _ = writeln!(
        t,
        "  %{} = read_port %{at}, %{} : i32 anchor 0",
        at + 3,
        at + 1
    );
    let _ = writeln!(
        t,
        "  %{} = read_port %{at}, %{} : i32 anchor 1",
        at + 4,
        at + 2
    );
    let _ = writeln!(
        t,
        "  output \"o\" %{}\n  output \"p\" %{}\n}}",
        at + 3,
        at + 4
    );
    t
}

/// The peak of the bytes alive above the text, in bytes, of the pass with its check.
fn peak(n: u32, aw: u32, threads: usize) -> isize {
    let text = memory(n, aw);
    let t = WordText::read(&text, "case").unwrap();
    let mut s = WordSubject {
        ir: t.ir.clone(),
        regions: t.regions(),
        onehot_conflicts: 1000,
    };
    let mut env = host_env("test");
    let mut pass = MemoryMap::with(MemoryMapCfg {
        fault: None,
        evidence: true,
    });
    let check = MemoryMapRefinement::default();
    ALLOC.start();
    let base = ALLOC.live();
    ALLOC.reset_peak();
    run_at(threads, || {
        run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
    })
    .unwrap();
    let peak = ALLOC.peak() - base;
    ALLOC.stop();
    assert_eq!(check.take_units(), n);
    assert_eq!(check.take_rest(), vec![]);
    peak
}

#[test]
fn the_peak_is_bounded_by_the_threads_times_a_range_of_rows_whatever_the_rows() {
    let small = peak(1024, 10, 4);
    let large = peak(4096, 12, 4);
    println!("peak at 1024 rows: {small} bytes, at 4096 rows: {large} bytes");
    // Four times the rows: the same bytes up to the output ops of the pass, which are a few for
    // each port and read, not for each row.
    assert!(
        (large as f64) < 1.5 * small as f64,
        "{small} bytes at 1024 rows, {large} bytes at 4096 rows"
    );
    assert!(
        large < LIMIT_BYTES,
        "{large} bytes for threads x one range of rows"
    );
}

/// The bytes of peak memory of the pass and its check at 4 threads, as measured (about 24 MB,
/// the same at 1024 and at 4096 rows) with a margin.
const LIMIT_BYTES: isize = 64 << 20;
