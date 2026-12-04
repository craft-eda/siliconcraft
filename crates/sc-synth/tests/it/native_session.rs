//! J1: the answers of the job in a scratch session (`native::run`, which is `native::run_session`)
//! are the answers of the script on the networks in memory (`sc_logic::parity::script_via_inc`),
//! byte for byte, for both recipes and 3000 conflicts.
//!
//! The rows are `tests/data/logic_opt_jobs/` (`<n>_in.aig`, the answers `<n>_first.aig` and
//! `<n>_last.aig` of the script on the networks in memory, `index.tsv` in the layout of
//! `sc_logic::parity`): job files that the stage `logic_opt` sent to the worker (`record` mode of
//! `sc-fake-abc`). CI reads them. The ignored test runs every job file of `SC_LOGIC_FILES` (`:`
//! separated) in a release build against `script_via_inc`:
//!
//! `SC_LOGIC_FILES=a.aig:b.aig cargo nextest run --release -p sc-synth --run-ignored only
//! native_run_equals_the_script_in_memory --no-capture`

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on recorded files"
)]

use std::path::{Path, PathBuf};

use sc_bit::aiger::{Aig, Format, read, write};
use sc_kernel::Job;
use sc_logic::Faults;
use sc_logic::parity::script_via_inc;
use sc_logic::plain::ReadFaults;
use sc_synth::logic_opt::abc::{Answers, First};
use sc_synth::logic_opt::native::{run, run_session_with};

const CONFLICTS: u64 = 3000;

fn data_dir() -> PathBuf {
    Path::new(
        &std::env::var("CARGO_MANIFEST_DIR").expect("run the tests with cargo test or nextest"),
    )
    .join("tests/data")
}

/// The binary AIGER file of the model. A model the writer refuses (the fault that swaps the
/// operands of a gate) is the text of its fields behind a marker, so two of them still compare.
fn bytes(a: &Aig) -> Vec<u8> {
    write(a, Format::Binary).unwrap_or_else(|_| {
        let mut v = b"not-binary:".to_vec();
        v.extend(format!("{:?}{:?}{:?}", a.inputs, a.outputs, a.ands).bytes());
        v
    })
}

fn read_file(p: &Path) -> Aig {
    let data = std::fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    read(&data, &p.display().to_string()).unwrap_or_else(|d| panic!("{}: {d:?}", p.display()))
}

/// The two answers as bytes: `(first, last)`, the first only for two recipes.
fn answer_bytes(a: &Answers) -> (Option<Vec<u8>>, Vec<u8>) {
    let first = a.first.as_ref().map(|f| match f {
        First::Answer(Ok(x)) => bytes(x),
        other => panic!("the first answer is {other:?}"),
    });
    (first, bytes(a.last.as_ref().expect("an answer")))
}

fn new(job: &Aig, recipes: u32) -> (Option<Vec<u8>>, Vec<u8>) {
    answer_bytes(&run(job, recipes, CONFLICTS, &Job::default()).expect("the session"))
}

fn first_difference(a: &[u8], b: &[u8]) -> String {
    match a.iter().zip(b).position(|(x, y)| x != y) {
        Some(i) => format!("byte {i}: {} against {}", a[i], b[i]),
        None => format!("lengths {} and {}", a.len(), b.len()),
    }
}

#[test]
fn native_run_equals_the_recorded_rows() {
    let rows = sc_logic::parity::rows(&data_dir(), "logic_opt_jobs").unwrap();
    assert!(rows.len() >= 5, "{} rows", rows.len());
    for r in &rows {
        let job = read_file(&r.input);
        let first_path = r.input.with_file_name(format!("{}_first.aig", r.name));
        let stored = (
            Some(std::fs::read(&first_path).unwrap()),
            std::fs::read(&r.expected).unwrap(),
        );
        let session = new(&job, 2);
        assert_eq!(
            session.1,
            stored.1,
            "{} last: {}",
            r.name,
            first_difference(&session.1, &stored.1)
        );
        assert_eq!(session.0, stored.0, "{} first", r.name);
        // one recipe: the current script alone, which is the first answer of two
        assert_eq!(
            new(&job, 1),
            (None, stored.0.clone().unwrap()),
            "{} recipe 1",
            r.name
        );
    }
}

