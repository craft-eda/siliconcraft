use craft_wave::{ActivityOptions, BitActivity, Edge, Format, SampleOptions, Wave};

use crate::common::{act, at, bits, codes, data, decode, var};

fn all(w: &Wave) -> Vec<usize> {
    (0..w.vars().len()).collect()
}

#[test]
fn the_files_are_what_they_say() {
    let v = Wave::open(data("sim.vcd")).unwrap();
    let f = Wave::open(data("sim.fst")).unwrap();
    assert_eq!(v.format(), Format::Vcd);
    assert_eq!(f.format(), Format::Fst);
    assert_eq!(v.end_time(), Some(100_000));
    assert_eq!(f.end_time(), Some(100_000));
    assert_eq!(v.timescale(), f.timescale());
    assert_eq!(v.timescale().unwrap().exponent, -12);
}

/// The VCD and the FST of each simulation: `sim_tb.v` and `dump_tb.v` (the same, with a
/// `$dumpoff` from 30 ns to 60 ns), written by Icarus Verilog.
/// `vl.vcd` and `vl.fst` are one simulation of `vl_tb.v` by Verilator, each written by its own
/// tracer.
const PAIRS: [(&str, &str); 3] = [
    ("sim.vcd", "sim.fst"),
    ("dump.vcd", "dump.fst"),
    ("vl.vcd", "vl.fst"),
];

#[test]
fn the_hierarchy_of_vcd_and_fst_is_the_same() {
    for (vf, ff) in PAIRS {
        let v = Wave::open(data(vf)).unwrap();
        let f = Wave::open(data(ff)).unwrap();
        let names = |w: &Wave| {
            let mut out = Vec::new();
            w.walk_bits(&all(w), |b| {
                out.push((b.file.to_owned(), b.normalised.to_owned(), b.index))
            });
            out
        };
        assert_eq!(names(&v), names(&f), "{vf}");
        assert_eq!(codes(v.diagnostics()), codes(f.diagnostics()), "{vf}");
    }
}

#[test]
fn vcd_and_fst_of_one_simulation_give_the_same_numbers() {
    for (vf, ff) in PAIRS {
        same_numbers(vf, ff);
    }
}

fn same_numbers(vf: &str, ff: &str) {
    let v = Wave::open(data(vf)).unwrap();
    let f = Wave::open(data(ff)).unwrap();
    for (begin, end) in [
        (None, None),
        (Some(20_000), Some(60_000)),
        (Some(33_000), Some(77_000)),
        (Some(30_000), Some(60_000)),
        (Some(45_000), None),
        (None, Some(7_000)),
        (Some(95_000), None),
    ] {
        for threads in [1, 4] {
            let o = ActivityOptions {
                begin,
                end,
                range_bytes: 0,
            };
            let av = at(threads, || v.activity(&all(&v), &o)).unwrap();
            let af = at(threads, || f.activity(&all(&f), &o)).unwrap();
            let mut names = Vec::new();
            v.walk_bits(&all(&v), |b| names.push(b.file.to_owned()));
            let mut it = names.iter();
            for (x, y) in av.bits.iter().zip(&af.bits) {
                let n = it.next().unwrap();
                assert_eq!(
                    x, y,
                    "{vf} bit {n} window {begin:?} {end:?} threads {threads}"
                );
            }
            assert_eq!(av.bits.len(), af.bits.len());
            assert_eq!(av.vars, af.vars);
            assert_eq!((av.begin, av.end), (af.begin, af.end));
            assert_eq!(codes(&av.diagnostics), codes(&af.diagnostics));
        }
    }
}

#[test]
fn the_numbers_of_the_simulation_are_the_ones_of_the_testbench() {
    // The testbench has a clock of period 10 ns (ticks are ps): it is 0 for 5 ns, 1 for 5 ns
    // and so on; u is X until 50 ns, 1 until 70 ns, then 0.
    for file in ["sim.vcd", "sim.fst"] {
        let w = Wave::open(data(file)).unwrap();
        let a = w.activity(&all(&w), &ActivityOptions::default()).unwrap();
        assert_eq!(
            bits(&a, &w, "tb.clk"),
            [act(50_000, 50_000, 0, 0, 0, 20, 0)],
            "{file}"
        );
        assert_eq!(
            bits(&a, &w, "tb.u"),
            [act(30_000, 20_000, 50_000, 0, 0, 1, 1)],
            "{file}"
        );
        // z is Z while the counter is 3 (one clock period).
        assert_eq!(bits(&a, &w, "tb.z")[0].z, 10_000, "{file}");
        // The counter is 4 bits: bit 0 toggles at every rising edge, which is 10 times.
        assert_eq!(bits(&a, &w, "tb.cnt")[0].transitions, 10, "{file}");
        assert_eq!(bits(&a, &w, "tb.cnt").len(), 4);
    }
}

