//! Child-process ownership witness. This adapter's configuration is deliberately
//! distinct from the production pool; no production runtime certificate follows.
use craft_alloc_probe::{
    Counting,
    process::{self, Phase, ProcessSnapshot},
};
use rayon::prelude::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[global_allocator]
static ALLOC: Counting = Counting::new();
const CHILD: &str = "ownership_child";
const SELECTOR: &str = "SC_KERNEL_OWNERSHIP_CASE";
const LEN: usize = 4096;
const CHUNK: usize = 256;

#[derive(Clone, Copy, PartialEq)]
enum Mutation {
    None,
    WorkerScratch,
    ParentResults,
    MissingPhase,
}

fn check(snapshot: &ProcessSnapshot, traversals: usize) -> bool {
    snapshot.invalid.0 == 0
        && snapshot.phases[Phase::Copy as usize].allocation_attempts == 0
        && snapshot.phases[Phase::Dispatch as usize].allocation_attempts == 0
        && snapshot.phases[Phase::Copy as usize].entries == traversals * 16
        && snapshot.phases[Phase::Copy as usize].visits == traversals * 4096
        && snapshot.phases[Phase::Dispatch as usize].entries == traversals * 2
}

#[allow(
    clippy::disallowed_methods,
    reason = "audited test-only worker lifecycle; explicit thread counts, fixed runtime initializer, retained handles"
)]
#[allow(
    clippy::too_many_lines,
    reason = "single continuous ownership window with visible phase/lifetime boundaries"
)]
fn witness(threads: usize, mutation: Mutation) {
    // Fixture allocations/destructors stay outside the measurement window.
    let handles = Mutex::new(Vec::with_capacity(8));
    drop(match handles.lock() {
        Ok(lock) => lock,
        Err(error) => panic!("fixture mutex: {error}"),
    });
    let started = Arc::new(AtomicUsize::new(0));
    let worker_started = Arc::clone(&started);
    let mut cold = process::snapshot();
    let mut first = cold;
    let mut reused = cold;
    let mut correct = true;
    let mut initializer_bytes = 0;
    let measurement = process::measure(|| {
        let pool = {
            let _runtime = process::phase(Phase::RuntimeSetup);
            // use_current_thread roots its worker Box in TLS until child exit.
            // Spawned workers own their registry/deque and thread packet until
            // run() and thread TLS teardown finish. Handles provide that join.
            let builder = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .use_current_thread()
                .spawn_handler(|thread| {
                    let handle = std::thread::Builder::new()
                        .stack_size(2 * 1024 * 1024)
                        .spawn(move || {
                            // Keep the tag through the thread packet and epoch TLS
                            // destructors after thread.run() returns. TAG has no destructor.
                            std::mem::forget(process::phase(Phase::RuntimeWorker));
                            thread.run();
                        })?;
                    match handles.lock() {
                        Ok(mut handles) => handles.push(handle),
                        Err(error) => panic!("fixture mutex: {error}"),
                    }
                    Ok(())
                })
                .start_handler(move |_| {
                    // Registry::yield_now -> find_work -> pop/steal pins the
                    // named epoch participant before any algorithm closure.
                    let _ = rayon::yield_now();
                    worker_started.fetch_add(1, Ordering::Release);
                });
            let pool = match builder.build() {
                Ok(pool) => pool,
                Err(error) => panic!("pool: {error}"),
            };
            let _ = rayon::yield_now();
            while started.load(Ordering::Acquire) != threads - 1 {
                std::thread::yield_now();
            }
            // Fixed runtime initializer only: broadcast's temporary StackJob
            // vector is scheduler control storage; output Vec<()> has no backing.
            // inject_broadcast wakes every sleep-state mutex. No caller-supplied
            // algorithm or data enters this narrowly audited runtime boundary.
            let before = process::snapshot().phases[Phase::RuntimeSetup as usize].requested_bytes;
            let _: Vec<()> = pool.broadcast(|_| {
                let _ = rayon::yield_now();
            });
            initializer_bytes =
                process::snapshot().phases[Phase::RuntimeSetup as usize].requested_bytes - before;
            pool
        };
        cold = process::snapshot();
        let (input, mut output) = {
            let _prepare = process::phase(Phase::Prepare);
            ((0..4096u64).collect::<Vec<_>>(), vec![0u64; LEN])
        };
        for traversal in 0..2 {
            {
                let _dispatch = process::phase(Phase::Dispatch);
                pool.install(|| {
                    let _root = process::phase(Phase::Dispatch);
                    output
                        .par_chunks_mut(CHUNK)
                        .zip(input.par_chunks(CHUNK))
                        .for_each(|(output, input)| {
                            let _copy = (mutation != Mutation::MissingPhase)
                                .then(|| process::phase(Phase::Copy));
                            if mutation == Mutation::WorkerScratch {
                                let scratch = vec![0u8; 73];
                                std::hint::black_box(&scratch);
                            }
                            for (out, value) in output.iter_mut().zip(input) {
                                process::visit(Phase::Copy);
                                *out = *value;
                            }
                        });
                    if mutation == Mutation::ParentResults {
                        let results: Vec<_> =
                            input.par_chunks(CHUNK).map(|chunk| chunk[0]).collect();
                        std::hint::black_box(&results);
                    }
                });
            }
            correct &= input == output;
            if traversal == 0 {
                first = process::snapshot();
            } else {
                reused = process::snapshot();
            }
        }
        {
            let _drop = process::phase(Phase::Drop);
            drop(input);
            drop(output);
            drop(pool);
            let mut handles = match handles.lock() {
                Ok(handles) => handles,
                Err(error) => panic!("fixture mutex: {error}"),
            };
            while let Some(handle) = handles.pop() {
                assert!(handle.join().is_ok());
            }
        }
    });
    // All formatting and assertions happen after the continuous window closes.
    println!(
        "threads={threads} initializer_requested={initializer_bytes} cold_runtime={} first_runtime={} reused_runtime={} retained_runtime={} task_peak={} task_live={} all_peak={} layouts={} invalid={:?} first_dispatch={:?} first_copy={:?} reused_dispatch={:?} reused_copy={:?}",
        cold.runtime_live_bytes,
        first.runtime_live_bytes,
        reused.runtime_live_bytes,
        measurement.snapshot.runtime_live_bytes,
        measurement.snapshot.task_peak_bytes,
        measurement.snapshot.task_live_bytes,
        measurement.snapshot.peak_bytes,
        measurement.snapshot.maximum_simultaneous_layouts,
        measurement.snapshot.invalid,
        first.phases[Phase::Dispatch as usize],
        first.phases[Phase::Copy as usize],
        reused.phases[Phase::Dispatch as usize],
        reused.phases[Phase::Copy as usize]
    );
    assert!(correct);
    assert_eq!(
        measurement.valid(),
        mutation != Mutation::MissingPhase,
        "{measurement:?}"
    );
    assert_eq!(cold.task_live_bytes, 0);
    assert!(cold.runtime_live_bytes > 0);
    assert!(measurement.snapshot.runtime_live_bytes > 0);
    assert_eq!(
        measurement.snapshot.phases[Phase::Drop as usize].allocation_attempts,
        0
    );
    assert_eq!(measurement.snapshot.task_live_bytes, 0);
    match mutation {
        Mutation::None => {
            assert!(check(&first, 1), "first traversal: {first:?}");
            assert!(check(&reused, 2), "reused traversal: {reused:?}");
            assert_eq!(measurement.snapshot.task_peak_bytes, 65_536);
            assert_eq!(
                measurement.snapshot.phases[Phase::Prepare as usize].allocation_attempts,
                2
            );
        }
        Mutation::WorkerScratch => {
            assert!(!check(&reused, 2));
            assert_eq!(reused.phases[Phase::Copy as usize].allocation_attempts, 32);
        }
        Mutation::ParentResults => {
            assert!(!check(&reused, 2));
            assert_eq!(
                reused.phases[Phase::Dispatch as usize].allocation_attempts,
                2
            );
        }
        Mutation::MissingPhase => {
            assert!(!check(&reused, 2));
            assert!(reused.invalid.contains(process::Invalid::PhaseMismatch));
            assert_eq!(reused.phases[Phase::Copy as usize].visits, 8192);
            assert_eq!(reused.phases[Phase::Copy as usize].entries, 0);
        }
    }
}

