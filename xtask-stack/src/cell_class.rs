//! The class of a library cell by its Liberty function, and the counts per class.
//!
//! A class is read from the truth table of the output pin, never from the name: the NPN class of
//! the function (`sc_synth::matchlib::npn::canonical`, the class of `MatchLib`), with two cuts
//! that the NPN class cannot make. An inverter and a buffer are one NPN class, and so are NAND,
//! NOR, AND and OR of the same width, so those are told apart by the exact function (an exact
//! `AND` or `OR` is `AND/OR`, its complement is `NAND/NOR`, and a function of that NPN class with
//! an inverted input, such as `a & !b`, is its own class `AndMixed`).
//!
//! | class | functions |
//! |---|---|
//! | `Inverter`, `Buffer` | one input |
//! | `NandNor`, `AndOr`, `AndMixed` | AND or OR of 2 to 6 inputs, with the output and the inputs as above |
//! | `AoiOai` | an OR of ANDs over disjoint inputs (or its dual), any NPN variant: A21O, A22O, A211O, A221O, A222O, A31O, A32O, A41O, ... and their inverted forms |
//! | `XorXnor` | parity of 2 or 3 inputs |
//! | `Mux2`, `Mux4` | the multiplexers of 2 and 4 data inputs |
//! | `Maj3` | the majority of 3 inputs |
//! | `FaHa` | a cell with two outputs: parity and majority of 3 inputs (full adder), parity and AND of 2 inputs (half adder) |
//! | `Other` | every other combinational function |
//!
//! A cell that holds state (a flop, a latch, a clock gate), a cell with a three-state output and
//! a cell with no input are `Kind::Seq`, `Kind::Tri` and `Kind::Tie`, counted apart.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use sc_db::library::{FnVar, Function, Master, PinDirection, PinUse};
use sc_synth::matchlib::npn::{canonical, mask};
use serde::Serialize;

/// The class of a combinational cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub enum Class {
    Inverter,
    Buffer,
    NandNor,
    AndOr,
    AndMixed,
    AoiOai,
    XorXnor,
    Mux2,
    Mux4,
    Maj3,
    FaHa,
    Other,
}

impl Class {
    /// Every class, in table order.
    pub const ALL: [Class; 12] = [
        Class::Inverter,
        Class::Buffer,
        Class::NandNor,
        Class::AndOr,
        Class::AndMixed,
        Class::AoiOai,
        Class::XorXnor,
        Class::Mux2,
        Class::Mux4,
        Class::Maj3,
        Class::FaHa,
        Class::Other,
    ];

    /// The name in tables and JSON.
    pub fn name(self) -> &'static str {
        match self {
            Class::Inverter => "inverter",
            Class::Buffer => "buffer",
            Class::NandNor => "nand/nor",
            Class::AndOr => "and/or",
            Class::AndMixed => "and-class, inverted input",
            Class::AoiOai => "aoi/oai",
            Class::XorXnor => "xor/xnor",
            Class::Mux2 => "mux2",
            Class::Mux4 => "mux4",
            Class::Maj3 => "maj3",
            Class::FaHa => "fa/ha",
            Class::Other => "other",
        }
    }
}

/// What a library cell is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A combinational gate of a class.
    Comb(Class),
    /// A flop, latch or clock gate.
    Seq,
    /// A cell with a three-state output.
    Tri,
    /// A cell with no signal input (a tie cell) or no signal output (a filler or tap).
    Tie,
}

/// The truth table of `vars` pins as `(k, bits)` with the low `2^k` bits used.
type Tt = (u8, u64);

/// The canonical NPN form of the function of `k` inputs.
fn npn(k: u8, bits: u64) -> (u8, u64) {
    (k, canonical(bits & mask(k), k).0)
}

/// `(k, bits)` of the AND of `k` inputs.
fn and_tt(k: u8) -> u64 {
    1u64 << ((1u64 << k) - 1)
}

/// The OR of `k` inputs.
fn or_tt(k: u8) -> u64 {
    mask(k) & !1
}

/// The parity of `k` inputs.
fn parity_tt(k: u8) -> u64 {
    (0..1u64 << k).fold(0u64, |t, r| t | (u64::from(r.count_ones() % 2 == 1) << r))
}

