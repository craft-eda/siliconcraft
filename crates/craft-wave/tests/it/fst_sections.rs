//! FST files with several data sections: the parallel read gives what a single serial read of
//! the same trace gives, and what the VCD of the trace gives, at every thread count, size of unit
//! and size of window. The files are built by `fst_build`.

use craft_wave::{Activity, ActivityOptions, Edge, SampleBlock, SampleOptions, Wave};

use crate::common::{at, decode};
use crate::fst_build::{Sect, Trace, generated};

/// The thread counts of every comparison.
const THREADS: [usize; 5] = [1, 2, 3, 8, 28];

fn activity(w: &Wave, o: &ActivityOptions) -> Result<Activity, craft_api::diag::Diagnostic> {
    let all: Vec<usize> = (0..w.vars().len()).collect();
    w.activity(&all, o)
}

/// Everything an activity read says, for a comparison.
fn key(r: &Result<Activity, craft_api::diag::Diagnostic>) -> String {
    match r {
        Ok(a) => format!(
            "{:?} {:?} {:?}",
            (a.begin, a.end),
            a.bits,
            a.diagnostics
                .iter()
                .map(|d| format!("{d:?}"))
                .collect::<Vec<_>>()
        ),
        Err(e) => format!("{e:?}"),
    }
}

/// The bits of an activity read.
fn bits(r: &Result<Activity, craft_api::diag::Diagnostic>) -> &[craft_wave::BitActivity] {
    &r.as_ref().expect("the read").bits
}

fn open(t: &Trace) -> Wave {
    Wave::from_fst_bytes(&t.fst()).expect("the file reads")
}

/// The options that cut a small file into units of a few signals.
fn units(bytes: usize) -> ActivityOptions {
    ActivityOptions {
        range_bytes: bytes,
        ..ActivityOptions::default()
    }
}

#[test]
fn the_builder_writes_what_the_reader_reads_back() {
    // A file of one section, read serially, is the VCD of the same trace: the control of the
    // tests below.
    let t = generated(&[1, 1, 4, 2, 1], 40, 1, 7);
    let f = Wave::from_fst_bytes(&t.fst()).unwrap();
    let v = Wave::from_vcd_bytes(t.vcd().as_bytes()).unwrap();
    assert_eq!(f.vars().len(), 5);
    let (a, b) = (
        at(1, || activity(&f, &ActivityOptions::default())),
        at(1, || activity(&v, &ActivityOptions::default())),
    );
    assert_eq!(bits(&a), bits(&b));
    // There is something to count.
    assert!(bits(&a).iter().map(|b| b.transitions).sum::<u64>() > 20);
}

#[test]
fn sections_give_the_serial_activity_and_the_vcd_at_every_thread_count_and_unit() {
    for (widths, steps, seed) in [
        (vec![1u32, 1, 4, 2, 1, 1, 8], 90u64, 1u64),
        (vec![1, 1, 1], 200, 2),
        (vec![1, 3, 1, 1, 1, 1, 1, 1, 2, 1], 60, 3),
    ] {
        let one = generated(&widths, steps, 1, seed);
        let serial = at(1, || activity(&open(&one), &ActivityOptions::default()));
        let vcd = Wave::from_vcd_bytes(one.vcd().as_bytes()).unwrap();
        let twin = at(1, || activity(&vcd, &ActivityOptions::default()));
        assert_eq!(bits(&serial), bits(&twin), "the serial read is the VCD");
        for cuts in [2usize, 3, 7, 25] {
            let t = generated(&widths, steps, cuts, seed);
            assert!(t.sections.len() > 1 || cuts == 1);
            let w = open(&t);
            for threads in THREADS {
                for o in [ActivityOptions::default(), units(1), units(9), units(40)] {
                    let r = at(threads, || activity(&w, &o));
                    assert_eq!(
                        bits(&r),
                        bits(&serial),
                        "{cuts} sections, {threads} threads, units of {}",
                        o.range_bytes
                    );
                    assert_eq!(r.as_ref().unwrap().end, serial.as_ref().unwrap().end);
                }
            }
        }
    }
}