fn run_children(case: &str) {
    for threads in [1, 2, 8] {
        let executable = match std::env::current_exe() {
            Ok(path) => path,
            Err(error) => panic!("exe: {error}"),
        };
        let output = match std::process::Command::new(executable)
            .args(["--exact", CHILD, "--nocapture"])
            .env(SELECTOR, format!("{case}:{threads}"))
            .output()
        {
            Ok(output) => output,
            Err(error) => panic!("child: {error}"),
        };
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
fn ownership_child() {
    let Ok(case) = std::env::var(SELECTOR) else {
        panic!("{SELECTOR} is not set: the child runs only under its parent")
    };
    let Some((case, threads)) = case.split_once(':') else {
        panic!("invalid case")
    };
    let threads = match threads.parse() {
        Ok(threads) => threads,
        Err(error) => panic!("threads: {error}"),
    };
    let mutation = match case {
        "clean" => Mutation::None,
        "scratch" => Mutation::WorkerScratch,
        "results" => Mutation::ParentResults,
        "missing" => Mutation::MissingPhase,
        _ => panic!("unknown case"),
    };
    witness(threads, mutation);
}

const TESTS: [(&str, fn()); 4] = [
    ("cross_worker_copy_ownership", || run_children("clean")),
    ("injected_worker_scratch_is_rejected", || {
        run_children("scratch");
    }),
    ("injected_parent_result_vec_is_rejected", || {
        run_children("results");
    }),
    ("missing_worker_phase_is_rejected", || {
        run_children("missing");
    }),
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
        // `--ignored` lists nothing: no test here is ignored.
        if !args.iter().any(|arg| arg == "--ignored") {
            for (name, _) in TESTS {
                println!("{name}: test");
            }
        }
        return;
    }
    if args.iter().any(|arg| arg == "--exact") && args.iter().any(|arg| arg == CHILD) {
        ownership_child();
        return;
    }
    let filters: Vec<&String> = args.iter().filter(|arg| !arg.starts_with("--")).collect();
    let exact = args.iter().any(|arg| arg == "--exact");
    let mut failed = 0;
    for (name, test) in TESTS {
        let wanted = filters.is_empty()
            || filters.iter().any(|filter| {
                if exact {
                    name == filter.as_str()
                } else {
                    name.contains(filter.as_str())
                }
            });
        if !wanted {
            continue;
        }
        if std::panic::catch_unwind(test).is_ok() {
            println!("test {name} ... ok");
        } else {
            println!("test {name} ... FAILED");
            failed += 1;
        }
    }
    std::process::exit(i32::from(failed != 0));
}