#[test]
fn a_dump_off_is_unset_time_in_both_formats() {
    // The testbench dumps off from 30 ns to 60 ns: every bit is unset for 30000 ticks, and the
    // X that the simulator dumps at 30 ns is no X time and no change to X.
    for file in ["dump.vcd", "dump.fst"] {
        let w = Wave::open(data(file)).unwrap();
        let a = w.activity(&all(&w), &ActivityOptions::default()).unwrap();
        assert_eq!(
            bits(&a, &w, "tb.clk"),
            [act(35_000, 35_000, 0, 0, 30_000, 14, 0)],
            "{file}"
        );
        // u: X until 50 ns, set to 1 while the dump is off, 1 from 60 ns until 70 ns, 0 after.
        // The change to 1 happened unobserved: it is no toggle, and the X before the off is
        // 30 ns of X time.
        assert_eq!(
            bits(&a, &w, "tb.u"),
            [act(30_000, 10_000, 30_000, 0, 30_000, 1, 0)],
            "{file}"
        );
        for b in &a.bits {
            assert_eq!(b.unset, 30_000, "{file}");
            assert_eq!(b.excursions, 0, "{file}");
        }
        let note = a
            .diagnostics
            .iter()
            .find(|d| d.code().as_str() == "WAV0139")
            .unwrap_or_else(|| panic!("{file}: WAV0139"));
        assert!(
            note.message
                .contains("1 periods of 30000 ticks in the window have the dump off"),
            "{file}: {}",
            note.message
        );
        // A window inside the period holds nothing but unset time.
        let o = ActivityOptions {
            begin: Some(35_000),
            end: Some(55_000),
            ..ActivityOptions::default()
        };
        let a = w.activity(&all(&w), &o).unwrap();
        assert!(a.bits.iter().all(|b| *b
            == BitActivity {
                unset: 20_000,
                ..BitActivity::default()
            }));
    }
}

#[test]
fn a_dump_off_at_the_end_of_the_trace_has_no_time_in_either_format() {
    // `dump_end_tb.v` dumps off at 70 ns and finishes at 100 ns. Neither file has a time after
    // the dump off, so both traces end at 70 ns, with no unset time and no note, and give the
    // same numbers.
    let f = Wave::open(data("dump_end.fst")).unwrap();
    let v = Wave::open(data("dump_end.vcd")).unwrap();
    assert_eq!((f.end_time(), v.end_time()), (Some(70_000), Some(70_000)));
    let af = f.activity(&all(&f), &ActivityOptions::default()).unwrap();
    let av = v.activity(&all(&v), &ActivityOptions::default()).unwrap();
    assert_eq!(af.bits, av.bits);
    assert!(
        af.bits
            .iter()
            .all(|b| b.unset == 0 && b.zero + b.one + b.x + b.z == 70_000)
    );
    for a in [&af, &av] {
        assert!(!codes(&a.diagnostics).contains(&"WAV0139".to_owned()));
    }
}

#[test]
fn sampling_gives_the_same_cycles_in_vcd_and_fst() {
    for (vf, ff) in PAIRS {
        same_cycles(vf, ff);
    }
}

