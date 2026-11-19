use sc_wave::{Edge, SampleBlock, SampleOptions, Wave};

use crate::common::{Temp, codes, data, var};

fn opts(w: &Wave, clock: &str, edge: Edge, words: usize) -> SampleOptions {
    SampleOptions {
        clock: var(w, clock),
        edge,
        words,
        begin: None,
        end: None,
    }
}

fn blocks(w: &Wave, vars: &[&str], o: &SampleOptions) -> (Vec<SampleBlock>, sc_wave::SampleReport) {
    let ids: Vec<usize> = vars.iter().map(|n| var(w, n)).collect();
    let mut out = Vec::new();
    let r = w.sample(&ids, o, |b| out.push(b.clone())).unwrap();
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
