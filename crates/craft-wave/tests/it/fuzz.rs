//! The fuzz entry on mutated seeds with a fixed generator: CI runs the same inputs every time;
//! the exploration is `cargo xtask fuzz vcd`.

use crate::common::data;

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next()).unwrap() % n.max(1)
    }
}

/// The words a mutation inserts: commands, values and numbers that reach every branch.
const WORDS: &[&str] = &[
    "$end",
    "$comment",
    "$dumpoff",
    "$dumpon",
    "$dumpvars",
    "$var wire 4 ! v [3:0] $end",
    "$scope module m $end",
    "$upscope $end",
    "$timescale 1 ps $end",
    "#0",
    "#5",
    "#99999999999999999999",
    "b101 !",
    "bx1z !",
    "r1.5 !",
    "1!",
    "0\"",
    "x#",
    "pU 0 6 !",
    "$dumpports",
    "\\esc[3]",
    "b",
    "#",
    "$",
    "\n",
    " ",
    "\0",
];

#[test]
fn mutated_seeds_never_panic_and_cut_reads_agree() {
    let seeds: Vec<Vec<u8>> = ["basic.vcd", "sim.vcd"]
        .iter()
        .map(|n| std::fs::read(data(n)).unwrap())
        .collect();
    let mut rng = Lcg(0x5eed);
    let mut opened = 0;
    // More rounds for a longer run: `SC_WAVE_FUZZ_ROUNDS=50000`.
    let rounds: usize = std::env::var("SC_WAVE_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(600);
    for round in 0..rounds {
        let mut d = seeds[round % seeds.len()].clone();
        for _ in 0..=rng.below(4) {
            let at = rng.below(d.len() + 1);
            match rng.below(5) {
                0 => {
                    if !d.is_empty() {
                        let i = rng.below(d.len());
                        d[i] = u8::try_from(rng.below(256)).unwrap();
                    }
                }
                1 => d.truncate(at),
                2 => {
                    let w = WORDS[rng.below(WORDS.len())];
                    d.splice(at..at, w.bytes());
                }
                3 => {
                    let end = (at + rng.below(40)).min(d.len());
                    d.drain(at..end);
                }
                _ => {
                    let end = (at + rng.below(60)).min(d.len());
                    let piece = d[at..end].to_vec();
                    let to = rng.below(d.len() + 1);
                    d.splice(to..to, piece);
                }
            }
        }
        if craft_wave::Wave::from_vcd_bytes(&d).is_ok() {
            opened += 1;
        }
        craft_wave::fuzz::vcd(&d);
    }
    // Most mutations leave a header that reads, so the cut reads were compared.
    assert!(opened > rounds / 6, "{opened}");
}

#[test]
fn mutated_fst_seeds_never_panic_and_the_threads_agree() {
    let mut seeds: Vec<Vec<u8>> = ["sim.fst", "dump.fst"]
        .iter()
        .map(|n| std::fs::read(data(n)).unwrap())
        .collect();
    // A file of several data sections, with a dump off across a boundary.
    let mut t = crate::fst_build::generated(&[1, 1, 2, 1], 30, 4, 3);
    let s = t.sections[2].start;
    t.dumps = vec![(20, false), (s, true)];
    seeds.push(t.fst());
    let mut rng = Lcg(0xf57);
    let mut opened = 0;
    let rounds: usize = std::env::var("SC_WAVE_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1500);
    for round in 0..rounds {
        let mut d = seeds[round % seeds.len()].clone();
        for _ in 0..=rng.below(4) {
            let at = rng.below(d.len() + 1);
            match rng.below(5) {
                0 | 1 => {
                    if !d.is_empty() {
                        let i = rng.below(d.len());
                        d[i] = u8::try_from(rng.below(256)).unwrap();
                    }
                }
                2 => d.truncate(at),
                3 => {
                    let end = (at + rng.below(40)).min(d.len());
                    d.drain(at..end);
                }
                _ => {
                    // A field of eight bytes set to a number that is large or small.
                    if d.len() >= 8 {
                        let i = rng.below(d.len() - 7);
                        let v: u64 = [u64::MAX, 0, 1, 1 << 40, 1 << 31, 255][rng.below(6)];
                        d[i..i + 8].copy_from_slice(&v.to_be_bytes());
                    }
                }
            }
        }
        if craft_wave::Wave::from_fst_bytes(&d).is_ok() {
            opened += 1;
        }
        craft_wave::fuzz::fst(&d);
    }
    // Many mutations leave a file that opens, so the reads were compared.
    assert!(opened > rounds / 10, "{opened}");
}