/// The multiplexer of `d` data inputs and `s` selects, variables ordered data first.
fn mux_tt(d: u8, s: u8) -> u64 {
    let k = d + s;
    (0..1u64 << k).fold(0u64, |t, r| {
        let sel = (r >> d) & ((1 << s) - 1);
        t | (((r >> sel) & 1) << r)
    })
}

/// The majority of 3 inputs.
fn maj3_tt() -> u64 {
    (0..8u64).fold(0, |t, r| t | (u64::from(r.count_ones() >= 2) << r))
}

/// The OR of the ANDs of `groups` (variables taken in order).
fn sop_tt(groups: &[u8]) -> (u8, u64) {
    let k: u8 = groups.iter().sum();
    let mut bits = 0u64;
    for r in 0..1u64 << k {
        let mut base = 0;
        let mut any = false;
        for &g in groups {
            let m = ((1u64 << g) - 1) << base;
            any |= r & m == m;
            base += g;
        }
        bits |= u64::from(any) << r;
    }
    (k, bits)
}

/// Every multiset of group sizes (non-increasing) that sums to at most 6, with at least two
/// groups and one of size 2 or more.
fn group_shapes() -> Vec<Vec<u8>> {
    fn go(rest: u8, max: u8, cur: &mut Vec<u8>, out: &mut Vec<Vec<u8>>) {
        if rest == 0 {
            if cur.len() >= 2 && cur[0] >= 2 {
                out.push(cur.clone());
            }
            return;
        }
        for g in (1..=max.min(rest)).rev() {
            cur.push(g);
            go(rest - g, g, cur, out);
            cur.pop();
        }
    }
    let mut out = Vec::new();
    for k in 3..=6 {
        go(k, k, &mut Vec::new(), &mut out);
    }
    out
}

/// The table from the canonical NPN form of a function to its class. The standard one is
/// built once; a test builds a changed one to show that the counts depend on it.
#[derive(Clone, Debug)]
pub struct ClassMap {
    by_npn: HashMap<Tt, Class>,
}

impl ClassMap {
    /// The classes of the module documentation.
    pub fn standard() -> &'static ClassMap {
        static MAP: OnceLock<ClassMap> = OnceLock::new();
        MAP.get_or_init(|| {
            let mut by_npn = HashMap::new();
            // The AND class of each width (inverted inputs and outputs are cut by `classify`).
            for k in 2..=6u8 {
                by_npn.insert(npn(k, and_tt(k)), Class::AndMixed);
            }
            for shape in group_shapes() {
                let (k, bits) = sop_tt(&shape);
                by_npn.insert(npn(k, bits), Class::AoiOai);
            }
            for k in 2..=3u8 {
                by_npn.insert(npn(k, parity_tt(k)), Class::XorXnor);
            }
            by_npn.insert(npn(3, mux_tt(2, 1)), Class::Mux2);
            by_npn.insert(npn(6, mux_tt(4, 2)), Class::Mux4);
            by_npn.insert(npn(3, maj3_tt()), Class::Maj3);
            ClassMap { by_npn }
        })
    }

    /// A copy with every function of class `a` in class `b` and the other way round (the
    /// mutation of the tests).
    #[cfg(test)]
    #[must_use]
    pub fn swapped(&self, a: Class, b: Class) -> ClassMap {
        ClassMap {
            by_npn: self
                .by_npn
                .iter()
                .map(|(&t, &c)| {
                    (
                        t,
                        if c == a {
                            b
                        } else if c == b {
                            a
                        } else {
                            c
                        },
                    )
                })
                .collect(),
        }
    }

    /// The class of the single-output function `bits` of `k` inputs.
    pub fn classify(&self, k: u8, bits: u64) -> Class {
        let bits = bits & mask(k);
        if k == 1 {
            return match bits {
                0b01 => Class::Inverter,
                0b10 => Class::Buffer,
                _ => Class::Other,
            };
        }
        if k == 0 || k > 6 {
            return Class::Other;
        }
        if bits == and_tt(k) || bits == or_tt(k) {
            return Class::AndOr;
        }
        if bits == !and_tt(k) & mask(k) || bits == !or_tt(k) & mask(k) {
            return Class::NandNor;
        }
        self.by_npn
            .get(&npn(k, bits))
            .copied()
            .unwrap_or(Class::Other)
    }

    /// The class of a cell with two outputs: the full adder (parity and majority of 3
    /// inputs) or the half adder (parity and AND of 2 inputs), else `Other`.
    pub fn classify_pair(k: u8, outs: [u64; 2]) -> Class {
        let is = |bits: u64, want: &dyn Fn(u64) -> bool| want(bits & mask(k));
        let xor = |b: u64| npn(k, b) == npn(k, parity_tt(k));
        let maj = |b: u64| k == 3 && npn(3, b) == npn(3, maj3_tt());
        let and = |b: u64| k == 2 && npn(2, b) == npn(2, and_tt(2));
        let pair = |a: &dyn Fn(u64) -> bool, b: &dyn Fn(u64) -> bool| {
            (is(outs[0], a) && is(outs[1], b)) || (is(outs[0], b) && is(outs[1], a))
        };
        if (k == 3 && pair(&xor, &maj)) || (k == 2 && pair(&xor, &and)) {
            Class::FaHa
        } else {
            Class::Other
        }
    }
}

