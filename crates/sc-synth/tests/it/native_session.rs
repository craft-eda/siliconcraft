//! J1: the answers of the job in a scratch session (`native::run_session`) are the answers of the
//! conversion path (`native::run`) byte for byte, for both recipes and 3000 conflicts.
//!
//! The rows are `tests/data/logic_opt_jobs/` (`<n>_in.aig`, the old answers `<n>_first.aig` and
//! `<n>_last.aig`, `index.tsv` in the layout of `sc_logic::parity`): job files that the stage
//! `logic_opt` sent to the worker (`record` mode of `sc-fake-abc`), with the answers of the
//! conversion path. CI reads them; the ignored tests run every job file of `SC_LOGIC_FILES`
//! (`:` separated) on both paths in a release build, and record the rows:
//!
//! `SC_LOGIC_FILES=a.aig:b.aig cargo nextest run --release -p sc-synth --run-ignored only
//! native_session --no-capture`

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on recorded files"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sc_bit::aiger::{Aig, Format, read, write};
use sc_kernel::Job;
use sc_logic::Faults;
use sc_logic::plain::ReadFaults;
use sc_synth::logic_opt::abc::{Answers, First};
use sc_synth::logic_opt::native::{run, run_session, run_session_with};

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

fn old(job: &Aig, recipes: u32) -> (Option<Vec<u8>>, Vec<u8>) {
    answer_bytes(&run(job, recipes, CONFLICTS, &Job::default()).expect("the conversion path"))
}

fn new(job: &Aig, recipes: u32) -> (Option<Vec<u8>>, Vec<u8>) {
    answer_bytes(&run_session(job, recipes, CONFLICTS, &Job::default()).expect("the session"))
}

fn first_difference(a: &[u8], b: &[u8]) -> String {
    match a.iter().zip(b).position(|(x, y)| x != y) {
        Some(i) => format!("byte {i}: {} against {}", a[i], b[i]),
        None => format!("lengths {} and {}", a.len(), b.len()),
    }
}

#[test]
fn native_session_equals_conversion() {
    let rows = sc_logic::parity::rows(&data_dir(), "logic_opt_jobs").unwrap();
    assert!(rows.len() >= 5, "{} rows", rows.len());
    for r in &rows {
        let job = read_file(&r.input);
        let first_path = PathBuf::from(r.expected.to_string_lossy().replace("_last", "_first"));
        let stored = (
            Some(std::fs::read(&first_path).unwrap()),
            std::fs::read(&r.expected).unwrap(),
        );
        // the stored answers are those of the conversion path (a re-run, in the one binary)
        assert_eq!(
            old(&job, 2),
            stored,
            "{}: the stored rows are stale",
            r.name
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
        // one recipe: the current script alone
        assert_eq!(new(&job, 1), old(&job, 1), "{} recipe 1", r.name);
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
    assert!(run_session(&dup, 2, CONFLICTS, &Job::default()).is_ok());
}

fn files() -> Vec<String> {
    std::env::var("SC_LOGIC_FILES")
        .unwrap_or_default()
        .split(':')
        .filter(|f| !f.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Every job file of `SC_LOGIC_FILES` on both paths, both answers, both recipe counts. Prints a
/// line for each job and the counts, and fails on the first byte of the first job that differs
/// after all jobs ran.
#[test]
#[ignore = "release run over SC_LOGIC_FILES"]
fn native_session_equals_conversion_on_recorded_jobs() {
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
        let o = old(&job, 2);
        let n = new(&job, 2);
        let o1 = old(&job, 1);
        let n1 = new(&job, 1);
        let same = o == n && o1 == n1;
        jobs += 1;
        equal += usize::from(same);
        println!(
            "JOB {f} ands_in {} ands_last {} first_eq {} last_eq {} recipe1_eq {}",
            job.ands.len(),
            read(&o.1, "o").map_or(0, |a| a.ands.len()),
            o.0 == n.0,
            o.1 == n.1,
            o1 == n1,
        );
        if !same {
            diffs.push(format!("{f}: last {}", first_difference(&o.1, &n.1)));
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
            *count += usize::from(b != o);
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

/// Records the rows of `tests/data/logic_opt_jobs/` from the smallest job files of
/// `SC_LOGIC_FILES` with at least `SC_ROWS_MIN_ANDS` (default 30) gates, within `SC_ROWS_BYTES`
/// (default 900000) bytes of the three files of the rows;
/// `SC_ROWS_COMMIT` the commit of the tree the old answers come from, `SC_ROWS_DATE` the day.
#[test]
#[ignore = "writes tests/data/logic_opt_jobs"]
fn record_the_job_rows() {
    let budget: usize = std::env::var("SC_ROWS_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(900_000);
    let commit = std::env::var("SC_ROWS_COMMIT").expect("SC_ROWS_COMMIT");
    let date = std::env::var("SC_ROWS_DATE").expect("SC_ROWS_DATE");
    let min_ands: usize = std::env::var("SC_ROWS_MIN_ANDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    let mut jobs: Vec<(usize, Aig)> = files()
        .iter()
        .map(|f| read_file(Path::new(f)))
        .filter(|a| a.ands.len() >= min_ands)
        .map(|a| (bytes(&a).len(), a))
        .collect();
    jobs.sort_by_key(|(n, _)| *n);
    let dir = data_dir().join("logic_opt_jobs");
    std::fs::create_dir_all(&dir).unwrap();
    let mut index = String::from("name\tinput\texpected\ttool\tcommand\tcommit\tdate\n");
    let (mut used, mut seen) = (0usize, std::collections::BTreeSet::new());
    for (_, job) in jobs {
        let input = bytes(&job);
        if !seen.insert(input.clone()) {
            continue;
        }
        let (first, last) = old(&job, 2);
        let size = input.len() + first.as_ref().unwrap().len() + last.len();
        if used + size > budget {
            break;
        }
        used += size;
        let n = format!("{:02}", seen.len() - 1);
        std::fs::write(dir.join(format!("{n}_in.aig")), &input).unwrap();
        std::fs::write(dir.join(format!("{n}_first.aig")), first.unwrap()).unwrap();
        std::fs::write(dir.join(format!("{n}_last.aig")), last).unwrap();
        writeln!(
            index,
            "{n}\t{n}_in.aig\t{n}_last.aig\tsc-synth\tnative::run recipes 2 conflicts {CONFLICTS} (first: the current script alone)\t{commit}\t{date}"
        )
        .unwrap();
    }
    std::fs::write(dir.join("index.tsv"), index).unwrap();
    println!("recorded {} jobs, {used} bytes", seen.len());
}