fn same_cycles(vf: &str, ff: &str) {
    let mut got = Vec::new();
    for file in [vf, ff] {
        let w = Wave::open(data(file)).unwrap();
        let o = SampleOptions {
            clock: var(&w, "tb.clk"),
            edge: Edge::Rising,
            words: 1,
            begin: None,
            end: None,
            chunk_bits: 0,
            group_bytes: 0,
        };
        // The Verilator pair has no z (a two state simulator).
        let ids: Vec<usize> = ["tb.cnt", "tb.sh", "tb.z", "tb.u"]
            .iter()
            .filter(|n| (0..w.vars().len()).any(|v| w.full_file_name(v) == **n))
            .map(|n| var(&w, n))
            .collect();
        let blocks = std::sync::Mutex::new(Vec::new());
        let r = w
            .sample(&ids, &o, |b| {
                blocks
                    .lock()
                    .unwrap()
                    .push((b.value.clone(), b.unknown.clone(), b.cycles))
            })
            .unwrap();
        got.push((
            blocks.into_inner().unwrap(),
            r.cycles,
            r.unknown_samples,
            r.clock_first_values,
            (r.first_edge, r.last_edge),
        ));
        // Every variable in its own chunk (one pass each) gives the same planes.
        let cut = SampleOptions { chunk_bits: 1, ..o };
        let out = std::sync::Mutex::new(Vec::new());
        let rc = w
            .sample(&ids, &cut, |b| out.lock().unwrap().push(b.clone()))
            .unwrap();
        assert_eq!(
            (rc.cycles, rc.unknown_samples, rc.first_edge, rc.last_edge),
            (r.cycles, r.unknown_samples, r.first_edge, r.last_edge)
        );
        assert!(r.first_edge.is_some_and(|f| f <= r.last_edge), "{file}");
        let one = std::sync::Mutex::new(Vec::new());
        w.sample(&ids, &o, |b| one.lock().unwrap().push(b.clone()))
            .unwrap();
        let bits = rc.bits;
        assert_eq!(
            decode(&out.into_inner().unwrap(), bits),
            decode(&one.into_inner().unwrap(), bits),
            "{file}"
        );
    }
    assert_eq!(got[0], got[1], "{vf}");
    // Rising edges at 5, 15, ..., 95 ns: 10 cycles; the counter before the edge is 0, 1, ...
    let (value, _, _) = &got[0].0[0];
    let cycles = got[0].1 as usize;
    let cnt: Vec<u64> = (0..cycles)
        .map(|c| (0..4).map(|b| ((value[b] >> c) & 1) << b).sum())
        .collect();
    if vf == "sim.vcd" {
        // Rising edges at 5, 15, ..., 95 ns: 10 cycles; the counter before the edge is 0, 1, ...
        assert_eq!(cnt, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(got[0].3, 0);
    } else if vf == "dump.vcd" {
        // The clock edges at 35, 45 and 55 ns are in the dump off and not in the file. The
        // counter is 0, 1, 2 before the edges at 5, 15, 25 ns, 6 before the edge at 65 ns (it
        // counted at the edges in the dump off), then 7, 8, 9. The clock is 1 from 60 ns: its
        // first value after the dump off, at the level of a rising edge, is no edge and is
        // counted.
        assert_eq!(cnt, [0, 1, 2, 6, 7, 8, 9]);
        assert_eq!(got[0].3, 1);
    }
}

#[test]
fn an_index_joined_to_the_name_gives_the_names_of_the_fst() {
    // `cnt [3:0]` (two words) becomes `cnt[3:0]` (one word): some writers do it.
    let text = std::fs::read_to_string(data("sim.vcd")).unwrap();
    assert!(text.contains("cnt [3:0]"));
    let joined = text
        .replace("cnt [3:0]", "cnt[3:0]")
        .replace("sh [7:0]", "sh[7:0]");
    let t = crate::common::Temp::new("joined.vcd", joined.as_bytes());
    let v = Wave::open(&t.0).unwrap();
    let f = Wave::open(data("sim.fst")).unwrap();
    let names = |w: &Wave| {
        let mut out = Vec::new();
        w.walk_bits(&all(w), |b| {
            out.push((
                b.file.to_owned(),
                b.normalised.to_owned(),
                b.base.to_owned(),
                b.index,
            ))
        });
        out
    };
    assert_eq!(names(&v), names(&f));
    let cnt = var(&v, "tb.cnt");
    assert_eq!(v.vars()[cnt].name(), "cnt");
    assert_eq!(v.vars()[cnt].range(), Some((3, 0)));
    // The names are the ones of the file with the index in its own word, and no note about a
    // missing range.
    assert_eq!(codes(v.diagnostics()), codes(f.diagnostics()));
}