/// What a library cell is, from the functions of its pins.
pub fn kind_of(m: &Master, map: &ClassMap) -> Kind {
    if m.seq.is_some() {
        return Kind::Seq;
    }
    let signal = |d: PinDirection| {
        m.pins
            .iter()
            .enumerate()
            .filter(move |(_, p)| p.direction == d && p.use_ == PinUse::Signal)
    };
    let outs: Vec<_> = signal(PinDirection::Output).collect();
    let ins = signal(PinDirection::Input).count();
    if outs.is_empty() || ins == 0 {
        return Kind::Tie;
    }
    let mut tables = Vec::new();
    for (_, p) in &outs {
        if p.three_state.is_some() {
            return Kind::Tri;
        }
        match &p.function {
            Some(Function::TruthTable { vars, bits }) => {
                if vars.iter().any(|v| matches!(v, FnVar::State(_))) {
                    return Kind::Seq;
                }
                tables.push((u8::try_from(vars.len()).unwrap_or(u8::MAX), *bits));
            }
            _ => return Kind::Comb(Class::Other),
        }
    }
    match tables.as_slice() {
        [(k, bits)] => Kind::Comb(map.classify(*k, *bits)),
        [(k0, b0), (k1, b1)] if k0 == k1 => Kind::Comb(ClassMap::classify_pair(*k0, [*b0, *b1])),
        _ => Kind::Comb(Class::Other),
    }
}

/// Count, area and pins of the cells of one class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Tally {
    pub count: u64,
    pub area_um2: f64,
    pub pins: u64,
}

impl Tally {
    fn add(&mut self, area: f64, pins: u64) {
        self.count += 1;
        self.area_um2 += area;
        self.pins += pins;
    }
}

/// The counts per class of a netlist, and of the cells that are no gate.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Classes {
    /// The combinational gates by class name, in table order.
    pub gates: BTreeMap<&'static str, Tally>,
    /// Flops, latches and clock gates.
    pub seq: Tally,
    /// Library cells that the RTL instantiates (any function), apart from the mapped gates.
    pub fixed: Tally,
    /// The other cells (three-state, tie).
    pub other_cells: Tally,
}

impl Classes {
    /// Counts one instance of `kind` with `area` and `pins`.
    pub fn add(&mut self, kind: Kind, area: f64, pins: u64) {
        match kind {
            Kind::Comb(c) => self.gates.entry(c.name()).or_default().add(area, pins),
            Kind::Seq => self.seq.add(area, pins),
            Kind::Tri | Kind::Tie => self.other_cells.add(area, pins),
        }
    }

    /// Counts one instance of an RTL-instantiated library cell, whatever its function.
    pub fn add_fixed(&mut self, area: f64, pins: u64) {
        self.fixed.add(area, pins);
    }

    /// Adds `o` to the counts.
    pub fn merge(&mut self, o: &Classes) {
        self.merge_scaled(o, 1);
    }