#[test]
fn windows_in_a_later_section_give_the_serial_activity() {
    let widths = [1u32, 1, 4, 1, 2];
    let one = generated(&widths, 120, 1, 11);
    let many = generated(&widths, 120, 6, 11);
    let (a, b) = (open(&one), open(&many));
    let vcd = Wave::from_vcd_bytes(many.vcd().as_bytes()).unwrap();
    for (begin, end) in [
        (None, Some(333)),
        (Some(250), None),
        (Some(250), Some(449)),
        (Some(0), Some(0)),
        (Some(5), Some(5)),
        (Some(5), Some(7)),
        (Some(590), Some(600)),
        (None, Some(100_000)),
    ] {
        let o = ActivityOptions {
            begin,
            end,
            ..ActivityOptions::default()
        };
        let want = at(1, || activity(&a, &o));
        // The VCD of the same trace, with the same window.
        let twin = at(1, || activity(&vcd, &o));
        assert_eq!(bits(&twin), bits(&want), "the VCD {begin:?} {end:?}");
        for threads in THREADS {
            for u in [0usize, 5] {
                let got = at(threads, || {
                    activity(
                        &b,
                        &ActivityOptions {
                            range_bytes: u,
                            ..o
                        },
                    )
                });
                assert_eq!(key(&got), key(&want), "{begin:?} {end:?} {threads} {u}");
            }
        }
    }
}

/// Three sections of a trace of a clock and two signals: `late` changes only in the last one,
/// `early` only in the first.
fn trace_with_a_late_signal() -> Trace {
    let ev = |t: u64, s: usize, v: &str| (t, s, v.to_owned());
    Trace {
        widths: vec![1, 1, 1],
        initial: vec!["0".into(), "0".into(), "1".into()],
        sections: vec![
            Sect {
                start: 0,
                end: 40,
                extra_times: vec![],
                events: vec![
                    ev(10, 0, "1"),
                    ev(20, 0, "0"),
                    ev(25, 1, "1"),
                    ev(30, 0, "1"),
                ],
            },
            Sect {
                start: 40,
                end: 80,
                extra_times: vec![],
                events: vec![ev(50, 0, "0"), ev(70, 0, "1")],
            },
            Sect {
                start: 80,
                end: 100,
                extra_times: vec![],
                events: vec![ev(90, 0, "0"), ev(95, 2, "0")],
            },
        ],
        ..Trace::default()
    }
}

#[test]
fn a_signal_that_changes_only_in_a_later_section_keeps_its_value_in_between() {
    let t = trace_with_a_late_signal();
    let w = open(&t);
    for threads in THREADS {
        for o in [ActivityOptions::default(), units(1)] {
            let r = at(threads, || activity(&w, &o));
            let b = bits(&r);
            // s0: the clock. s2 is 1 from the frame until 95, then 0.
            assert_eq!(
                (b[2].one, b[2].zero, b[2].unset, b[2].transitions),
                (95, 5, 0, 1),
                "{threads}"
            );
            // s1 is 0 until 25, then 1 for the rest, through two sections it never changes in.
            assert_eq!(
                (b[1].zero, b[1].one, b[1].transitions),
                (25, 75, 1),
                "{threads}"
            );
        }
    }
    // The same trace in one section and as a VCD.
    let one = at(1, || {
        activity(&open(&t.one_section()), &ActivityOptions::default())
    });
    let vcd = Wave::from_vcd_bytes(t.vcd().as_bytes()).unwrap();
    let twin = at(1, || activity(&vcd, &ActivityOptions::default()));
    let many = at(8, || activity(&w, &ActivityOptions::default()));
    assert_eq!(bits(&many), bits(&one));
    assert_eq!(bits(&many), bits(&twin));
}

#[test]
fn a_section_with_no_changes_is_nothing_and_the_value_goes_through_it() {
    let mut t = trace_with_a_late_signal();
    // The middle section has a time step and no change.
    t.sections[1].events.clear();
    t.sections[1].extra_times = vec![60];
    let w = open(&t);
    let one = at(1, || {
        activity(&open(&t.one_section()), &ActivityOptions::default())
    });
    for threads in THREADS {
        for o in [ActivityOptions::default(), units(1)] {
            let r = at(threads, || activity(&w, &o));
            assert_eq!(bits(&r), bits(&one), "{threads}");
        }
    }
    // s0 is 1 from 30 to 90.
    assert_eq!(bits(&one)[0].one, 10 + 60);
}

