//! Latches with parts at places that depend on values: generated processes against a model of
//! their statements, and that the data of a bit does not change when the latch closes.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_word::{Bits, Evaluator, OpId, OpKind, StrId, Val, ValueId, WordIr};
use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::generated::Gen;
use crate::machine::Machine;
use crate::word::{ops, run, top};

/// The bits of the input `d`.
const DATA: u64 = 16;

/// A process that is a latch of an array with elements of `row` bits.
struct Latch {
    count: u64,
    row: u64,
    low: u64,
    is_up: bool,
    body: Vec<Statement>,
}

enum Statement {
    Write(Write),
    /// Which input is the condition, and the statements where it is 1 and 0.
    If(&'static str, [Vec<Statement>; 2]),
    /// The statements for each value of `a`, the last ones for the others.
    Case(Vec<Vec<Statement>>),
}

/// `len` elements from the one at `times * (a mod of) + from` up get the bits of `d` from bit
/// `data` up.
struct Write {
    len: u64,
    times: u64,
    of: u64,
    from: u64,
    /// The bit of the element, when the write has only that one.
    bit: Option<u64>,
    data: u64,
}

fn index(gen_: &mut Gen, n: usize) -> usize {
    usize::try_from(gen_.below(u64::try_from(n).unwrap())).unwrap()
}

impl Write {
    fn new(gen_: &mut Gen, count: u64, row: u64) -> Self {
        let len = 1 + gen_.below(4).min(count - 2);
        let times = [0, len, len, len, 1, 3][index(gen_, 6)];
        let from = gen_.below(count - len + 1);
        // All of them are in the array.
        let of = (count - len - from).checked_div(times).unwrap_or(0) + 1;
        Self {
            len,
            times,
            of: of.min(5),
            from,
            bit: (len == 1 && row > 1 && gen_.below(3) == 0).then(|| gen_.below(row)),
            data: gen_.below(DATA - len * row + 1),
        }
    }

    /// Each bit of the latch that it writes for a value of `a`, with the bit of `d` for it.
    fn bits(&self, row: u64, a: u64) -> Vec<(u64, u64)> {
        let start = self.times * (a % self.of) + self.from;
        match self.bit {
            Some(bit) => vec![(start * row + bit, self.data)],
            None => (0..self.len * row)
                .map(|i| (start * row + i, self.data + i))
                .collect(),
        }
    }

    /// Each bit of the latch with a bit of `d` that it can have from this write at some place of
    /// the array.
    fn sources(&self, latch: &Latch) -> Vec<(u64, u64)> {
        let (len, all) = (self.len, latch.count * latch.row);
        if self.times == 0 {
            return self.bits(latch.row, 0);
        }
        let of = |start: u64| {
            let one = Self {
                times: 0,
                from: 0,
                of: 1,
                ..*self
            };
            let bits = one.bits(latch.row, 0).into_iter();
            bits.map(move |(bit, data)| (bit + start * latch.row, data))
        };
        let starts = 0..latch.count + len;
        let starts =
            starts.filter(|s| !self.times.is_multiple_of(len) || s % len == self.from % len);
        // A start below the array is a start of the same bits.
        let bits = starts.flat_map(of);
        let bits = bits.filter(|(bit, _)| *bit >= len * latch.row);
        bits.map(|(bit, data)| (bit - len * latch.row, data))
            .filter(|(bit, _)| *bit < all)
            .collect()
    }

