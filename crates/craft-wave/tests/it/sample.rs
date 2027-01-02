use craft_wave::{Edge, SampleBlock, SampleOptions, Wave};

use crate::common::{Temp, at, codes, data, decode, var};

fn opts(w: &Wave, clock: &str, edge: Edge, words: usize) -> SampleOptions {
    SampleOptions {
        clock: var(w, clock),
        edge,
        words,
        begin: None,
        end: None,
        chunk_bits: 0,
        group_bytes: 0,
    }
}

fn blocks(
    w: &Wave,
    vars: &[&str],
    o: &SampleOptions,
) -> (Vec<SampleBlock>, craft_wave::SampleReport) {
    let ids: Vec<usize> = vars.iter().map(|n| var(w, n)).collect();
    let out = std::sync::Mutex::new(Vec::new());
    let r = w
        .sample(&ids, o, |b| out.lock().unwrap().push(b.clone()))
        .unwrap();
    let mut out = out.into_inner().unwrap();
    out.sort_by_key(|b| (b.first_bit, b.first_cycle));
    (out, r)
}

#[test]
fn rising_edges_take_the_value_before_the_edge() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    // clk rises at 5 and 15. Bits: esc, bus[0..3], y.
    let (b, r) = blocks(
        &w,
        &["top.\\esc[1]", "top.bus", "top.sub.y"],
        &opts(&w, "top.clk", Edge::Rising, 1),
    );
    assert_eq!(b.len(), 1);
    assert_eq!(
        (b[0].first_cycle, b[0].cycles, b[0].bits, b[0].words),
        (0, 2, 6, 1)
    );
    // esc 0 then 1; bus 0000 then 0111 (it changed at 5 and at 10, the edge at 5 sees 0000);
    // y: x (changes at 5) then z.
    assert_eq!(b[0].value, [0b10, 0b10, 0b10, 0b10, 0, 0]);
    assert_eq!(b[0].unknown, [0, 0, 0, 0, 0, 0b11]);
    assert_eq!(r.cycles, 2);
    // The edges are at 5 and 15.
    assert_eq!((r.first_edge, r.last_edge), (Some(5), 15));
    assert_eq!(r.unknown_samples, 2);
    assert_eq!(codes(&r.diagnostics), ["WAV0122"]);
}

#[test]
fn both_edges_and_falling_edges() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let names = ["top.\\esc[1]", "top.bus", "top.sub.y"];
    // Edges at 5, 10, 15. esc: 0, 0, 1. bus[0]: 0, 1, 1. y: x, 1, z.
    let (b, r) = blocks(&w, &names, &opts(&w, "top.clk", Edge::Both, 1));
    assert_eq!(b[0].cycles, 3);
    assert_eq!(b[0].value[0], 0b100);
    assert_eq!(b[0].value[1], 0b110);
    assert_eq!(b[0].value[5], 0b010);
    assert_eq!(b[0].unknown[5], 0b101);
    assert_eq!(r.unknown_samples, 2);
    // Falling: only the edge at 10: esc 0, bus 0101, y 1.
    let (b, r) = blocks(&w, &names, &opts(&w, "top.clk", Edge::Falling, 1));
    assert_eq!(b[0].cycles, 1);
    assert_eq!(b[0].value, [0, 1, 0, 1, 0, 1]);
    assert_eq!(b[0].unknown, [0; 6]);
    assert_eq!(codes(&r.diagnostics), Vec::<String>::new());
}

#[test]
fn the_window_selects_edges() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let names = ["top.\\esc[1]"];
    let mut o = opts(&w, "top.clk", Edge::Rising, 1);
    o.begin = Some(10);
    let (b, _) = blocks(&w, &names, &o);
    assert_eq!((b[0].cycles, b[0].value[0]), (1, 1));
    o.begin = None;
    o.end = Some(12);
    let (b, _) = blocks(&w, &names, &o);
    assert_eq!((b[0].cycles, b[0].value[0]), (1, 0));
    o.begin = Some(16);
    o.end = None;
    let (b, r) = blocks(&w, &names, &o);
    assert!(b.is_empty());
    assert_eq!(r.cycles, 0);
}