#[test]
fn a_dump_off_across_a_section_boundary_is_unset_time_in_both_sections() {
    let mut t = generated(&[1, 1, 3, 1], 80, 5, 21);
    // Off inside the first section, on inside the fourth, off again at the end of the fourth
    // and on at the very time a section starts.
    let starts: Vec<u64> = t.sections.iter().map(|s| s.start).collect();
    t.dumps = vec![
        (60, false),
        (starts[3], true),
        (starts[4] + 3, false),
        (starts[4] + 8, true),
    ];
    let w = open(&t);
    let one = at(1, || {
        activity(&open(&t.one_section()), &ActivityOptions::default())
    });
    let vcd = Wave::from_vcd_bytes(t.vcd().as_bytes()).unwrap();
    let twin = at(1, || activity(&vcd, &ActivityOptions::default()));
    assert_eq!(bits(&one), bits(&twin), "the serial read is the VCD");
    assert!(
        bits(&one).iter().all(|b| b.unset > 0),
        "the dump was off for a while"
    );
    for threads in THREADS {
        for o in [ActivityOptions::default(), units(1), units(11)] {
            let r = at(threads, || activity(&w, &o));
            assert_eq!(key(&r), key(&one), "{threads} {}", o.range_bytes);
        }
    }
    // A window that ends inside the off period.
    for end in [
        61u64,
        70,
        starts[3] - 1,
        starts[3],
        starts[4] + 3,
        starts[4] + 5,
    ] {
        let o = ActivityOptions {
            end: Some(end),
            ..ActivityOptions::default()
        };
        let want = at(1, || activity(&open(&t.one_section()), &o));
        let got = at(8, || activity(&w, &o));
        assert_eq!(key(&got), key(&want), "end {end}");
    }
}

/// The unpacked bytes at which the groups of the runs of a section close: the default (one
/// group), a group of one run, and groups of a few runs.
const GROUPS: [usize; 4] = [0, 1, 150, 600];

fn sample_all(
    w: &Wave,
    clock: usize,
    words: usize,
    chunk_bits: usize,
    window: (Option<u64>, Option<u64>),
) -> (String, Vec<SampleBlock>) {
    sample_runs_all(w, clock, words, chunk_bits, 0, window)
}

/// [`sample_all`] with the runs of a chunk cut at `run` bits and bytes (0 is the default).
fn sample_runs_all(
    w: &Wave,
    clock: usize,
    words: usize,
    chunk_bits: usize,
    run: usize,
    window: (Option<u64>, Option<u64>),
) -> (String, Vec<SampleBlock>) {
    sample_groups_all(w, clock, words, chunk_bits, (run, 0), window)
}

/// [`sample_runs_all`] with the runs of a section loaded in groups that close at `group` unpacked
/// bytes (0 is the default); `runs_groups` is the run size and the group size.
fn sample_groups_all(
    w: &Wave,
    clock: usize,
    words: usize,
    chunk_bits: usize,
    (run, group): (usize, usize),
    window: (Option<u64>, Option<u64>),
) -> (String, Vec<SampleBlock>) {
    let vars: Vec<usize> = (0..w.vars().len()).collect();
    let mut blocks = Vec::new();
    let r = w.sample_groups(
        &vars,
        &SampleOptions {
            clock,
            edge: Edge::Rising,
            words,
            begin: window.0,
            end: window.1,
            chunk_bits,
            group_bytes: 0,
        },
        run,
        group,
        |b| blocks.push(b.clone()),
    );
    assert!(
        blocks
            .windows(2)
            .all(|p| (p[0].first_cycle, p[0].first_bit) < (p[1].first_cycle, p[1].first_bit)),
        "the blocks arrive by cycle block, then first bit"
    );
    let head = match r {
        Ok(r) => format!(
            "{:?} {:?}",
            (
                r.cycles,
                r.bits,
                r.unknown_samples,
                r.clock_unknown_changes,
                r.clock_first_values
            ),
            r.diagnostics
                .iter()
                .map(|d| format!("{d:?}"))
                .collect::<Vec<_>>()
        ),
        Err(e) => format!("{e:?}"),
    };
    (head, blocks)
}

fn blocks_key(b: &[SampleBlock]) -> String {
    format!("{b:?}")
}

