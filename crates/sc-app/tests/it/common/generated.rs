//! A generated sky130 design for timing-driven placement: a layered random netlist of
//! high-density cells with one clock, a tenth of the cells flops, and its constraints. Shared
//! by `tests/it/timing_driven.rs` and the unit tests of `place/timing_weights.rs`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

/// A splitmix64 stream, so the netlist is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }
}

/// Combinational cells: name, input pins, output pin.
const GATES: [(&str, &[&str], &str); 7] = [
    ("inv_1", &["A"], "Y"),
    ("buf_1", &["A"], "X"),
    ("nand2_1", &["A", "B"], "Y"),
    ("nor2_1", &["A", "B"], "Y"),
    ("and2_1", &["A", "B"], "X"),
    ("xor2_1", &["A", "B"], "X"),
    ("a21oi_1", &["A1", "A2", "B1"], "Y"),
];

const INPUTS: usize = 200;
const OUTPUTS: usize = 50;

const LEVELS: usize = 20;

/// A netlist of `cells` cells, one in ten a flop, in `LEVELS` levels of gates between the
/// flops: a gate of level `k` reads a net of level `k - 1` (level 0 is the input ports and the
/// flop outputs), the one at the same relative place in the level with probability 0.7 (give or
/// take 8) and any other with probability 0.3, so a placer has some locality to find and the
/// design still has long nets. Flops read the last level. The last `OUTPUTS` gates drive the
/// output ports. The longest path is `LEVELS` gates.
pub(crate) fn verilog(cells: usize, seed: u64) -> String {
    let mut rng = Rng(seed);
    let flops = cells / 10;
    let gates = cells - flops;
    let per = gates / LEVELS;
    let level_of = |g: usize| (g / per).min(LEVELS - 1);
    let mut ports = vec!["clk".to_owned()];
    ports.extend((0..INPUTS).map(|i| format!("in{i}")));
    ports.extend((0..OUTPUTS).map(|i| format!("out{i}")));
    let mut v = format!("module top ({});\n  input clk;\n", ports.join(", "));
    for i in 0..INPUTS {
        writeln!(v, "  input in{i};").unwrap();
    }
    for i in 0..OUTPUTS {
        writeln!(v, "  output out{i};").unwrap();
    }
    let out_of = |g: usize| (g >= gates - OUTPUTS).then(|| format!("out{}", g - (gates - OUTPUTS)));
    for g in 0..gates {
        if out_of(g).is_none() {
            writeln!(v, "  wire n{g};").unwrap();
        }
    }
    for f in 0..flops {
        writeln!(v, "  wire q{f};").unwrap();
    }
    // The nets of each level: level 0 is the inputs and the flop outputs.
    let mut nets: Vec<Vec<String>> = vec![Vec::new(); LEVELS + 1];
    nets[0].extend((0..INPUTS).map(|i| format!("in{i}")));
    nets[0].extend((0..flops).map(|f| format!("q{f}")));
    for g in 0..gates {
        let k = level_of(g);
        let prev = &nets[k];
        let at = g - k * per;
        let mut pick = || {
            if rng.below(10) < 7 {
                let c = at * prev.len() / per.max(1);
                let j = (c + rng.below(17)).saturating_sub(8).min(prev.len() - 1);
                prev[j].clone()
            } else {
                prev[rng.below(prev.len())].clone()
            }
        };
        let (name, ins, o) = GATES[pick_index(g, seed)];
        let mut conns = Vec::new();
        for p in ins {
            conns.push(format!(".{p}({})", pick()));
        }
        let out = out_of(g).unwrap_or_else(|| format!("n{g}"));
        conns.push(format!(".{o}({out})"));
        writeln!(v, "  sky130_fd_sc_hd__{name} g{g} ({});", conns.join(", ")).unwrap();
        if out_of(g).is_none() {
            nets[k + 1].push(out);
        }
    }
    let last = &nets[LEVELS];
    for f in 0..flops {
        let d = &last[rng.below(last.len())];
        writeln!(
            v,
            "  sky130_fd_sc_hd__dfxtp_1 f{f} (.CLK(clk), .D({d}), .Q(q{f}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The gate kind of gate `g`: a fixed mix from the seed.
fn pick_index(g: usize, seed: u64) -> usize {
    let mut r = Rng(seed ^ (g as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    r.below(GATES.len())
}

/// The constraints of the generated design: a clock of `period_ps` on `clk`, input and output
/// delays, an input transition and an output load.
pub(crate) fn sdc(period_ps: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period {period_ps} -waveform {{0 {}}} [get_ports clk]\n\
         set_input_delay 100 -clock clk [get_ports in*]\n\
         set_input_transition 30 [get_ports in*]\n\
         set_output_delay 150 -clock clk [get_ports out*]\n\
         set_load 10 [get_ports out*]\n",
        period_ps / 2
    )
}