#[test]
fn a_bad_clock_is_an_error_with_its_code() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let ids = [var(&w, "top.clk")];
    for clock in [var(&w, "top.bus"), var(&w, "top.sub.r"), 99] {
        let o = SampleOptions {
            clock,
            edge: Edge::Rising,
            words: 1,
            begin: None,
            end: None,
            chunk_bits: 0,
            group_bytes: 0,
        };
        let e = w.sample(&ids, &o, |_| {}).unwrap_err();
        assert_eq!(e.code().as_str(), "WAV0121", "clock {clock}");
    }
}

#[test]
fn changes_through_x_are_not_edges() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! c $end\n$var wire 1 \" d $end\n\
               $upscope $end\n$enddefinitions $end\n#0\n0!\n0\"\n#5\nx!\n#10\n1!\n1\"\n#15\n0!\n#20\n1!\n#25\n";
    let f = Temp::new("clockx.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let (b, r) = blocks(&w, &["t.d"], &opts(&w, "t.c", Edge::Rising, 1));
    // 0 -> x -> 1 is no edge; 1 -> 0 is falling; 0 -> 1 at 20 is the only rising edge.
    assert_eq!((b[0].cycles, b[0].value[0]), (1, 1));
    assert_eq!(r.clock_unknown_changes, 2);
    assert_eq!(codes(&r.diagnostics), ["WAV0120"]);
    assert!(r.diagnostics[0].message.contains("t.c"));
}

/// A VCD of `cycles` clock cycles with a counter. The counter changes at the rising edge: in
/// the file before the clock (`counter_first`) or after it.
fn counter_vcd(cycles: u32, counter_first: bool) -> String {
    let mut s = String::from(
        "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! clk $end\n\
         $var wire 8 \" cnt [7:0] $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\nb0 \"\n",
    );
    for i in 0..cycles {
        let t = 10 * u64::from(i) + 5;
        s.push_str(&format!("#{t}\n"));
        let clk = "1!\n";
        let cnt = format!("b{:b} \"\n", (i + 1) % 256);
        if counter_first {
            s.push_str(&cnt);
            s.push_str(clk);
        } else {
            s.push_str(clk);
            s.push_str(&cnt);
        }
        s.push_str(&format!("#{}\n0!\n", t + 5));
    }
    s
}

#[test]
fn blocks_hold_64_times_words_cycles_in_order() {
    for counter_first in [false, true] {
        let f = Temp::new(
            &format!("counter-{counter_first}.vcd"),
            counter_vcd(200, counter_first).as_bytes(),
        );
        let w = Wave::open(&f.0).unwrap();
        for words in [1usize, 2, 3] {
            let (b, r) = blocks(&w, &["t.cnt"], &opts(&w, "t.clk", Edge::Rising, words));
            assert_eq!(r.cycles, 200);
            assert_eq!(r.unknown_samples, 0);
            let per = 64 * words;
            let sizes: Vec<usize> = b.iter().map(|b| b.cycles).collect();
            let mut want: Vec<usize> = vec![per; 200 / per];
            if 200 % per != 0 {
                want.push(200 % per);
            }
            assert_eq!(sizes, want, "words {words}");
            let mut cycle = 0u64;
            for blk in &b {
                assert_eq!(blk.first_cycle, cycle);
                assert_eq!(blk.value.len(), 8 * words);
                for c in 0..blk.cycles {
                    // The sample at cycle i is the counter before the edge: i.
                    let mut v = 0u64;
                    for bit in 0..8 {
                        let word = blk.value[bit * words + c / 64];
                        v |= ((word >> (c % 64)) & 1) << bit;
                    }
                    assert_eq!(
                        v,
                        cycle % 256,
                        "cycle {cycle} words {words} first {counter_first}"
                    );
                    cycle += 1;
                }
                // Past the last cycle of a partial block the words are zero.
                for bit in 0..8 {
                    for c in blk.cycles..per {
                        assert_eq!((blk.value[bit * words + c / 64] >> (c % 64)) & 1, 0);
                    }
                }
            }
        }
    }
}

/// A small generator, the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// One thing the file says, in file order.
#[derive(Clone, Debug)]
enum Item {
    Time(u64),
    /// A bit (index `n` is the clock) takes a value: `b'0'`, `b'1'`, `b'x'` or `b'z'`.
    Set(usize, u8),
    Off,
    /// The dump goes on, with the values of the bits that have one (and the clock).
    On(Vec<Option<u8>>),
}