    /// Adds `w` times `o` to the counts (the instance-weighted total of a module).
    #[allow(
        clippy::cast_precision_loss,
        reason = "a count of instances is far below 2^53"
    )]
    pub fn merge_scaled(&mut self, o: &Classes, w: u64) {
        let add = |a: &mut Tally, b: &Tally| {
            a.count += b.count * w;
            a.area_um2 += b.area_um2 * w as f64;
            a.pins += b.pins * w;
        };
        for (k, t) in &o.gates {
            add(self.gates.entry(k).or_default(), t);
        }
        add(&mut self.seq, &o.seq);
        add(&mut self.fixed, &o.fixed);
        add(&mut self.other_cells, &o.other_cells);
    }

    /// The tally of a class.
    pub fn of(&self, c: Class) -> Tally {
        self.gates.get(c.name()).copied().unwrap_or_default()
    }

    /// The sum over the combinational classes.
    pub fn comb_total(&self) -> Tally {
        self.gates.values().fold(Tally::default(), |mut a, t| {
            a.count += t.count;
            a.area_um2 += t.area_um2;
            a.pins += t.pins;
            a
        })
    }
}

/// The sky130 library for tests, built from the pinned files.
#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
pub(crate) mod testlib {
    use std::sync::Arc;

    use sc_db::{LibSet, LoadedLib};
    use sc_libbuild::{LibInputs, SourceFile, build};

    pub(crate) fn sky130_library() -> sc_db::library::Library {
        let file = |p: &std::path::Path| SourceFile {
            bytes: std::fs::read(p).unwrap(),
            path: p.display().to_string(),
        };
        let dir = sc_io::testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        build(&inputs, "test").unwrap().library
    }

    pub(crate) fn sky130_libset() -> LibSet {
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(sky130_library()),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    const A: u64 = 0b1010_1010;
    const B: u64 = 0b1100_1100;
    const C: u64 = 0b1111_0000;

    /// A hand netlist: a name, the function of its cell and the class it must get.
    fn hand() -> Vec<(&'static str, u8, u64, Class)> {
        vec![
            ("inv", 1, 0b01, Class::Inverter),
            ("buf", 1, 0b10, Class::Buffer),
            ("nand2", 2, !(A & B) & 0xF, Class::NandNor),
            ("nand3", 3, !(A & B & C) & 0xFF, Class::NandNor),
            ("nor3", 3, !(A | B | C) & 0xFF, Class::NandNor),
            ("and2", 2, A & B & 0xF, Class::AndOr),
            ("or3", 3, (A | B | C) & 0xFF, Class::AndOr),
            ("and2b", 2, (!A & B) & 0xF, Class::AndMixed),
            ("nor2b", 2, !(A & !B) & 0xF, Class::AndMixed),
            ("a21oi", 3, !((A & B) | C) & 0xFF, Class::AoiOai),
            ("o21ai", 3, !((A | B) & C) & 0xFF, Class::AoiOai),
            ("a21o", 3, ((A & B) | C) & 0xFF, Class::AoiOai),
            ("xor2", 2, (A ^ B) & 0xF, Class::XorXnor),
            ("xnor2", 2, !(A ^ B) & 0xF, Class::XorXnor),
            ("xor3", 3, (A ^ B ^ C) & 0xFF, Class::XorXnor),
            // Variables a, b are data and c the select.
            ("mux2", 3, ((!C & A) | (C & B)) & 0xFF, Class::Mux2),
            ("mux4", 6, mux_tt(4, 2), Class::Mux4),
            ("maj3", 3, ((A & B) | (A & C) | (B & C)) & 0xFF, Class::Maj3),
            // `a & b | c & d | e` is no group shape of 2 or less, `a ^ b ^ c ^ d` is no cell here.
            ("xor4", 4, parity_tt(4), Class::Other),
        ]
    }

    fn tally(map: &ClassMap) -> BTreeMap<&'static str, Class> {
        hand()
            .into_iter()
            .map(|(n, k, bits, _)| (n, map.classify(k, bits)))
            .collect()
    }

    #[test]
    fn the_hand_netlist_gets_the_known_classes() {
        let got = tally(ClassMap::standard());
        for (name, _, _, want) in hand() {
            assert_eq!(got[name], want, "{name}");
        }
    }

    #[test]
    fn a_mutated_class_map_changes_the_classes() {
        let want: BTreeMap<_, _> = hand().into_iter().map(|(n, _, _, c)| (n, c)).collect();
        assert_eq!(tally(ClassMap::standard()), want);
        for (a, b) in [(Class::Mux2, Class::Maj3), (Class::AoiOai, Class::XorXnor)] {
            let mutated = ClassMap::standard().swapped(a, b);
            assert_ne!(tally(&mutated), want, "{a:?} <-> {b:?}");
        }
    }