    fn text(&self, latch: &Latch) -> String {
        let (len, row) = (self.len, latch.row);
        let place = |past: u64| {
            let from = self.from + latch.low + past;
            match self.times {
                0 => from.to_string(),
                1 => format!("a mod {} + {from}", self.of),
                times if past.is_multiple_of(2) => {
                    format!("{times} * (a mod {}) + {from}", self.of)
                }
                times => format!("{from} + (a mod {}) * {times}", self.of),
            }
        };
        let data = |low: u64, n: u64| format!("d({} downto {low})", low + n - 1);
        let (first, last) = (place(0), place(len - 1));
        if row == 1 && len == 1 {
            return format!("m({first}) <= d({});", self.data);
        }
        if let Some(bit) = self.bit {
            return format!("m({first})({bit}) <= d({});", self.data);
        }
        if len == 1 {
            return format!("m({first}) <= {};", data(self.data, row));
        }
        let part = if latch.is_up {
            format!("m({first} to {last})")
        } else {
            format!("m({last} downto {first})")
        };
        let mut of: Vec<String> = (0..len)
            .map(|i| match row {
                1 => format!("d({})", self.data + i),
                _ => data(self.data + i * row, row),
            })
            .collect();
        if !latch.is_up {
            of.reverse();
        }
        format!("{part} <= ({});", of.join(", "))
    }
}

impl Statement {
    fn list(gen_: &mut Gen, depth: u32, (count, row): (u64, u64)) -> Vec<Self> {
        let size = (count, row);
        let many = 1 + gen_.below(2);
        let one = |gen_: &mut Gen| match gen_.below(5) {
            0 | 1 if depth > 0 => {
                let other = match gen_.below(2) {
                    0 => Vec::new(),
                    _ => Self::list(gen_, depth - 1, size),
                };
                let arms = [Self::list(gen_, depth - 1, size), other];
                Self::If(["c", "f"][index(gen_, 2)], arms)
            }
            2 if depth > 0 => {
                let arm = |i| match (i, gen_.below(3)) {
                    (0, _) | (_, 0) => Vec::new(),
                    _ => Self::list(gen_, depth - 1, size),
                };
                Self::Case([1, 2, 0].map(arm).into())
            }
            _ => Self::Write(Write::new(gen_, count, row)),
        };
        (0..many).map(|_| one(gen_)).collect()
    }

    fn text(&self, latch: &Latch, out: &mut String) {
        let all = |list: &[Self], out: &mut String| {
            if list.is_empty() {
                out.push_str("null;\n");
            }
            for one in list {
                one.text(latch, out);
            }
        };
        match self {
            Self::Write(write) => writeln!(out, "{}", write.text(latch)).unwrap(),
            Self::If(condition, [then, other]) => {
                writeln!(out, "if {condition} = '1' then").unwrap();
                all(then, out);
                out.push_str("else\n");
                all(other, out);
                out.push_str("end if;\n");
            }
            Self::Case(arms) => {
                out.push_str("case a is\n");
                for (i, arm) in arms.iter().enumerate() {
                    if i + 1 < arms.len() {
                        writeln!(out, "when {i} =>").unwrap();
                    } else {
                        out.push_str("when others =>\n");
                    }
                    all(arm, out);
                }
                out.push_str("end case;\n");
            }
        }
    }

    /// Writes to `bits` the bit of `d` that each bit gets, for values of `a`, `c` and `f`.
    fn run(&self, row: u64, [a, c, f]: [u64; 3], bits: &mut [Option<u64>]) {
        let list: &[Self] = match self {
            Self::Write(write) => {
                for (bit, data) in write.bits(row, a) {
                    bits[usize::try_from(bit).unwrap()] = Some(data);
                }
                return;
            }
            Self::If(condition, [then, other]) => {
                let is_met = if *condition == "c" { c } else { f } == 1;
                if is_met { then } else { other }
            }
            Self::Case(arms) => &arms[usize::try_from(a).unwrap().min(arms.len() - 1)],
        };
        for one in list {
            one.run(row, [a, c, f], bits);
        }
    }

    fn writes(&self) -> Vec<&Write> {
        let lists: &[Vec<Self>] = match self {
            Self::Write(write) => return vec![write],
            Self::If(_, arms) => arms,
            Self::Case(arms) => arms,
        };
        lists.iter().flatten().flat_map(Self::writes).collect()
    }
}

impl Latch {
    fn new(seed: u64) -> Self {
        let mut gen_ = Gen { state: seed };
        let (count, row) = ([4, 6, 7, 8, 9, 12][index(&mut gen_, 6)], 1 + gen_.below(3));
        Self {
            count,
            row,
            low: gen_.below(4),
            is_up: gen_.below(2) == 0,
            body: Statement::list(&mut gen_, u32::try_from(seed % 3).unwrap(), (count, row)),
        }
    }

    fn bits(&self) -> usize {
        usize::try_from(self.count * self.row).unwrap()
    }