#[test]
fn j1_mutation_swapped_operands_in_aig_of_is_caught_on_the_rows() {
    let rows = sc_logic::parity::rows(&data_dir(), "logic_opt_jobs").unwrap();
    let faults = Faults {
        aig_of_swaps_operands: true,
        ..Faults::default()
    };
    let mut caught = 0;
    for r in &rows {
        let job = read_file(&r.input);
        let broken = answer_bytes(
            &run_session_with(
                &job,
                2,
                CONFLICTS,
                &Job::default(),
                faults,
                ReadFaults::default(),
            )
            .unwrap(),
        );
        caught += usize::from(broken != new(&job, 2));
    }
    assert!(caught >= 100, "{caught} of {}", rows.len());
}

#[test]
fn a_job_that_is_not_strashed_is_syn0223() {
    let rows = sc_logic::parity::rows(&data_dir(), "logic_opt_jobs").unwrap();
    let job = read_file(&rows[0].input);
    // the same job with two equal gates: the reader does not merge them under the fault
    let mut dup = job.clone();
    let g = dup.ands[0];
    let lhs = 2 * (dup.max_var + 1);
    dup.max_var += 1;
    dup.ands.push(sc_bit::aiger::AigAnd { lhs, ..g });
    dup.outputs.push(lhs);
    let e = run_session_with(
        &dup,
        2,
        CONFLICTS,
        &Job::default(),
        Faults::default(),
        ReadFaults {
            no_rehash: true,
            ..ReadFaults::default()
        },
    )
    .unwrap_err();
    assert_eq!(*e.code(), sc_synth::codes::SYN0223, "{e:?}");
    assert!(e.message.contains("not strashed"), "{}", e.message);
    // without the fault the reader merges the copy and the session opens clean
    assert!(run(&dup, 2, CONFLICTS, &Job::default()).is_ok());
}

fn files() -> Vec<String> {
    std::env::var("SC_LOGIC_FILES")
        .unwrap_or_default()
        .split(':')
        .filter(|f| !f.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Every job file of `SC_LOGIC_FILES` against `script_via_inc`, both recipe counts. Prints a
/// line for each job and the counts, and fails on the first byte of the first job that differs
/// after all jobs ran.
#[test]
#[ignore = "release run over SC_LOGIC_FILES"]
fn native_run_equals_the_script_in_memory_on_recorded_jobs() {
    let files = files();
    assert!(!files.is_empty(), "SC_LOGIC_FILES is empty");
    let (mut jobs, mut equal) = (0, 0);
    let mut diffs = Vec::new();
    let skip = Faults {
        skip_get_n: true,
        ..Faults::default()
    };
    let swap = Faults {
        aig_of_swaps_operands: true,
        ..Faults::default()
    };
    let (mut caught_skip, mut caught_swap) = (0, 0);
    for f in &files {
        let job = read_file(Path::new(f));
        let (rf, rl) = script_via_inc(&job, 2, CONFLICTS, &Job::default()).unwrap();
        let (want_first, want_last) = (bytes(&rf.unwrap()), bytes(&rl));
        let want_r1 = bytes(
            &script_via_inc(&job, 1, CONFLICTS, &Job::default())
                .unwrap()
                .1,
        );
        let n = new(&job, 2);
        let n1 = new(&job, 1);
        let same = n.0.as_deref() == Some(&want_first[..]) && n.1 == want_last && n1.1 == want_r1;
        jobs += 1;
        equal += usize::from(same);
        println!(
            "JOB {f} ands_in {} ands_last {} first_eq {} last_eq {} recipe1_eq {}",
            job.ands.len(),
            read(&want_last, "o").map_or(0, |a| a.ands.len()),
            n.0.as_deref() == Some(&want_first[..]),
            n.1 == want_last,
            n1.1 == want_r1,
        );
        if !same {
            diffs.push(format!("{f}: last {}", first_difference(&want_last, &n.1)));
        }
        for (faults, count) in [(skip, &mut caught_skip), (swap, &mut caught_swap)] {
            let b = answer_bytes(
                &run_session_with(
                    &job,
                    2,
                    CONFLICTS,
                    &Job::default(),
                    faults,
                    ReadFaults::default(),
                )
                .unwrap(),
            );
            *count += usize::from(b != n);
        }
    }
    println!(
        "J1 jobs {jobs} byte-equal {equal}; fault skip_get_n changed {caught_skip}, fault operand swap changed {caught_swap}"
    );
    assert!(diffs.is_empty(), "{diffs:?}");
    // `&get -n` (`aig_dup_dfs`) before the sweep changes no answer of a recorded job: the last
    // command (`resub`) ends with the walk from the outputs (`Abc_NtkReassignIds`), which is
    // the order of the copy (the fault is caught by `sc-logic` `script_session`, after a `balance`).
    assert!(caught_swap > 0, "the operand swap is never visible");
}