/// A random trace of `n` data bits and a clock: the text of the VCD and its items. With `dumps`
/// the dump goes off and on a few times.
fn random_trace(seed: u64, n: usize, steps: u64, dumps: bool) -> (String, Vec<Item>) {
    let mut rng = Rng(seed);
    let mut text =
        String::from("$timescale 1 ps $end\n$scope module t $end\n$var wire 1 vc clk $end\n");
    for i in 0..n {
        text.push_str(&format!("$var wire 1 v{i} d{i} $end\n"));
    }
    text.push_str("$upscope $end\n$enddefinitions $end\n");
    let id = |b: usize| {
        if b == n {
            "vc".to_owned()
        } else {
            format!("v{b}")
        }
    };
    let mut items = Vec::new();
    // The true value of every bit, also while the dump is off.
    let mut shadow: Vec<Option<u8>> = vec![None; n + 1];
    let mut off = false;
    let value = |rng: &mut Rng| b"0011xz"[rng.below(6) as usize];
    for t in 0..steps {
        let mut step: Vec<(usize, u8)> = Vec::new();
        for b in 0..n {
            if rng.below(if t == 0 { 2 } else { 7 }) == 0 {
                step.push((b, value(&mut rng)));
            }
        }
        // The clock: mostly a toggle, sometimes a glitch of two changes, sometimes X.
        let toggle = |s: Option<u8>| if s == Some(b'1') { b'0' } else { b'1' };
        match rng.below(6) {
            0 | 1 => step.push((n, toggle(shadow[n]))),
            2 => {
                step.push((n, toggle(shadow[n])));
                step.push((n, if rng.below(2) == 0 { b'0' } else { b'1' }));
            }
            3 if t > 3 => step.push((n, b'x')),
            _ => {}
        }
        if t == 0 {
            step.push((n, b'0'));
        }
        // Shuffle the changes of the step: the order in the file must not matter.
        for i in (1..step.len()).rev() {
            let j = rng.below(i as u64 + 1) as usize;
            step.swap(i, j);
        }
        let toggle_dump = dumps && t > 2 && rng.below(25) == 0;
        let mut lines = String::new();
        let mut step_items = Vec::new();
        for (b, v) in &step {
            shadow[*b] = Some(*v);
            if !off {
                lines.push_str(&format!("{}{}\n", *v as char, id(*b)));
                step_items.push(Item::Set(*b, *v));
            }
        }
        text.push_str(&format!("#{t}\n{lines}"));
        items.push(Item::Time(t));
        items.extend(step_items);
        if toggle_dump {
            if off {
                text.push_str("$dumpon\n");
                let vals = shadow.clone();
                for (b, v) in shadow.iter().enumerate() {
                    if let Some(v) = v {
                        text.push_str(&format!("{}{}\n", *v as char, id(b)));
                    }
                }
                text.push_str("$end\n");
                items.push(Item::On(vals));
            } else {
                text.push_str("$dumpoff\n");
                for b in 0..=n {
                    text.push_str(&format!("x{}\n", id(b)));
                }
                text.push_str("$end\n");
                items.push(Item::Off);
            }
            off = !off;
        }
    }
    text.push_str(&format!("#{steps}\n"));
    (text, items)
}

/// The cycles by the definitions, one bit at a time: for every edge the state of every bit
/// (data bits and then the clock) before the time of the edge. `None` is no value.
fn oracle(items: &[Item], n: usize, edge: Edge, begin: u64) -> Vec<Vec<Option<u8>>> {
    let mut state: Vec<Option<u8>> = vec![None; n + 1];
    let mut before = state.clone();
    let mut now = 0u64;
    let mut cycles: Vec<(u64, Vec<Option<u8>>)> = Vec::new();
    for it in items {
        match it {
            Item::Time(t) => {
                now = *t;
                before.clone_from(&state);
            }
            Item::Set(b, v) => {
                if *b == n {
                    let old = state[n];
                    let edge_here = match (old, *v) {
                        (Some(b'0'), b'1') => edge != Edge::Falling,
                        (Some(b'1'), b'0') => edge != Edge::Rising,
                        _ => false,
                    };
                    if edge_here && now >= begin && cycles.last().is_none_or(|(t, _)| *t != now) {
                        cycles.push((now, before.clone()));
                    }
                }
                state[*b] = Some(*v);
            }
            Item::Off => state = vec![None; n + 1],
            Item::On(vals) => {
                // The dump of the values at the time: they are the state from here on.
                state.clone_from(vals);
            }
        }
    }
    cycles.into_iter().map(|(_, s)| s).collect()
}