#[test]
fn sections_give_the_serial_samples_and_the_vcd_at_every_thread_count() {
    let widths = [1u32, 1, 4, 2, 1, 1, 8, 1];
    let bits: usize = widths.iter().map(|&w| w as usize).sum();
    for (steps, seed) in [(150u64, 5u64), (400, 6)] {
        let one = generated(&widths, steps, 1, seed);
        let vcd = Wave::from_vcd_bytes(one.vcd().as_bytes()).unwrap();
        let serial_w = open(&one);
        for words in [1usize, 2] {
            for chunk_bits in [3usize, 9, 0] {
                let (head, want) = at(1, || {
                    sample_all(&serial_w, 0, words, chunk_bits, (None, None))
                });
                let (_, twin) = at(1, || sample_all(&vcd, 0, words, chunk_bits, (None, None)));
                assert_eq!(decode(&want, bits), decode(&twin, bits), "the VCD");
                for cuts in [2usize, 5, 31] {
                    let w = open(&generated(&widths, steps, cuts, seed));
                    for threads in THREADS {
                        for run in [0usize, 1, 2] {
                            for group in GROUPS {
                                let (h, got) = at(threads, || {
                                    sample_groups_all(
                                        &w,
                                        0,
                                        words,
                                        chunk_bits,
                                        (run, group),
                                        (None, None),
                                    )
                                });
                                assert_eq!(h, head, "{cuts} sections {threads} threads {run}");
                                assert_eq!(
                                    blocks_key(&got),
                                    blocks_key(&want),
                                    "{cuts} sections {threads} threads {words} words {chunk_bits} bits runs of {run} groups of {group}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_window_of_edges_in_a_later_section_gives_the_serial_samples() {
    let widths = [1u32, 1, 4, 1];
    let one = open(&generated(&widths, 300, 1, 9));
    let trace = generated(&widths, 300, 9, 9);
    let many = open(&trace);
    let vcd = Wave::from_vcd_bytes(trace.vcd().as_bytes()).unwrap();
    for window in [
        (None, Some(777)),
        (Some(400), None),
        (Some(400), Some(900)),
        (Some(5), Some(5)),
        (Some(1500), Some(1500)),
        (Some(1490), Some(10_000)),
    ] {
        let (head, want) = at(1, || sample_all(&one, 0, 1, 3, window));
        // The VCD of the same trace, with the same window.
        let (_, twin) = at(1, || sample_all(&vcd, 0, 1, 3, window));
        assert_eq!(decode(&want, 7), decode(&twin, 7), "the VCD {window:?}");
        for threads in THREADS {
            for run in [0usize, 1] {
                for group in GROUPS {
                    let (h, got) = at(threads, || {
                        sample_groups_all(&many, 0, 1, 3, (run, group), window)
                    });
                    assert_eq!(h, head, "{window:?} {threads} {run} {group}");
                    assert_eq!(
                        blocks_key(&got),
                        blocks_key(&want),
                        "{window:?} {threads} {run} {group}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_dump_off_across_a_section_boundary_gives_the_serial_samples() {
    let mut t = generated(&[1, 1, 3, 1], 120, 6, 31);
    let starts: Vec<u64> = t.sections.iter().map(|s| s.start).collect();
    t.dumps = vec![
        (63, false),
        (starts[3], true),
        (starts[4] + 3, false),
        (starts[4] + 8, true),
    ];
    let one = open(&t.one_section());
    let w = open(&t);
    let vcd = Wave::from_vcd_bytes(t.vcd().as_bytes()).unwrap();
    let (head, want) = at(1, || sample_all(&one, 0, 1, 3, (None, None)));
    let (_, twin) = at(1, || sample_all(&vcd, 0, 1, 3, (None, None)));
    assert_eq!(decode(&want, 6), decode(&twin, 6), "the VCD");
    for threads in THREADS {
        for run in [0usize, 1] {
            for group in GROUPS {
                let (h, got) = at(threads, || {
                    sample_groups_all(&w, 0, 1, 3, (run, group), (None, None))
                });
                assert_eq!(h, head, "{threads} {run} {group}");
                assert_eq!(
                    blocks_key(&got),
                    blocks_key(&want),
                    "{threads} {run} {group}"
                );
            }
        }
    }
}

#[test]
fn slices_of_a_long_section_and_runs_of_every_size_give_the_same_blocks() {
    // 9000 time steps in two sections: each section is cut into slices of time steps.
    let widths = [1u32, 1, 2, 1, 1];
    let one = open(&generated(&widths, 9000, 1, 41));
    let two = open(&generated(&widths, 9000, 2, 41));
    let (head, want) = at(1, || sample_all(&one, 0, 1, 5, (None, None)));
    for threads in [1usize, 8] {
        for run in [0usize, 1, 2] {
            for group in [0usize, 1, 20_000] {
                let (h, got) = at(threads, || {
                    sample_groups_all(&two, 0, 1, 5, (run, group), (None, None))
                });
                assert_eq!(h, head, "{threads} {run} {group}");
                assert_eq!(
                    blocks_key(&got),
                    blocks_key(&want),
                    "{threads} {run} {group}"
                );
            }
        }
    }
}

/// The file of `t` with the time table of the sections `which` one step short: the last change of
/// each has no time. The step count of a time table is the last 8 bytes of its block.
fn cut_time_tables(t: &Trace, which: &[usize]) -> Vec<u8> {
    let mut file = t.fst();
    let mut at_end = Vec::new();
    let mut pos = 330usize;
    while pos < file.len() && file[pos] == 1 {
        let len = u64::from_be_bytes(file[pos + 1..pos + 9].try_into().unwrap()) as usize;
        pos += 1 + len;
        at_end.push(pos);
    }
    assert_eq!(at_end.len(), t.sections.len());
    for &s in which {
        let p = at_end[s] - 8;
        let steps = u64::from_be_bytes(file[p..p + 8].try_into().unwrap());
        file[p..p + 8].copy_from_slice(&(steps - 1).to_be_bytes());
    }
    file
}

#[test]
fn errors_come_in_the_order_of_the_file_and_the_same_blocks_before_them() {
    // A section whose time table is shorter than a chain: the read fails in that section.
    let t = generated(&[1, 1, 2, 1], 800, 6, 51);
    let bytes_ok = t.fst();
    let good = Wave::from_fst_bytes(&bytes_ok).unwrap();
    let (_, all_blocks) = at(1, || sample_all(&good, 0, 1, 2, (None, None)));
    assert!(!all_blocks.is_empty());
    // Cut the time table of sections 2 and 4 by one step: its last change has no time.
    assert!(t.sections.len() >= 5);
    let file = cut_time_tables(&t, &[2, 4]);
    let w = Wave::from_fst_bytes(&file).unwrap();
    let a = at(1, || activity(&w, &ActivityOptions::default()));
    let mut e = a.as_ref().expect_err("an error").clone();
    assert_eq!(e.code().as_str(), "WAV0104");
    assert!(
        e.message.contains("a change is after the time table"),
        "{}",
        e.message
    );
    // The second error of the file is listed too, after the first.
    assert_eq!(e.take_related().len(), 1);
    for threads in THREADS {
        for o in [ActivityOptions::default(), units(1)] {
            let r = at(threads, || activity(&w, &o));
            let again = at(1, || activity(&w, &o));
            assert_eq!(key(&r), key(&again), "{threads} {}", o.range_bytes);
        }
    }
    let (head, want) = at(1, || sample_all(&w, 0, 1, 2, (None, None)));
    assert!(head.contains("WAV0104"), "{head}");
    // Blocks of the sections before the broken one were delivered, and no more.
    assert!(!want.is_empty() && want.len() < all_blocks.len());
    for threads in THREADS {
        // The runs of the chunks: the clock error is raised before its section is given, and a
        // run's error at its slice, so these hold for any cut into runs of the same chunks.
        let (h, got) = at(threads, || sample_all(&w, 0, 1, 2, (None, None)));
        assert_eq!(h, head, "{threads}");
        assert_eq!(blocks_key(&got), blocks_key(&want), "{threads}");
        for run in [0usize, 1] {
            for group in GROUPS {
                let (h, got) = at(threads, || {
                    sample_groups_all(&w, 0, 1, 2, (run, group), (None, None))
                });
                assert_eq!(h, head, "{threads} {run} {group}");
                assert_eq!(
                    blocks_key(&got),
                    blocks_key(&want),
                    "{threads} {run} {group}"
                );
            }
        }
    }
}

/// A generated trace whose last time step has no change of the clock, so that a time table that
/// is one step short fails the runs of the data and not the clock.
fn data_ends_the_trace(widths: &[u32], steps: u64, cuts: usize, seed: u64) -> Trace {
    let mut t = generated(widths, steps, cuts, seed);
    let last = t.sections.last_mut().expect("a section");
    let end = last.events.last().expect("an event").0;
    last.events.retain(|e| !(e.0 == end && e.1 == 0));
    assert!(last.events.iter().any(|e| e.0 == end), "data at the end");
    t
}

#[test]
fn an_error_in_a_late_slice_gives_the_same_blocks_and_error_for_every_group() {
    // The last section has a time table one step short, so the runs of the data fail in its last
    // slice while the clock reads well, and the blocks of the slices before it are delivered:
    // slice by slice, as the read in slices does. The groups run the runs one after the other,
    // and the replay must give the same blocks and the same error. One case has the error in the
    // second slice, one in the third (two slices of blocks before it).
    for (steps, cuts) in [(6000u64, 1usize), (13_000, 1), (14_000, 2)] {
        let t = data_ends_the_trace(&[1, 1, 2, 1, 1, 1], steps, cuts, 71);
        let good = Wave::from_fst_bytes(&t.fst()).unwrap();
        let (_, all) = at(1, || sample_all(&good, 0, 1, 2, (None, None)));
        let w = Wave::from_fst_bytes(&cut_time_tables(&t, &[t.sections.len() - 1])).unwrap();
        for run in [0usize, 1, 2] {
            let (head, want) = at(1, || sample_groups_all(&w, 0, 1, 2, (run, 0), (None, None)));
            assert!(head.contains("WAV0104"), "{head}");
            assert!(head.contains("a change is after the time table"), "{head}");
            assert!(
                !want.is_empty() && want.len() < all.len(),
                "{steps} {cuts}: {} of {}",
                want.len(),
                all.len()
            );
            for threads in [1usize, 2, 8] {
                for group in [0usize, 1, 3000, 20_000] {
                    let (h, got) = at(threads, || {
                        sample_groups_all(&w, 0, 1, 2, (run, group), (None, None))
                    });
                    assert_eq!(h, head, "{steps} {threads} {run} {group}");
                    assert_eq!(
                        blocks_key(&got),
                        blocks_key(&want),
                        "{steps} {threads} {run} {group}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_list_of_errors_stops_at_sixteen_with_wav0144_at_every_thread_count() {
    // 24 sections, 20 of them with a time table that is one step short.
    let t = generated(&[1, 1, 2, 1], 900, 24, 61);
    let broken: Vec<usize> = (1..=20).collect();
    let w = Wave::from_fst_bytes(&cut_time_tables(&t, &broken)).unwrap();
    let want = at(1, || activity(&w, &ActivityOptions::default()));
    let mut e = want.as_ref().expect_err("an error").clone();
    assert_eq!(e.code().as_str(), "WAV0104");
    assert!(
        e.message.contains("a change is after the time table"),
        "{}",
        e.message
    );
    let related = e.take_related();
    // The first error, 15 more and the note: no more than 16 are listed.
    assert_eq!(related.len(), 16);
    assert!(related[..15].iter().all(|d| d.code().as_str() == "WAV0104"));
    assert_eq!(related[15].code().as_str(), "WAV0144");
    assert!(
        related[15]
            .message
            .contains("more errors in <memory>, the list stops at 16"),
        "{}",
        related[15].message
    );
    for threads in THREADS {
        for o in [ActivityOptions::default(), units(1)] {
            let again = at(1, || activity(&w, &o));
            let r = at(threads, || activity(&w, &o));
            assert_eq!(key(&r), key(&again), "{threads} {}", o.range_bytes);
        }
    }
    // Exactly 16 errors are listed, with no note.
    let w = Wave::from_fst_bytes(&cut_time_tables(&t, &broken[..16])).unwrap();
    for threads in THREADS {
        let mut e =
            at(threads, || activity(&w, &ActivityOptions::default())).expect_err("an error");
        let related = e.take_related();
        assert_eq!(related.len(), 15, "{threads}");
        assert!(related.iter().all(|d| d.code().as_str() == "WAV0104"));
    }
}

/// Counts the notes of values of other states in a sampling of all variables.
fn wav0111(w: &Wave, chunk_bits: usize, run: usize) -> Vec<String> {
    let vars: Vec<usize> = (0..w.vars().len()).collect();
    let r = w
        .sample_runs(
            &vars,
            &SampleOptions {
                clock: 0,
                edge: Edge::Rising,
                words: 1,
                begin: None,
                end: None,
                chunk_bits,
                group_bytes: 0,
            },
            run,
            |_| {},
        )
        .unwrap();
    r.diagnostics
        .iter()
        .filter(|d| d.code().as_str() == "WAV0111")
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn values_of_other_states_are_counted_once_whatever_the_chunks() {
    // The clock (s0) has a `u`, s1 an `h`, and s2 two characters of other states. The variable
    // `a0` shares the signal of s1, so with one bit per chunk the signal is in two chunks, and
    // the clock is a variable of its own, in a chunk, as well as the clock of every chunk.
    let ev = |t: u64, s: usize, v: &str| (t, s, v.to_owned());
    let t = Trace {
        widths: vec![1, 1, 2],
        initial: vec!["0".into(), "0".into(), "00".into()],
        sections: vec![Sect {
            start: 0,
            end: 100,
            extra_times: vec![],
            events: vec![
                ev(10, 0, "1"),
                ev(15, 0, "u"),
                ev(20, 0, "1"),
                ev(25, 1, "h"),
                ev(30, 0, "0"),
                ev(40, 1, "1"),
                ev(50, 2, "hl"),
            ],
        }],
        var_aliases: vec![1],
        ..Trace::default()
    };
    let w = open(&t);
    let want = "4 values outside 0, 1, X, Z, counted as X, first in top.s0";
    for chunk_bits in [0usize, 1, 2, 3] {
        for run in [0usize, 1, 2] {
            for threads in THREADS {
                let got = at(threads, || wav0111(&w, chunk_bits, run));
                assert_eq!(got, vec![want.to_owned()], "{chunk_bits} {run} {threads}");
            }
        }
    }
    // The activity counts the same.
    let a = at(1, || activity(&w, &ActivityOptions::default())).unwrap();
    let note = a
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "WAV0111")
        .expect("a note");
    assert!(note.message.contains("4 values"), "{}", note.message);
}

#[test]
fn lz4_chains_aliased_chains_and_shared_signals_give_the_numbers_of_the_vcd() {
    // Signals 4 and 7 have the chains of 1 and 5 in the table of every section; the variables
    // `a0` and `a1` share the signals 2 and 6; every chain is an LZ4 block.
    let widths = [1u32, 1, 4, 2, 1, 1, 8, 1];
    let base = generated(&widths, 150, 5, 8);
    let mut t = base.with_chain_aliases(&[(4, 1), (7, 5)]);
    t.var_aliases = vec![2, 6];
    let mut raw = t.clone();
    raw.lz4 = false;
    t.lz4 = true;
    let nbits: usize = widths.iter().map(|&w| w as usize).sum::<usize>() + 4 + 8;
    let vcd = Wave::from_vcd_bytes(t.vcd().as_bytes()).unwrap();
    let packed = open(&t);
    assert_eq!(packed.vars().len(), 10);
    let want = at(1, || activity(&vcd, &ActivityOptions::default()));
    let (head, blocks) = at(1, || {
        sample_all(&open(&raw.one_section()), 0, 1, 5, (None, None))
    });
    let (_, twin) = at(1, || sample_all(&vcd, 0, 1, 5, (None, None)));
    assert_eq!(decode(&blocks, nbits), decode(&twin, nbits), "the VCD");
    assert!(bits_have_changes(&want));
    for threads in THREADS {
        for o in [ActivityOptions::default(), units(1), units(9)] {
            let r = at(threads, || activity(&packed, &o));
            assert_eq!(bits(&r), bits(&want), "{threads} {}", o.range_bytes);
            let r = at(threads, || activity(&open(&raw), &o));
            assert_eq!(bits(&r), bits(&want), "raw {threads}");
        }
        for run in [0usize, 1, 2] {
            for group in GROUPS {
                let (h, got) = at(threads, || {
                    sample_groups_all(&packed, 0, 1, 5, (run, group), (None, None))
                });
                assert_eq!(h, head, "{threads} {run} {group}");
                assert_eq!(
                    blocks_key(&got),
                    blocks_key(&blocks),
                    "{threads} {run} {group}"
                );
            }
        }
    }
}

fn bits_have_changes(r: &Result<Activity, craft_api::diag::Diagnostic>) -> bool {
    bits(r).iter().map(|b| b.transitions).sum::<u64>() > 50
}
