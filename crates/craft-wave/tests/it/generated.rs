//! Generated files with an independent oracle: the counts are computed tick by tick from the
//! list of changes the generator wrote, by code that shares nothing with the reader.

use craft_wave::{ActivityOptions, BitActivity, Wave};

use crate::common::{Temp, at, codes};

/// A value of a bit: 0, 1, 2 (x) or 3 (z).
type V = u8;

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

/// The identifier of signal `i`: base 94 over the printable characters.
fn id(mut i: usize) -> String {
    let mut s = String::new();
    loop {
        s.push(char::from(b'!' + u8::try_from(i % 94).unwrap()));
        i /= 94;
        if i == 0 {
            return s;
        }
    }
}

fn ch(v: V) -> char {
    ['0', '1', 'x', 'z'][usize::from(v)]
}

/// A generated trace: the VCD text and, per bit (variable after variable, each from the least
/// significant bit), the list of `(time, value)` changes in file order; `None` is the dump
/// going off (no value until the next change).
struct Generated {
    vcd: String,
    bits: Vec<Vec<(u64, Option<V>)>>,
    end: u64,
}

/// With `dumps` the dump goes off now and then (every variable listed as X, as a simulator
/// writes it) and on again with the values that the bits had; nothing changes in between.
fn generate(vars: usize, steps: u64, seed: u64, dumps: bool) -> Generated {
    let mut rng = Lcg(seed);
    let widths: Vec<usize> = (0..vars).map(|i| i % 3 + 1).collect();
    let mut vcd = String::from("$timescale 1 ps $end\n$scope module g $end\n");
    for (i, w) in widths.iter().enumerate() {
        vcd.push_str(&format!(
            "$var wire {w} {} s{i} [{}:0] $end\n",
            id(i),
            w - 1
        ));
    }
    vcd.push_str("$upscope $end\n$enddefinitions $end\n");
    let first_bit: Vec<usize> = widths
        .iter()
        .scan(0, |a, w| {
            let f = *a;
            *a += w;
            Some(f)
        })
        .collect();
    let mut bits: Vec<Vec<(u64, Option<V>)>> = vec![Vec::new(); widths.iter().sum()];
    let mut shadow: Vec<V> = vec![0; bits.len()];
    let mut off = false;
    for t in 0..steps {
        vcd.push_str(&format!("#{t}\n"));
        if dumps && t > 0 && (off || rng.next() % 6 == 0) {
            if !off {
                vcd.push_str("$dumpoff\n");
                for (i, &w) in widths.iter().enumerate() {
                    vcd.push_str(&format!("b{} {}\n", "x".repeat(w), id(i)));
                }
                vcd.push_str("$end\n");
                for b in &mut bits {
                    b.push((t, None));
                }
                off = true;
            } else if rng.next() % 3 == 0 {
                vcd.push_str("$dumpon\n");
                for (i, &w) in widths.iter().enumerate() {
                    let s: String = (0..w).rev().map(|p| ch(shadow[first_bit[i] + p])).collect();
                    vcd.push_str(&format!("b{s} {}\n", id(i)));
                    for p in 0..w {
                        bits[first_bit[i] + p].push((t, Some(shadow[first_bit[i] + p])));
                    }
                }
                vcd.push_str("$end\n");
                off = false;
            }
            continue;
        }
        for (i, &w) in widths.iter().enumerate() {
            // Every signal has a value at 0; later about one in eight changes.
            if t > 0 && rng.next() % 8 != 0 {
                continue;
            }
            let mut s = String::new();
            for p in (0..w).rev() {
                let r = rng.next() % 16;
                let v: V = match r {
                    0 => 2,
                    1 => 3,
                    _ => u8::try_from(r & 1).unwrap(),
                };
                bits[first_bit[i] + p].push((t, Some(v)));
                shadow[first_bit[i] + p] = v;
                s.push(ch(v));
            }
            vcd.push_str(&format!("b{s} {}\n", id(i)));
        }
    }
    let end = steps + 3;
    vcd.push_str(&format!("#{end}\n"));
    Generated { vcd, bits, end }
}

