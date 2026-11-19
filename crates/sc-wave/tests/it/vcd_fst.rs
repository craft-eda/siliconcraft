use sc_wave::{ActivityOptions, Edge, Format, SampleOptions, Wave};

use crate::common::{act, bits, codes, data, var};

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

#[test]
fn the_hierarchy_of_vcd_and_fst_is_the_same() {
    let v = Wave::open(data("sim.vcd")).unwrap();
    let f = Wave::open(data("sim.fst")).unwrap();
    let names = |w: &Wave| {
        let mut out = Vec::new();
        w.walk_bits(&all(w), |b| {
            out.push((b.file.to_owned(), b.normalised.to_owned(), b.index))
        });
        out
    };
    assert_eq!(names(&v), names(&f));
    assert_eq!(codes(v.diagnostics()), codes(f.diagnostics()));
}

#[test]
fn vcd_and_fst_of_one_simulation_give_the_same_numbers() {
    let v = Wave::open(data("sim.vcd")).unwrap();
    let f = Wave::open(data("sim.fst")).unwrap();
    for (begin, end) in [
        (None, None),
        (Some(20_000), Some(60_000)),
        (Some(33_000), Some(77_000)),
        (None, Some(7_000)),
        (Some(95_000), None),
    ] {
        for threads in [1, 4] {
            let o = ActivityOptions {
                begin,
                end,
                threads,
                range_bytes: 0,
            };
            let av = v.activity(&all(&v), &o).unwrap();
            let af = f.activity(&all(&f), &o).unwrap();
            let mut names = Vec::new();
            v.walk_bits(&all(&v), |b| names.push(b.file.to_owned()));
            let mut it = names.iter();
            for (x, y) in av.bits.iter().zip(&af.bits) {
                let n = it.next().unwrap();
                assert_eq!(x, y, "bit {n} window {begin:?} {end:?} threads {threads}");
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
fn sampling_gives_the_same_cycles_in_vcd_and_fst() {
    let mut got = Vec::new();
    for file in ["sim.vcd", "sim.fst"] {
        let w = Wave::open(data(file)).unwrap();
        let o = SampleOptions {
            clock: var(&w, "tb.clk"),
            edge: Edge::Rising,
            words: 1,
            begin: None,
            end: None,
        };
        let ids = [
            var(&w, "tb.cnt"),
            var(&w, "tb.sh"),
            var(&w, "tb.z"),
            var(&w, "tb.u"),
        ];
        let mut blocks = Vec::new();
        let r = w
            .sample(&ids, &o, |b| {
                blocks.push((b.value.clone(), b.unknown.clone(), b.cycles))
            })
            .unwrap();
        got.push((blocks, r.cycles, r.unknown_samples));
    }
    assert_eq!(got[0], got[1]);
    // Rising edges at 5, 15, ..., 95 ns: 10 cycles; the counter before the edge is 0, 1, ...
    assert_eq!(got[0].1, 10);
    let (value, _, _) = &got[0].0[0];
    let cnt: Vec<u64> = (0..10)
        .map(|c| (0..4).map(|b| ((value[b] >> c) & 1) << b).sum())
        .collect();
    assert_eq!(cnt, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
}