    fn source(&self) -> String {
        let (low, high) = (self.low, self.low + self.count - 1);
        let range = if self.is_up {
            format!("{low} to {high}")
        } else {
            format!("{high} downto {low}")
        };
        let element = match self.row {
            1 => "std_ulogic".to_owned(),
            row => format!("std_ulogic_vector({} downto 0)", row - 1),
        };
        let mut body = String::new();
        for one in &self.body {
            one.text(self, &mut body);
        }
        let all: Vec<String> = (low..=high).rev().map(|i| format!("m({i})")).collect();
        top(
            &format!(
                "e, c, f : in std_ulogic; a : in natural range 0 to 7;
                 d : in std_ulogic_vector({} downto 0); q : out std_ulogic_vector({} downto 0)",
                DATA - 1,
                self.count * self.row - 1
            ),
            &format!(
                "type rows is array (integer range <>) of {element}; signal m : rows({range});"
            ),
            &format!(
                "process (all) begin if e = '1' then\n{body}end if; end process; q <= {};",
                all.join(" & ")
            ),
        )
    }

    /// For each bit, the bits of `d` that a write to it can have; none if no input leads to one.
    fn sources(&self) -> Vec<BTreeSet<u64>> {
        let mut all = vec![BTreeSet::new(); self.bits()];
        for write in self.body.iter().flat_map(Statement::writes) {
            for (bit, data) in write.sources(self) {
                all[usize::try_from(bit).unwrap()].insert(data);
            }
        }
        let mut bits = vec![None; self.bits()];
        for i in 0..32 {
            for one in &self.body {
                one.run(self.row, [i & 7, i >> 3 & 1, i >> 4], &mut bits);
            }
        }
        for (of, _) in all.iter_mut().zip(bits).filter(|(_, bit)| bit.is_none()) {
            of.clear();
        }
        all
    }
}

/// The data for the inputs of each bit of `q` that a latch holds.
fn data(
    ir: &WordIr,
    places: &[(usize, ValueId, u32)],
    inputs: &[(&str, u64)],
) -> Vec<(usize, bool)> {
    let values = eval(ir, inputs, None);
    let bit = |(place, d, i): &(usize, ValueId, u32)| {
        let (_, value) = values.iter().find(|(v, _)| v == d).unwrap();
        (*place, value.bits.bit(*i))
    };
    places.iter().map(bit).collect()
}

/// For each bit of a latch the bit of `q` that it is, the data of the latch and the bit there.
fn places(ir: &WordIr) -> Vec<(usize, ValueId, u32)> {
    let m = *ir.modules().last().unwrap();
    let of = |kind| {
        ir.ops_of(m)
            .into_iter()
            .filter(move |op| ir.op_kind(*op) == kind)
    };
    let q = ir.op_args(of(OpKind::Output).next().unwrap())[0];
    let mut all = Vec::new();
    for op in of(OpKind::Latch) {
        for i in 0..ir.value_width(ValueId::new(ir.op_results(op).start)) {
            let values = eval(ir, &[], Some((op, i)));
            let (_, value) = values.iter().find(|(v, _)| *v == q).unwrap();
            let place = (0..value.bits.width()).find(|i| value.bits.bit(*i));
            all.push((place.unwrap() as usize, ir.op_args(op)[1], i));
        }
    }
    all
}

/// The values for the inputs, or zeros, with zeros in the latches but for one bit of one.
fn eval(ir: &WordIr, inputs: &[(&str, u64)], one: Option<(OpId, u32)>) -> Vec<(ValueId, Val)> {
    let m = *ir.modules().last().unwrap();
    let mut free = Vec::new();
    for op in ir.ops_of(m) {
        let value = match ir.op_kind(op) {
            OpKind::Latch => one
                .filter(|(of, _)| *of == op)
                .map_or(0, |(_, bit)| 1 << bit),
            OpKind::Input => {
                let name = ir.str(StrId::new(ir.op_attr(op)[0]));
                inputs
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map_or(0, |(_, v)| *v)
            }
            _ => continue,
        };
        let v = ValueId::new(ir.op_results(op).start);
        free.push((v, Bits::from_u64(ir.value_width(v), value).unwrap()));
    }
    free.sort_unstable_by_key(|(v, _)| *v);
    Evaluator::new(ir, m).unwrap().eval(&free).unwrap()
}

/// The inputs with values, `d` as the last one.
fn inputs(gen_: &mut Gen) -> [(&'static str, u64); 5] {
    [("e", 2), ("c", 2), ("f", 2), ("a", 8), ("d", 1 << DATA)]
        .map(|(name, n)| (name, gen_.below(n)))
}

/// Each bit has the last value that a write gave it while the latch was open. A bit with the same
/// source in each write has it as its data whatever the other inputs are, so it does not change
/// when they close the latch.
#[test]
fn a_latch_does_as_its_statements_and_its_data_waits_for_it() {
    let (mut waiting, mut moving) = (0, 0);
    for seed in 0..150 {
        let latch = Latch::new(seed);
        let text = latch.source();
        let found = run("top", &text);
        let mut gen_ = Gen { state: !seed };
        let mut machine = Machine::new(&found.ir);
        let sources = latch.sources();
        // A bit that nothing has written yet starts with 0 in the machine, or has no latch.
        let mut want = vec![None; latch.bits()];
        for _ in 0..60 {
            let inputs = inputs(&mut gen_);
            let [is_open, condition, other, place, data] = inputs.map(|(_, value)| value);
            for (name, value) in inputs {
                machine.set(name, value);
            }
            machine.step();
            let mut bits = vec![None; latch.bits()];
            for one in latch.body.iter().filter(|_| is_open == 1) {
                one.run(latch.row, [place, condition, other], &mut bits);
            }
            for (bit, source) in bits.into_iter().enumerate() {
                if let Some(source) = source {
                    want[bit] = Some(data >> source & 1 == 1);
                }
            }
            for (bit, (got, want)) in machine.bits("q").into_iter().zip(&want).enumerate() {
                let is_same = want.map_or(got != Some(true), |_| got == *want);
                assert!(is_same, "bit {bit} of seed {seed}\n{text}");
            }
        }
        let places = places(&found.ir);
        for _ in 0..8 {
            let inputs = inputs(&mut gen_);
            for (place, bit) in data(&found.ir, &places, &inputs) {
                let source = &sources[place];
                let Some(source) = source.first().filter(|_| source.len() == 1) else {
                    moving += 1;
                    continue;
                };
                waiting += 1;
                let text = format!("seed {seed} for {inputs:?}\n{text}\n{:#?}", ops(&found.ir));
                assert_eq!(bit, inputs[4].1 >> source & 1 == 1, "bit {place} of {text}");
            }
        }
    }
    assert!(waiting > 3000 && moving > 3000, "{waiting} {moving}");
}

/// The op that makes the data of each latch.
fn data_ops(ports: &str, body: &str) -> Vec<String> {
    let ports = format!("e, c : in std_ulogic; a : in natural range 0 to 3; {ports}");
    let body = format!("process (all) begin if e = '1' then {body} end if; end process;");
    let found = run("top", &top(&ports, "", &body));
    let all = ops(&found.ir);
    let of = |op: &String| {
        let data = op.split_once(" = latch ")?.1.split(" : ").next()?;
        let (_, data) = data.rsplit_once(", ")?;
        let start = format!("{data} = ");
        Some(
            all.iter()
                .find_map(|op| op.strip_prefix(&start))
                .unwrap()
                .to_owned(),
        )
    };
    all.iter().filter_map(of).collect()
}

/// The index, and the start of a slice that is at a multiple of its length, are only in the
/// enable. Another start chooses the data too: of the bits of the slice, each bit of the array has
/// the same one for two starts that are its length apart.
#[test]
fn an_index_that_closes_a_latch_does_not_change_its_data() {
    let ports = "d : in std_ulogic_vector(7 downto 0); q : out std_ulogic_vector(3 downto 0)";
    let one = vec!["extract %3, 0 : i1"; 4];
    assert_eq!(data_ops(ports, "q(a) <= d(0);"), one);
    assert_eq!(
        data_ops(ports, "if c = '1' then q(a) <= d(0); end if;"),
        one
    );
    let each = ["extract %3, 0 : i1", "extract %3, 1 : i1"];
    let pairs = [each, each].concat();
    let pair = "q(2 * (a mod 2) + 1 downto 2 * (a mod 2)) <= d(1 downto 0);";
    assert_eq!(data_ops(ports, pair), pairs);
    let moving = "q(a + 1 downto a) <= d(1 downto 0);";
    let data = data_ops(ports, moving);
    assert_eq!(data[..2], data[2..]);
    assert!(data[0].starts_with("extract %"), "{data:#?}");
}