#[test]
fn chunks_words_and_threads_give_the_cycles_of_the_definitions() {
    let n = 200;
    for (seed, dumps) in [(1u64, false), (2, false), (3, true), (4, true)] {
        let (text, items) = random_trace(seed, n, 700, dumps);
        let f = Temp::new(&format!("random-{seed}.vcd"), text.as_bytes());
        let w = Wave::open(&f.0).unwrap();
        // Every variable in the order of the file: the clock first, then d0 to d199; the
        // oracle has the data bits and the clock last.
        let mut ids: Vec<usize> = (0..n).map(|i| var(&w, &format!("t.d{i}"))).collect();
        ids.push(var(&w, "t.clk"));
        for edge in [Edge::Rising, Edge::Falling, Edge::Both] {
            for begin in [0, 130] {
                let want = oracle(&items, n, edge, begin);
                assert!(
                    want.len() > 20,
                    "seed {seed} {edge:?}: {} cycles",
                    want.len()
                );
                for (words, chunk_bits, threads) in [
                    (1usize, 0usize, 1usize),
                    (1, 0, 8),
                    (1, 64, 1),
                    (1, 64, 3),
                    (1, 67, 8),
                    (2, 64, 8),
                    (2, 33, 3),
                    (2, 0, 3),
                ] {
                    {
                        let mut o = opts(&w, "t.clk", edge, words);
                        o.begin = Some(begin);
                        o.chunk_bits = chunk_bits;
                        let out = std::sync::Mutex::new(Vec::new());
                        let r = at(threads, || {
                            w.sample(&ids, &o, |b| out.lock().unwrap().push(b.clone()))
                        })
                        .unwrap();
                        let got = decode(&out.into_inner().unwrap(), n + 1);
                        let what = format!(
                            "seed {seed} {edge:?} begin {begin} words {words} chunk {chunk_bits} threads {threads}"
                        );
                        assert_eq!(r.cycles as usize, want.len(), "{what}");
                        assert_eq!(got.len(), want.len(), "{what}");
                        let mut unknown = 0u64;
                        for (c, (g, wnt)) in got.iter().zip(&want).enumerate() {
                            for (b, (gv, wv)) in g.iter().zip(wnt).enumerate() {
                                let expect = (*wv == Some(b'1'), !matches!(wv, Some(b'0' | b'1')));
                                assert_eq!(*gv, expect, "{what}: cycle {c} bit {b}");
                                unknown += u64::from(expect.1);
                            }
                        }
                        assert_eq!(r.unknown_samples, unknown, "{what}");
                    }
                }
            }
        }
    }
}

