//! Shared by the measure tests: generated Bit IR modules, the cases, process usage. The file is
//! a module of the integration tests and, by `#[path]`, of the library tests (`src/measure.rs`).
//! No large Bit IR is checked in (the largest corpus file, `bench/reference/logic/dp-probe.aig`,
//! has 2912 ANDs), so the modules are generated from a fixed seed.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "a measurement: nothing reads the numbers back"
)]

use craft_bit::{BModuleId, BitIr, Lit};

/// CPU seconds (user and system) and the peak resident set in MiB of this process. Linux only.
pub fn usage() -> (f64, f64) {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let rest = &stat[stat.rfind(')').unwrap() + 2..];
    let f: Vec<&str> = rest.split(' ').collect();
    let cpu = (f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) / 100.0;
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let hwm = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|l| l.trim().strip_suffix("kB"))
        .map(|k| k.trim().parse::<f64>().unwrap() / 1024.0)
        .unwrap();
    (cpu, hwm)
}

/// The three load averages.
pub fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap()
        .split(' ')
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The thread count of a run: `SC_CHECK_THREADS` (16).
pub fn threads() -> usize {
    std::env::var("SC_CHECK_THREADS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(16)
}

/// A case: a module (`inputs`, `width`, `levels`, `back` as in [`module`]), the words of the
/// patterns and the number of timed calls.
pub struct Case {
    pub name: &'static str,
    pub shape: (usize, usize, usize, usize),
    pub words: u32,
    pub calls: usize,
}

/// A million gates in 50 levels of 20000 (broad), the same size as one deep chain, and a small
/// module that the counterexample replay runs one word at a time.
pub const CASES: [Case; 6] = [
    Case {
        name: "broad16",
        shape: (256, 20_000, 50, 0),
        words: 16,
        calls: 3,
    },
    Case {
        name: "broad1",
        shape: (256, 20_000, 50, 0),
        words: 1,
        calls: 20,
    },
    Case {
        name: "deep16",
        shape: (256, 1, 1_000_000, 6),
        words: 16,
        calls: 3,
    },
    Case {
        name: "deep1",
        shape: (256, 1, 1_000_000, 6),
        words: 1,
        calls: 20,
    },
    Case {
        name: "small16",
        shape: (64, 1, 5_000, 6),
        words: 16,
        calls: 2000,
    },
    Case {
        name: "small1",
        shape: (64, 1, 5_000, 6),
        words: 1,
        calls: 5000,
    },
];

/// The cases named by `SC_CHECK_CASE` (comma separated), all of them when it is not set. One
/// case per process gives its own peak memory.
pub fn chosen() -> Vec<&'static Case> {
    let want = std::env::var("SC_CHECK_CASE").unwrap_or_default();
    CASES
        .iter()
        .filter(|c| want.is_empty() || want.split(',').any(|w| w == c.name))
        .collect()
}

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// `inputs` inputs, then levels of `width` AND and XOR gates, each reading the two levels before
/// it (or, with `width` 1, the `back` nodes before it), the last level as outputs.
pub fn module((inputs, width, levels, back): (usize, usize, usize, usize)) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut rng = Rng(1432);
    let mut all: Vec<Lit> = (0..inputs)
        .map(|i| ir.add_input(m, "x", i as u32).unwrap())
        .collect();
    let mut start = 0;
    for _ in 0..levels {
        let prev = start;
        start = all.len();
        for _ in 0..width {
            let (lo, hi) = if width == 1 {
                (all.len().saturating_sub(back), all.len())
            } else {
                (prev, start)
            };
            let pick = |rng: &mut Rng| {
                let l = all[lo + rng.below(hi - lo)];
                if rng.next() & 1 == 1 { l.not() } else { l }
            };
            let (a, b) = (pick(&mut rng), pick(&mut rng));
            let g = if rng.below(4) == 0 {
                ir.xor(m, a, b, None).unwrap()
            } else {
                ir.and(m, a, b, None).unwrap()
            };
            all.push(g);
        }
    }
    for (i, l) in all[start..].iter().take(64).enumerate() {
        ir.add_output(m, "y", i as u32, *l).unwrap();
    }
    (ir, m)
}