    #[test]
    fn adders_are_the_pair_of_parity_and_carry() {
        let sum3 = (A ^ B ^ C) & 0xFF;
        let carry = ((A & B) | (A & C) | (B & C)) & 0xFF;
        assert_eq!(ClassMap::classify_pair(3, [sum3, carry]), Class::FaHa);
        assert_eq!(ClassMap::classify_pair(3, [carry, sum3]), Class::FaHa);
        assert_eq!(
            ClassMap::classify_pair(2, [(A ^ B) & 0xF, (A & B) & 0xF]),
            Class::FaHa
        );
        assert_eq!(ClassMap::classify_pair(3, [sum3, sum3]), Class::Other);
    }

    /// Every cell of the sky130 library gets the class its function says, whatever the name:
    /// the name only picks the expectation here.
    #[test]
    fn the_sky130_cells_are_classified_by_their_function() {
        let lib = crate::cell_class::testlib::sky130_library();
        let map = ClassMap::standard();
        let (mut seen, mut bad) = (0, Vec::new());
        for m in &lib.masters {
            let name = m.name.trim_start_matches("sky130_fd_sc_hd__");
            let base = name.rsplit_once('_').map_or(name, |(b, _)| b);
            let want = match base {
                "inv" | "clkinv" | "clkinvlp" => Kind::Comb(Class::Inverter),
                "buf" | "clkbuf" | "clkdlybuf4s15" | "clkdlybuf4s18" | "clkdlybuf4s25"
                | "clkdlybuf4s50" | "dlygate4sd1" | "dlygate4sd2" | "dlygate4sd3"
                | "dlymetal6s2s" | "dlymetal6s4s" | "dlymetal6s6s" | "bufbuf" | "probe_p"
                | "probec_p" => Kind::Comb(Class::Buffer),
                "nand2" | "nand3" | "nand4" | "nor2" | "nor3" | "nor4" => {
                    Kind::Comb(Class::NandNor)
                }
                "and2" | "and3" | "and4" | "or2" | "or3" | "or4" => Kind::Comb(Class::AndOr),
                "a21oi" | "a22oi" | "a211oi" | "a221oi" | "a222oi" | "a31oi" | "a32oi"
                | "a41oi" | "o21ai" | "o22ai" | "o211ai" | "o221ai" | "o31ai" | "o32ai"
                | "o41ai" | "a21o" | "a22o" | "a211o" | "a221o" | "a31o" | "a32o" | "a41o"
                | "o21a" | "o22a" | "o211a" | "o221a" | "o31a" | "o32a" | "o41a" => {
                    Kind::Comb(Class::AoiOai)
                }
                "xor2" | "xnor2" | "xor3" | "xnor3" => Kind::Comb(Class::XorXnor),
                "mux2" | "mux2i" => Kind::Comb(Class::Mux2),
                "mux4" => Kind::Comb(Class::Mux4),
                "maj3" => Kind::Comb(Class::Maj3),
                "fa" | "ha" => Kind::Comb(Class::FaHa),
                "dfxtp" | "dfrtp" | "dlxtp" | "dlclkp" => Kind::Seq,
                _ => continue,
            };
            if kind_of(m, map) != want {
                bad.push(format!("{}: {:?} not {want:?}", m.name, kind_of(m, map)));
            }
            seen += 1;
        }
        assert!(bad.is_empty(), "{bad:#?}");
        assert!(seen > 100, "only {seen} cells were checked");
    }

    #[test]
    fn counts_add_by_class() {
        let mut c = Classes::default();
        c.add(Kind::Comb(Class::Inverter), 3.75, 2);
        c.add(Kind::Comb(Class::Inverter), 3.75, 2);
        c.add(Kind::Comb(Class::Mux2), 11.26, 4);
        c.add(Kind::Seq, 20.0, 3);
        assert_eq!(c.of(Class::Inverter).count, 2);
        assert_eq!(c.of(Class::Inverter).pins, 4);
        assert_eq!(c.comb_total().count, 3);
        assert_eq!(c.seq.count, 1);
        let mut d = Classes::default();
        d.merge(&c);
        d.merge(&c);
        assert_eq!(d.of(Class::Mux2).count, 2);
    }
}