/// The activity of one bit by brute force over the ticks of the window, and the toggles by a
/// walk over the list of changes that follows the definitions of the module `activity`.
fn oracle(changes: &[(u64, Option<V>)], begin: u64, end: u64) -> BitActivity {
    let mut a = BitActivity::default();
    // The value at tick t is the last change at or before t, in file order.
    let at = |t: u64| changes.iter().rev().find(|c| c.0 <= t).and_then(|c| c.1);
    for t in begin..end {
        match at(t) {
            Some(0) => a.zero += 1,
            Some(1) => a.one += 1,
            Some(2) => a.x += 1,
            Some(3) => a.z += 1,
            _ => a.unset += 1,
        }
    }
    // Each change in (begin, end] against the value before it in file order.
    let mut prev: Option<V> = None;
    let mut last_known: Option<V> = None;
    for &(t, v) in changes {
        if t > begin
            && t <= end
            && let Some(v) = v
        {
            if let Some(p) = prev
                && p != v
            {
                if v < 2 {
                    if p < 2 {
                        a.transitions += 1;
                    } else if let Some(k) = last_known {
                        if k == v {
                            a.excursions += 1;
                        } else {
                            a.transitions += 1;
                        }
                    }
                }
                if p >= 2 || v >= 2 {
                    a.xz_transitions += 1;
                }
            }
        }
        prev = v;
        // A dump off forgets the known value.
        last_known = match v {
            Some(v) if v < 2 => Some(v),
            Some(_) => last_known,
            None => None,
        };
    }
    a
}

#[test]
fn many_chunks_and_any_thread_count_give_the_oracle() {
    for dumps in [false, true] {
        many_chunks_and_any_thread_count(dumps);
    }
}

fn many_chunks_and_any_thread_count(dumps: bool) {
    // 4500 variables of 1 to 3 bits: 9000 bits, so a pool of 8 threads makes 3 chunks.
    let g = generate(4500, if dumps { 120 } else { 40 }, 7, dumps);
    let f = Temp::new("generated.vcd", g.vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    assert_eq!(w.end_time(), Some(g.end));
    let all: Vec<usize> = (0..w.vars().len()).collect();
    let windows = [
        (None, None),
        (Some(11), Some(29)),
        (Some(0), Some(17)),
        (Some(33), None),
        (Some(60), Some(95)),
    ];
    // The trace with no dump offs is 40 steps long, the other 120.
    for (begin, end) in windows
        .into_iter()
        .filter(|&(_, e)| e.is_none_or(|e| e < g.end))
    {
        let b = begin.unwrap_or(0);
        let e = end.unwrap_or(g.end);
        let mut reference: Option<Vec<BitActivity>> = None;
        // Every cut of the body into byte ranges, at every thread count, gives one result.
        for range_bytes in [0usize, 1, 50, 777, 4096, 60_000, 150_000] {
            for threads in [1, 2, 3, 8] {
                let a = at(threads, || {
                    w.activity(
                        &all,
                        &ActivityOptions {
                            begin,
                            end,
                            range_bytes,
                        },
                    )
                })
                .unwrap();
                // The identifier codes of this file include `#0` to `#9` on vectors: no
                // diagnostic, in particular no time stamps that go back.
                // A dump off has its notes and no other diagnostic.
                let want: &[&str] = if dumps { &["WAV0116", "WAV0139"] } else { &[] };
                assert!(
                    codes(&a.diagnostics)
                        .iter()
                        .all(|c| want.contains(&c.as_str())),
                    "{:?}",
                    a.diagnostics
                );
                assert_eq!((a.begin, a.end), (b, e));
                assert_eq!(a.bits.len(), g.bits.len());
                match &reference {
                    None => {
                        for (k, bit) in a.bits.iter().enumerate() {
                            assert_eq!(*bit, oracle(&g.bits[k], b, e), "bit {k} window {b} {e}");
                        }
                        reference = Some(a.bits);
                    }
                    Some(r) => assert_eq!(
                        &a.bits, r,
                        "threads {threads} range {range_bytes} window {b} {e}"
                    ),
                }
            }
        }
    }
}

#[test]
fn a_selection_of_variables_counts_only_those() {
    let g = generate(60, 30, 3, false);
    let f = Temp::new("selection.vcd", g.vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let sel = [41usize, 7, 7, 13];
    let a = w.activity(&sel, &ActivityOptions::default()).unwrap();
    assert_eq!(a.vars.len(), 4);
    // Variable i has widths i % 3 + 1 and starts at the sum of the widths before it.
    let first = |i: usize| (0..i).map(|j| j % 3 + 1).sum::<usize>();
    for span in &a.vars {
        for (p, bit) in a.of(span).iter().enumerate() {
            let want = oracle(&g.bits[first(span.var) + p], 0, g.end);
            assert_eq!(*bit, want, "var {} bit {p}", span.var);
        }
    }
}