#[test]
fn the_chunks_are_cut_by_bits_and_named_by_their_first_bit() {
    let n = 200;
    let (text, _) = random_trace(9, n, 200, false);
    let f = Temp::new("chunks.vcd", text.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let ids: Vec<usize> = (0..n).map(|i| var(&w, &format!("t.d{i}"))).collect();
    let o = opts(&w, "t.clk", Edge::Rising, 1);
    // A chunk has 16384 bits unless the call says how many: 200 bits are one chunk at any
    // thread count.
    for (threads, chunk_bits, firsts, sizes) in [
        (1usize, 0usize, vec![0usize], vec![200usize]),
        (8, 0, vec![0], vec![200]),
        (3, 67, vec![0, 67, 134], vec![67, 67, 66]),
        (8, 64, vec![0, 64, 128, 192], vec![64, 64, 64, 8]),
        (1, 1, (0..200).collect(), vec![1; 200]),
    ] {
        let out = std::sync::Mutex::new(Vec::new());
        let o = SampleOptions { chunk_bits, ..o };
        at(threads, || {
            w.sample(&ids, &o, |b| out.lock().unwrap().push(b.clone()))
        })
        .unwrap();
        let mut got: Vec<(usize, usize)> = out
            .into_inner()
            .unwrap()
            .iter()
            .filter(|b| b.first_cycle == 0)
            .map(|b| (b.first_bit, b.bits))
            .collect();
        got.sort_unstable();
        let want: Vec<(usize, usize)> = firsts.into_iter().zip(sizes).collect();
        assert_eq!(got, want, "threads {threads} chunk {chunk_bits}");
    }
}

#[test]
fn a_clock_that_starts_late_or_after_a_dump_off_is_counted_not_an_edge() {
    let head = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! c $end\n\
                $var wire 1 \" d $end\n$upscope $end\n$enddefinitions $end\n";
    let run = |body: &str, edge: Edge| {
        let f = Temp::new("firstclk.vcd", format!("{head}{body}").as_bytes());
        let w = Wave::open(&f.0).unwrap();
        let (b, r) = blocks(&w, &["t.d"], &opts(&w, "t.c", edge, 1));
        (b.first().map_or(0, |b| b.cycles), r)
    };
    // A clock at 1 from time 0 is the initial level: no edge, nothing to report.
    let (cycles, r) = run("#0\n1!\n0\"\n#5\n0!\n#10\n1!\n#12\n", Edge::Rising);
    assert_eq!((cycles, r.clock_first_values), (1, 0));
    assert_eq!(codes(&r.diagnostics), Vec::<String>::new());
    // A clock that gets its first value 1 at time 5: at the level of a rising edge, no edge,
    // and the first cycle is missing, so it is reported.
    let (cycles, r) = run("#0\n0\"\n#5\n1!\n#10\n0!\n#15\n1!\n#20\n", Edge::Rising);
    assert_eq!((cycles, r.clock_first_values), (1, 1));
    assert_eq!(codes(&r.diagnostics), ["WAV0150"]);
    assert!(
        r.diagnostics[0]
            .message
            .contains("t.c got a value from no value 1 times"),
        "{}",
        r.diagnostics[0].message
    );
    // The same value is not the level of a falling edge for a rising clock, and the other
    // way: a first 0 at time 5 is reported for falling edges and for both.
    let (_, r) = run("#0\n0\"\n#5\n0!\n#10\n1!\n#20\n", Edge::Rising);
    assert_eq!(r.clock_first_values, 0);
    let (_, r) = run("#0\n0\"\n#5\n0!\n#10\n1!\n#20\n", Edge::Falling);
    assert_eq!(r.clock_first_values, 1);
    let (_, r) = run("#0\n0\"\n#5\n0!\n#10\n1!\n#20\n", Edge::Both);
    assert_eq!(r.clock_first_values, 1);
    // After a dump off the first value is reported even at the level of the initial one.
    let (cycles, r) = run(
        "#0\n0!\n0\"\n#5\n1!\n#6\n$dumpoff\nx!\nx\"\n$end\n#9\n$dumpon\n1!\n0\"\n$end\n#12\n0!\n#14\n1!\n#20\n",
        Edge::Rising,
    );
    // Edges: 5 and 14. The value 1 at 9 is no edge and is counted.
    assert_eq!((cycles, r.clock_first_values), (2, 1));
    assert!(codes(&r.diagnostics).contains(&"WAV0150".to_owned()));
}

#[test]
fn samples_in_a_dump_off_have_no_value() {
    let head = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! c $end\n\
                $var wire 1 \" d $end\n$upscope $end\n$enddefinitions $end\n";
    // d is 1 from 0; the dump is off from 6 to 20 with d dumped as X (not read); the clock rises
    // at 5, 15 (in the off: not in the file) and 25, and d is 0 from 22.
    let body = "#0\n0!\n1\"\n#5\n1!\n#6\n$dumpoff\nx!\nx\"\n$end\n#20\n$dumpon\n0!\n1\"\n$end\n#22\n0\"\n#25\n1!\n#30\n";
    let f = Temp::new("dumpoff_sample.vcd", format!("{head}{body}").as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let (b, r) = blocks(&w, &["t.d"], &opts(&w, "t.c", Edge::Rising, 1));
    // Two cycles (5 and 25): d is 1 before the first and 0 before the second (it fell at 22).
    // No unknown sample: the dump off holds no edge.
    assert_eq!((r.cycles, b[0].value[0], b[0].unknown[0]), (2, 0b01, 0));
    // A rising edge at 5 and the clock listed as 0 at 20: no clock first value (it came back
    // from the off with the level 0, not the level of a rising edge).
    assert_eq!(r.clock_first_values, 0);
    // With both edges the 0 after the off is the level of a falling edge: it is counted.
    let (_, r) = blocks(&w, &["t.d"], &opts(&w, "t.c", Edge::Both, 1));
    assert_eq!(r.clock_first_values, 1);
}

#[test]
fn more_than_2_pow_32_bits_are_wav0145_and_an_unknown_variable_wav0118() {
    let f = Temp::new(
        "wide_sample.vcd",
        b"$scope module t $end\n$var wire 1 ! c $end\n$var wire 1048576 \" w [1048575:0] $end\n\
          $upscope $end\n$enddefinitions $end\n#0\n0!\nb0 \"\n",
    );
    let w = Wave::open(&f.0).unwrap();
    let o = SampleOptions {
        clock: 0,
        edge: Edge::Rising,
        words: 1,
        begin: None,
        end: None,
        chunk_bits: 0,
        group_bytes: 0,
    };
    // 4096 times a variable of 2^20 bits is 2^32 bits: refused before anything is allocated.
    let e = w.sample(&vec![1usize; 4096], &o, |_| {}).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0145");
    assert!(
        e.message.contains("4294967296 bits are sampled"),
        "{}",
        e.message
    );
    // One less is accepted by this check (and would allocate; do not read it).
    let e = w.sample(&[1usize, 7], &o, |_| {}).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0118");
    assert!(
        e.message.contains("variable 7 of 2 variables"),
        "{}",
        e.message
    );
}

/// The blocks in the order they were delivered, and the report.
fn delivered(
    w: &Wave,
    ids: &[usize],
    o: &SampleOptions,
) -> (Vec<SampleBlock>, craft_wave::SampleReport) {
    let mut out = Vec::new();
    let r = w.sample(ids, o, |b| out.push(b.clone())).unwrap();
    (out, r)
}

fn same_blocks(a: &[SampleBlock], b: &[SampleBlock], what: &str) {
    assert_eq!(a.len(), b.len(), "{what}");
    for (x, y) in a.iter().zip(b) {
        assert_eq!(
            (x.first_cycle, x.cycles, x.first_bit, x.bits, x.words),
            (y.first_cycle, y.cycles, y.first_bit, y.bits, y.words),
            "{what}"
        );
        assert_eq!(x.value, y.value, "{what}");
        assert_eq!(x.unknown, y.unknown, "{what}");
    }
}

#[test]
fn blocks_arrive_by_cycle_block_then_first_bit_and_alike_at_any_thread_count() {
    // 150 bits in chunks of 40 (four chunks), 200 cycles, words 1: four cycle blocks.
    let n = 150;
    let (text, _) = random_trace(21, n, 1500, true);
    let f = Temp::new("order.vcd", text.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let ids: Vec<usize> = (0..n).map(|i| var(&w, &format!("t.d{i}"))).collect();
    let o = SampleOptions {
        chunk_bits: 40,
        ..opts(&w, "t.clk", Edge::Both, 1)
    };
    let (base, rb) = at(1, || delivered(&w, &ids, &o));
    assert!(base.len() >= 12, "{}", base.len());
    let key = |b: &SampleBlock| (b.first_cycle, b.first_bit);
    let mut sorted: Vec<(u64, usize)> = base.iter().map(key).collect();
    sorted.sort_unstable();
    assert_eq!(base.iter().map(key).collect::<Vec<_>>(), sorted);
    // Every cycle block has all four chunks.
    let firsts: Vec<usize> = base.iter().take(4).map(|b| b.first_bit).collect();
    assert_eq!(firsts, [0, 40, 80, 120]);
    for threads in [2, 3, 8] {
        let (got, r) = at(threads, || delivered(&w, &ids, &o));
        same_blocks(&base, &got, &format!("threads {threads}"));
        assert_eq!(codes(&r.diagnostics), codes(&rb.diagnostics));
        for (x, y) in r.diagnostics.iter().zip(&rb.diagnostics) {
            assert_eq!(x.message, y.message, "threads {threads}");
        }
        assert_eq!(
            (r.cycles, r.unknown_samples, r.clock_unknown_changes),
            (rb.cycles, rb.unknown_samples, rb.clock_unknown_changes)
        );
    }
    // The same in an FST, where every variable is a chunk of its own.
    let w = Wave::open(data("sim.fst")).unwrap();
    let ids: Vec<usize> = (0..w.vars().len()).collect();
    let o = SampleOptions {
        chunk_bits: 1,
        ..opts(&w, "tb.clk", Edge::Rising, 1)
    };
    let (base, rb) = at(1, || delivered(&w, &ids, &o));
    assert!(base.len() >= w.vars().len());
    let mut sorted: Vec<(u64, usize)> = base.iter().map(key).collect();
    sorted.sort_unstable();
    assert_eq!(base.iter().map(key).collect::<Vec<_>>(), sorted);
    for threads in [2, 8] {
        let (got, r) = at(threads, || delivered(&w, &ids, &o));
        same_blocks(&base, &got, &format!("fst threads {threads}"));
        assert_eq!(codes(&r.diagnostics), codes(&rb.diagnostics));
    }
}

#[test]
fn the_chunks_of_a_large_selection_do_not_depend_on_the_threads() {
    let n = 40_000;
    let (text, _) = random_trace(5, n, 30, false);
    let f = Temp::new("large.vcd", text.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    // The clock is variable 0, then d0, d1 and so on.
    let ids: Vec<usize> = (1..=n).collect();
    let o = opts(&w, "t.clk", Edge::Rising, 1);
    for threads in [1, 8] {
        let (b, _) = at(threads, || delivered(&w, &ids, &o));
        let shapes: Vec<(usize, usize)> = b
            .iter()
            .filter(|b| b.first_cycle == 0)
            .map(|b| (b.first_bit, b.bits))
            .collect();
        assert_eq!(
            shapes,
            [(0, 16384), (16384, 16384), (32768, 7232)],
            "threads {threads}"
        );
    }
}

#[test]
fn an_empty_window_has_a_code() {
    let w = Wave::open(data("sim.vcd")).unwrap();
    let ids = [var(&w, "tb.cnt")];
    let o = SampleOptions {
        begin: Some(60_000),
        end: Some(10_000),
        ..opts(&w, "tb.clk", Edge::Rising, 1)
    };
    let e = w.sample(&ids, &o, |_| {}).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0113");
    assert!(
        e.message.contains("begin 60000 is after end 10000"),
        "{}",
        e.message
    );
    // After the end of the file (100000): no cycle, and the window is named.
    let o = SampleOptions {
        begin: Some(150_000),
        end: None,
        ..opts(&w, "tb.clk", Edge::Rising, 1)
    };
    let mut n = 0;
    let r = w.sample(&ids, &o, |_| n += 1).unwrap();
    assert_eq!((r.cycles, n), (0, 0));
    assert_eq!(codes(&r.diagnostics), ["WAV0152"]);
    assert!(
        r.diagnostics[0]
            .message
            .contains("begins at 150000, the file ends at 100000"),
        "{}",
        r.diagnostics[0].message
    );
    // A window at the end of the file is not empty by this code.
    let o = SampleOptions {
        begin: Some(100_000),
        ..o
    };
    let r = w.sample(&ids, &o, |_| {}).unwrap();
    assert!(!codes(&r.diagnostics).contains(&"WAV0152".to_owned()));
}

#[test]
fn a_first_clock_value_counts_only_inside_the_window_and_not_at_the_first_time_of_the_file() {
    let head = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! c $end\n\
                $var wire 1 \" d $end\n$upscope $end\n$enddefinitions $end\n";
    let run = |body: &str, begin: Option<u64>, end: Option<u64>| {
        let f = Temp::new("firstclk2.vcd", format!("{head}{body}").as_bytes());
        let w = Wave::open(&f.0).unwrap();
        let o = SampleOptions {
            begin,
            end,
            ..opts(&w, "t.c", Edge::Rising, 1)
        };
        let (_, r) = blocks(&w, &["t.d"], &o);
        (r.clock_first_values, w.start_time())
    };
    // A trace that starts at 1000: the clock is 1 at its first time, the initial level.
    let (n, start) = run("#1000\n1!\n0\"\n#1005\n0!\n#1010\n1!\n#1020\n", None, None);
    assert_eq!((n, start), (0, 1000));
    // The clock gets its first value 1 later than the first time: counted.
    let (n, _) = run("#1000\n0\"\n#1005\n1!\n#1010\n0!\n#1020\n", None, None);
    assert_eq!(n, 1);
    // The same, but the window begins after it, or ends before it: not counted.
    let (n, _) = run(
        "#1000\n0\"\n#1005\n1!\n#1010\n0!\n#1020\n",
        Some(1006),
        None,
    );
    assert_eq!(n, 0);
    let (n, _) = run(
        "#1000\n0\"\n#1005\n1!\n#1010\n0!\n#1020\n",
        None,
        Some(1004),
    );
    assert_eq!(n, 0);
}
