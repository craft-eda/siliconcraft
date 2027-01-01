//! Generated hierarchies against a model of them that knows nothing of bits in words: a value is
//! the list of its elements from the left, an association pairs two lists, and a unit is a list
//! of assignments and instances.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "test code")]

use std::fmt::Write as _;

use sc_downto::{Options, Source, word};

use crate::generated::Gen;
use crate::instances::pattern;
use crate::machine::{Machine, to_text};
use crate::word::{HEAD, print};

/// The types that are not in a package of the standard.
const TYPES: &str = "package p is
  type rows is array (integer range <>) of std_ulogic_vector(2 downto 0);
  type pair is record f : std_ulogic_vector(0 to 1); g : std_ulogic; end record;
  type pairs is array (integer range <>) of pair;
end;";

/// The signal and the bit of it that an output drives; an open output drives none.
type Sink = Option<(usize, usize)>;

/// How many single bits each row has.
const ROW: usize = 3;

/// The kinds of a vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Plain,
    Unsigned,
    Signed,
    /// Its elements are of type `bit`.
    Bits,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Plain => "std_ulogic_vector",
            Self::Unsigned => "unsigned",
            Self::Signed => "signed",
            Self::Bits => "bit_vector",
        }
    }

    /// `x`, a plain vector, as one of this kind.
    fn of_plain(self, x: &str) -> String {
        match self {
            Self::Plain => x.to_owned(),
            Self::Unsigned | Self::Signed => format!("{}({x})", self.name()),
            Self::Bits => format!("to_bitvector({x})"),
        }
    }

    /// `x` of this kind as a plain vector.
    fn to_plain(self, x: &str) -> String {
        match self {
            Self::Plain => x.to_owned(),
            Self::Unsigned | Self::Signed => format!("std_ulogic_vector({x})"),
            Self::Bits => format!("to_stdulogicvector({x})"),
        }
    }
}

/// An index range of `len` elements from `left`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    left: i64,
    is_down: bool,
    len: usize,
}

impl Range {
    fn at(self, place: usize) -> i64 {
        let place = i64::try_from(place).unwrap();
        if self.is_down {
            self.left - place
        } else {
            self.left + place
        }
    }

    /// The range of `len` elements from the place `from`.
    fn part(self, from: usize, len: usize) -> String {
        let (left, right) = (self.at(from), self.at(from + len - 1));
        let direction = if self.is_down { "downto" } else { "to" };
        format!("{left} {direction} {right}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Ty {
    Bit(Kind),
    Vector(Kind, Range),
    Rows(Range),
    Pair,
    Pairs(Range),
}

const ROW_RANGE: Range = Range {
    left: 2,
    is_down: true,
    len: ROW,
};

impl Ty {
    fn text(&self) -> String {
        match self {
            Self::Bit(Kind::Bits) => "bit".to_owned(),
            Self::Bit(_) => "std_ulogic".to_owned(),
            Self::Vector(kind, r) => format!("{}({})", kind.name(), r.part(0, r.len)),
            Self::Rows(r) => format!("work.p.rows({})", r.part(0, r.len)),
            Self::Pair => "work.p.pair".to_owned(),
            Self::Pairs(r) => format!("work.p.pairs({})", r.part(0, r.len)),
        }
    }

    /// The elements of `name`, which has this type, with their types.
    fn elements(&self, name: &str) -> Vec<(String, Ty)> {
        let all = |r: &Range, ty: Ty| {
            (0..r.len)
                .map(|i| (format!("{name}({})", r.at(i)), ty.clone()))
                .collect()
        };
        match self {
            Self::Bit(_) => vec![(name.to_owned(), self.clone())],
            Self::Vector(kind, r) => all(r, Self::Bit(*kind)),
            Self::Rows(r) => all(r, Self::Vector(Kind::Plain, ROW_RANGE)),
            Self::Pair => {
                let f = Range {
                    left: 0,
                    is_down: false,
                    len: 2,
                };
                vec![
                    (format!("{name}.f"), Self::Vector(Kind::Plain, f)),
                    (format!("{name}.g"), Self::Bit(Kind::Plain)),
                ]
            }
            Self::Pairs(r) => all(r, Self::Pair),
        }
    }

    /// The single bits of `name` from the left, each as `std_ulogic`, or as it is for a target.
    fn bits(&self, name: &str) -> Vec<(String, Kind)> {
        if let Self::Bit(kind) = self {
            return vec![(name.to_owned(), *kind)];
        }
        let all = self.elements(name).into_iter();
        all.flat_map(|(name, ty)| ty.bits(&name)).collect()
    }

    fn len(&self) -> usize {
        match self {
            Self::Bit(_) => 1,
            Self::Vector(_, r) => r.len,
            Self::Rows(r) => r.len * ROW,
            Self::Pair => 3,
            Self::Pairs(r) => r.len * 3,
        }
    }

    /// A literal with these bits.
    fn literal(&self, bits: &[bool]) -> String {
        let text: String = bits.iter().map(|b| if *b { '1' } else { '0' }).collect();
        let list = |n: usize, ty: &Ty| {
            let all: Vec<String> = bits.chunks(n).map(|b| ty.literal(b)).collect();
            format!("({})", all.join(", "))
        };
        match self {
            Self::Bit(_) => format!("'{text}'"),
            Self::Vector(..) => format!("\"{text}\""),
            Self::Rows(_) => list(ROW, &Self::Vector(Kind::Plain, ROW_RANGE)),
            Self::Pair => format!("(\"{}\", '{}')", &text[..2], &text[2..]),
            Self::Pairs(_) => list(3, &Self::Pair),
        }
    }
}

/// What a bit is made of: the bits of the signals of the unit.
#[derive(Clone, Debug)]
enum Logic {
    Const(bool),
    /// The bit of the generic `k`.
    Generic(u32),
    Bit(usize, usize),
    Not(Box<Logic>),
    Two(char, Box<Logic>, Box<Logic>),
}

impl Logic {
    fn value(&self, signals: &[Vec<bool>], k: u32) -> bool {
        match self {
            Self::Const(b) => *b,
            Self::Generic(i) => (k >> i) & 1 == 1,
            Self::Bit(s, i) => signals[*s][*i],
            Self::Not(a) => !a.value(signals, k),
            Self::Two(op, a, b) => {
                let (a, b) = (a.value(signals, k), b.value(signals, k));
                match op {
                    '&' => a && b,
                    '|' => a || b,
                    _ => a != b,
                }
            }
        }
    }
}

/// A signal or port in the making.
#[derive(Clone, Debug)]
struct Signal {
    name: String,
    ty: Ty,
    /// Whether each bit has its value.
    ready: Vec<bool>,
    is_input: bool,
}

#[derive(Clone, Debug)]
enum Step {
    Assign(usize, usize, Logic),
    Unit {
        of: usize,
        shape: Shape,
        k: (bool, u32),
        inputs: Vec<Logic>,
        outputs: Vec<Sink>,
    },
}

/// The generics that say what the ports are.
#[derive(Clone, Copy, Debug, Default)]
struct Shape {
    width: usize,
    low: i64,
}

/// The ports of a unit: the name, whether it is an input, the type, and the default.
type Ports = Vec<(String, bool, Ty, Option<Vec<bool>>)>;

/// A design entity.
struct Unit {
    name: String,
    /// For the entity with a width of its ports: whether each of them falls.
    sized: Option<[bool; 3]>,
    ports: Ports,
    signals: usize,
    steps: Vec<Step>,
}

impl Unit {
    fn ports(&self, shape: Shape) -> Ports {
        let Some(falls) = self.sized else {
            return self.ports.clone();
        };
        let names = [("a", true), ("b", true), ("y", false)];
        let all = names.into_iter().zip(falls);
        all.map(|((name, is_input), is_down)| {
            let last = shape.low + i64::try_from(shape.width).unwrap() - 1;
            let range = Range {
                left: if is_down { last } else { shape.low },
                is_down,
                len: shape.width,
            };
            (
                name.to_owned(),
                is_input,
                Ty::Vector(Kind::Plain, range),
                None,
            )
        })
        .collect()
    }
}

/// The outputs of a unit for its inputs.
fn run(units: &[Unit], of: usize, shape: Shape, k: u32, inputs: &[bool]) -> Vec<bool> {
    let unit = &units[of];
    if unit.sized.is_some() {
        let (a, b) = inputs.split_at(shape.width);
        let of = |i: usize| a[(i + k as usize) % shape.width] != (b[i] && (k >> 2) & 1 == 1);
        return (0..shape.width).map(of).collect();
    }
    let mut signals = vec![Vec::new(); unit.signals];
    let mut rest = inputs;
    for (signal, (_, is_input, ty, _)) in signals.iter_mut().zip(&unit.ports) {
        let (own, next) = rest.split_at(if *is_input { ty.len() } else { 0 });
        *signal = own.to_vec();
        rest = next;
    }
    let set = |signals: &mut Vec<Vec<bool>>, s: usize, i: usize, value: bool| {
        if signals[s].len() <= i {
            signals[s].resize(i + 1, false);
        }
        signals[s][i] = value;
    };
    for step in &unit.steps {
        match step {
            Step::Assign(s, i, logic) => {
                let value = logic.value(&signals, k);
                set(&mut signals, *s, *i, value);
            }
            Step::Unit {
                of,
                shape,
                k: (is_sum, c),
                inputs,
                outputs,
            } => {
                let inputs: Vec<bool> = inputs.iter().map(|l| l.value(&signals, k)).collect();
                let inner = if *is_sum { (k + c) % 8 } else { *c };
                let values = run(units, *of, *shape, inner, &inputs);
                assert_eq!(values.len(), outputs.len());
                for (to, value) in outputs.iter().zip(values) {
                    if let Some((s, i)) = to {
                        set(&mut signals, *s, *i, value);
                    }
                }
            }
        }
    }
    let outputs = unit.ports.iter().zip(signals).filter(|(p, _)| !p.1);
    outputs.flat_map(|(_, s)| s).collect()
}

/// A unit in the making.
struct Maker<'g> {
    random: &'g mut Gen,
    signals: Vec<Signal>,
    steps: Vec<Step>,
    statements: Vec<String>,
    /// How many names there are.
    names: usize,
}

/// An association: the formal, and the actual or `open`.
type Map = Vec<(String, String)>;

impl Maker<'_> {
    fn pick(&mut self, n: usize) -> usize {
        usize::try_from(self.random.below(n.try_into().unwrap())).unwrap()
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.random.below(n) == 0
    }

    fn bits(&mut self, n: usize) -> Vec<bool> {
        (0..n).map(|_| self.one_in(2)).collect()
    }

    fn range(&mut self, len: usize) -> Range {
        Range {
            left: i64::try_from(self.pick(9)).unwrap() + 8,
            is_down: self.one_in(2),
            len,
        }
    }

    fn name(&mut self, prefix: &str) -> String {
        self.names += 1;
        format!("{prefix}{}", self.names)
    }

    fn declare(&mut self, ty: Ty) -> usize {
        let name = self.name("s");
        self.signals.push(Signal {
            name,
            ready: vec![false; ty.len()],
            ty,
            is_input: false,
        });
        self.signals.len() - 1
    }

    /// A bit that has its value, as `std_ulogic` text.
    fn bit(&mut self) -> (String, Logic) {
        for _ in 0..20 {
            let s = self.pick(self.signals.len());
            let signal = &self.signals[s];
            let i = self.random.below(signal.ready.len().try_into().unwrap());
            let i = usize::try_from(i).unwrap();
            if signal.ready[i] {
                let (name, kind) = signal.ty.bits(&signal.name).swap_remove(i);
                let text = if kind == Kind::Bits {
                    format!("to_stdulogic({name})")
                } else {
                    name
                };
                return (text, Logic::Bit(s, i));
            }
        }
        let b = self.one_in(2);
        (Ty::Bit(Kind::Plain).literal(&[b]), Logic::Const(b))
    }

    fn logic(&mut self) -> (String, Logic) {
        let ((left, a), (right, b)) = (self.bit(), self.bit());
        let (word, op) = [("and", '&'), ("or", '|'), ("xor", '^')][self.pick(3)];
        let k = u32::try_from(self.pick(3)).unwrap();
        let two = Logic::Two(op, Box::new(a), Box::new(b));
        if self.one_in(2) {
            return (
                format!("(not ({left} {word} {right}))"),
                Logic::Not(Box::new(two)),
            );
        }
        let text = format!("(({left} {word} {right}) xor bit_of(k, {k}))");
        let generic = Box::new(Logic::Generic(k));
        (text, Logic::Two('^', Box::new(two), generic))
    }

    /// The name of `len` elements of a plain vector that have their values, or of `kind`.
    fn slice(&mut self, kind: Kind, len: usize) -> Option<(String, Vec<Logic>)> {
        let mut all = Vec::new();
        for (s, signal) in self.signals.iter().enumerate() {
            let mut vectors = Vec::new();
            let mut low = 0;
            let mut todo = vec![(signal.name.clone(), signal.ty.clone())];
            while let Some((name, ty)) = todo.pop() {
                match &ty {
                    Ty::Vector(own, range) => {
                        if *own == kind && range.len >= len {
                            vectors.push((name, *range, low));
                        }
                        low += ty.len();
                    }
                    Ty::Bit(_) => low += 1,
                    _ => todo.extend(ty.elements(&name).into_iter().rev()),
                }
            }
            for (name, range, low) in vectors {
                for from in 0..=range.len - len {
                    if signal.ready[low + from..low + from + len]
                        .iter()
                        .all(|r| *r)
                    {
                        let text = if range.len == len {
                            name.clone()
                        } else {
                            format!("{name}({})", range.part(from, len))
                        };
                        let of = (low + from..low + from + len).map(|i| Logic::Bit(s, i));
                        all.push((text, of.collect()));
                    }
                }
            }
        }
        if all.is_empty() {
            return None;
        }
        let i = self.pick(all.len());
        Some(all.swap_remove(i))
    }

    /// A signal of a type with the same elements that has its value.
    fn whole(&mut self, ty: &Ty) -> Option<(String, Vec<Logic>)> {
        let is_like = |own: &Ty| match (own, ty) {
            (Ty::Rows(a), Ty::Rows(b)) | (Ty::Pairs(a), Ty::Pairs(b)) => a.len == b.len,
            (Ty::Pair, Ty::Pair) => true,
            _ => false,
        };
        let all: Vec<usize> = (0..self.signals.len())
            .filter(|s| {
                let signal = &self.signals[*s];
                is_like(&signal.ty) && signal.ready.iter().all(|r| *r)
            })
            .collect();
        if all.is_empty() {
            return None;
        }
        let s = all[self.pick(all.len())];
        let bits = (0..ty.len()).map(|i| Logic::Bit(s, i)).collect();
        Some((self.signals[s].name.clone(), bits))
    }

    /// An actual for an input of type `ty` as one expression.
    fn actual(&mut self, ty: &Ty) -> (String, Vec<Logic>) {
        let chosen = match ty {
            Ty::Bit(kind) => {
                let (text, logic) = if self.one_in(3) {
                    self.logic()
                } else {
                    self.bit()
                };
                let text = match (kind, text.strip_prefix('\'')) {
                    (Kind::Bits, None) => format!("to_bit({text})"),
                    _ => text,
                };
                Some((text, vec![logic]))
            }
            Ty::Vector(kind, range) => match self.pick(4) {
                0 => self.slice(*kind, range.len),
                1 => {
                    let one = self.slice(Kind::Plain, range.len);
                    one.map(|(text, bits)| (kind.of_plain(&text), bits))
                }
                2 => {
                    let one = self.slice(Kind::Plain, range.len);
                    let not = |b: Logic| Logic::Not(Box::new(b));
                    one.map(|(text, bits)| {
                        let text = kind.of_plain(&format!("not {text}"));
                        (text, bits.into_iter().map(not).collect())
                    })
                }
                _ => {
                    let two = self.slice(Kind::Plain, range.len);
                    let two = two.zip(self.slice(Kind::Plain, range.len));
                    two.map(|((x, a), (y, b))| {
                        let pairs = a.into_iter().zip(b);
                        let xor = |(a, b)| Logic::Two('^', Box::new(a), Box::new(b));
                        let text = kind.of_plain(&format!("{x} xor {y}"));
                        (text, pairs.map(xor).collect())
                    })
                }
            },
            _ => self.whole(ty),
        };
        chosen.unwrap_or_else(|| {
            let bits = self.bits(ty.len());
            (
                ty.literal(&bits),
                bits.into_iter().map(Logic::Const).collect(),
            )
        })
    }

    /// The parts of a formal that have actuals of their own.
    fn parts(&mut self, formal: &str, ty: &Ty) -> Vec<(String, Ty)> {
        let Ty::Vector(kind, range) = ty else {
            return ty.elements(formal);
        };
        let mut out = Vec::new();
        let mut from = 0;
        while from < range.len {
            let len = self.pick(range.len - from) + 1;
            out.push(if len == 1 && self.one_in(2) {
                let name = format!("{formal}({})", range.at(from));
                (name, Ty::Bit(*kind))
            } else {
                let name = format!("{formal}({})", range.part(from, len));
                let part = Range {
                    left: range.at(from),
                    len,
                    ..*range
                };
                (name, Ty::Vector(*kind, part))
            });
            from += len;
        }
        out
    }

    fn input(&mut self, formal: &str, ty: &Ty, map: &mut Map) -> Vec<Logic> {
        if !matches!(ty, Ty::Bit(_)) && self.one_in(3) {
            let parts = self.parts(formal, ty);
            if parts.len() > 1 {
                let all = parts.iter();
                return all.flat_map(|(f, ty)| self.input(f, ty, map)).collect();
            }
        }
        let (text, bits) = self.actual(ty);
        map.push((formal.to_owned(), text));
        bits
    }

    /// A name that the elements of an output of `len` bits of `kind` can drive.
    fn target(&mut self, kind: Kind, len: usize) -> (String, Vec<(usize, usize)>) {
        let free: Vec<(usize, usize)> = (self.signals.iter().enumerate())
            .filter_map(|(s, signal)| match signal.ty {
                Ty::Vector(own, _) if own == kind && !signal.is_input => Some((s, signal)),
                _ => None,
            })
            .flat_map(|(s, signal)| {
                let last = signal.ready.len().checked_sub(len);
                let is_free = |from: &usize| signal.ready[*from..from + len].iter().all(|r| !r);
                let all = last.map_or(0, |l| l + 1);
                (0..all)
                    .filter(is_free)
                    .map(move |from| (s, from))
                    .collect::<Vec<_>>()
            })
            .collect();
        let (s, from) = if free.is_empty() || self.one_in(3) {
            let more = self.pick(4);
            let range = self.range(len + more);
            let from = self.pick(more + 1);
            (self.declare(Ty::Vector(kind, range)), from)
        } else {
            free[self.pick(free.len())]
        };
        let signal = &self.signals[s];
        let Ty::Vector(_, range) = signal.ty else {
            unreachable!();
        };
        let name = if range.len == len {
            signal.name.clone()
        } else {
            format!("{}({})", signal.name, range.part(from, len))
        };
        (name, (from..from + len).map(|i| (s, i)).collect())
    }

    fn output(&mut self, formal: &str, ty: &Ty, map: &mut Map) -> Vec<Sink> {
        if !matches!(ty, Ty::Bit(_)) && self.one_in(3) {
            let parts = self.parts(formal, ty);
            if parts.len() > 1 {
                let all = parts.iter();
                return all.flat_map(|(f, ty)| self.output(f, ty, map)).collect();
            }
        }
        let (formal, actual, bits) = match ty {
            Ty::Bit(kind) => {
                let (_, bits) = self.target(Kind::Plain, 1);
                let signal = &self.signals[bits[0].0];
                let element = signal.ty.bits(&signal.name).swap_remove(bits[0].1).0;
                let formal = match kind {
                    Kind::Bits => format!("to_stdulogic({formal})"),
                    _ => formal.to_owned(),
                };
                (formal, element, bits)
            }
            Ty::Vector(kind, range) => {
                if *kind == Kind::Plain || self.one_in(2) {
                    let (name, bits) = self.target(*kind, range.len);
                    (formal.to_owned(), name, bits)
                } else {
                    let (name, bits) = self.target(Kind::Plain, range.len);
                    (kind.to_plain(formal), name, bits)
                }
            }
            Ty::Pair => {
                let s = self.declare(Ty::Pair);
                let bits = (0..ty.len()).map(|i| (s, i)).collect();
                (formal.to_owned(), self.signals[s].name.clone(), bits)
            }
            Ty::Rows(range) | Ty::Pairs(range) => {
                let range = self.range(range.len);
                let own = if matches!(ty, Ty::Rows(_)) {
                    Ty::Rows(range)
                } else {
                    Ty::Pairs(range)
                };
                let s = self.declare(own);
                let bits = (0..ty.len()).map(|i| (s, i)).collect();
                (formal.to_owned(), self.signals[s].name.clone(), bits)
            }
        };
        // Only after the whole port map has its value, but nothing reads it before the next one.
        for (s, i) in &bits {
            self.signals[*s].ready[*i] = true;
        }
        map.push((formal, actual));
        bits.into_iter().map(Some).collect()
    }

    /// The port map of `ports`, with what the inputs are made of and what the outputs drive.
    fn port_map(&mut self, ports: &Ports) -> (String, Vec<Logic>, Vec<Sink>) {
        let mut groups: Vec<Map> = Vec::new();
        let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
        // The inputs first, so that none of them reads an output.
        for (name, _, ty, default) in ports.iter().filter(|p| p.1) {
            let mut map = Vec::new();
            match default {
                Some(bits) if self.one_in(2) => {
                    if self.one_in(2) {
                        map.push((name.clone(), "open".to_owned()));
                    }
                    inputs.extend(bits.iter().map(|b| Logic::Const(*b)));
                }
                _ => inputs.extend(self.input(name, ty, &mut map)),
            }
            groups.push(map);
        }
        for (name, _, ty, _) in ports.iter().filter(|p| !p.1) {
            let mut map = Vec::new();
            if self.one_in(8) {
                map.push((name.clone(), "open".to_owned()));
                outputs.extend(vec![None; ty.len()]);
            } else {
                outputs.extend(self.output(name, ty, &mut map));
            }
            groups.push(map);
        }
        // By position when every port has one actual, or by name in any order.
        let by_kind = ports
            .iter()
            .filter(|p| p.1)
            .chain(ports.iter().filter(|p| !p.1));
        let is_whole = by_kind
            .clone()
            .zip(&groups)
            .all(|(port, map)| matches!(map.as_slice(), [(formal, _)] if *formal == port.0));
        let text = if is_whole && self.one_in(2) {
            let of = |port: &(String, bool, Ty, _)| {
                let i = by_kind.clone().position(|p| p.0 == port.0).unwrap();
                groups[i][0].1.clone()
            };
            ports.iter().map(of).collect::<Vec<_>>().join(", ")
        } else {
            let mut all = Vec::new();
            while !groups.is_empty() {
                let i = self.pick(groups.len());
                let mut group = groups.swap_remove(i);
                if self.one_in(2) {
                    group.reverse();
                }
                all.extend(group.into_iter().map(|(f, a)| format!("{f} => {a}")));
            }
            all.join(", ")
        };
        (text, inputs, outputs)
    }

    fn clause(ports: &Ports) -> String {
        let of = |(name, is_input, ty, default): &(String, bool, Ty, Option<Vec<bool>>)| {
            let mode = if *is_input { "in" } else { "out" };
            let default = default.as_ref().map(|b| format!(" := {}", ty.literal(b)));
            format!(
                "{name} : {mode} {}{}",
                ty.text(),
                default.unwrap_or_default()
            )
        };
        ports.iter().map(of).collect::<Vec<_>>().join("; ")
    }

    fn instance(&mut self, units: &[Unit]) {
        let of = self.pick(units.len());
        let unit = &units[of];
        let shape = Shape {
            width: self.pick(5) + 1,
            low: i64::try_from(self.pick(4)).unwrap(),
        };
        let mut ports = unit.ports(shape);
        let k = (self.one_in(2), u32::try_from(self.pick(8)).unwrap());
        let number = if k.0 {
            format!("(k + {}) mod 8", k.1)
        } else {
            k.1.to_string()
        };
        let mut generics = vec![format!("k => {number}")];
        if unit.sized.is_some() {
            generics.push(format!("w => {}", shape.width));
            generics.push(format!("lo => {}", shape.low));
        }
        let generics = generics.join(", ");
        let label = self.name("u");
        let text = if unit.sized.is_none() && self.one_in(3) {
            // A component with its ports in another order.
            let by = self.pick(ports.len());
            ports.rotate_left(by);
            let clause = Self::clause(&ports);
            let component = format!(
                "component {} is generic (k : natural); port ({clause}); end component;",
                unit.name
            );
            let (map, inputs, outputs) = self.port_map(&ports);
            self.push(units, of, shape, k, (&ports, inputs, outputs));
            // The block has the declaration of its own.
            format!(
                "b{label} : block {component} begin {label} : {} generic map ({generics}) \
                 port map ({map}); end block;",
                unit.name
            )
        } else {
            let (map, inputs, outputs) = self.port_map(&ports);
            self.push(units, of, shape, k, (&ports, inputs, outputs));
            format!(
                "{label} : entity work.{} generic map ({generics}) port map ({map});",
                unit.name
            )
        };
        self.statements.push(text);
    }

    /// Adds the step of an instance whose ports `ports` are in another order than those of the
    /// unit.
    fn push(
        &mut self,
        units: &[Unit],
        of: usize,
        shape: Shape,
        k: (bool, u32),
        (ports, inputs, outputs): (&Ports, Vec<Logic>, Vec<Sink>),
    ) {
        let (mut ins, mut outs) = (inputs.as_slice(), outputs.as_slice());
        let mut all_in = std::collections::BTreeMap::new();
        let mut all_out = std::collections::BTreeMap::new();
        for (name, is_input, ty, _) in ports {
            if *is_input {
                let (own, rest) = ins.split_at(ty.len());
                all_in.insert(name.clone(), own.to_vec());
                ins = rest;
            } else {
                let (own, rest) = outs.split_at(ty.len());
                all_out.insert(name.clone(), own.to_vec());
                outs = rest;
            }
        }
        let order = units[of].ports(shape);
        let inputs = order.iter().filter_map(|p| all_in.remove(&p.0)).flatten();
        let outputs = order.iter().filter_map(|p| all_out.remove(&p.0)).flatten();
        self.steps.push(Step::Unit {
            of,
            shape,
            k,
            inputs: inputs.collect(),
            outputs: outputs.collect(),
        });
    }

    /// A block whose ports are made like those of an instance, with assignments in it.
    fn block(&mut self) {
        let ports = random_ports(self, 2, 2, false);
        let (map, inputs, outputs) = self.port_map(&ports);
        let mut body = String::new();
        let mut names = Vec::new();
        for (name, is_input, ty, _) in &ports {
            if *is_input {
                names.extend(ty.bits(name));
            }
        }
        let mut next = outputs.into_iter();
        for (name, _, ty, _) in ports.iter().filter(|p| !p.1) {
            for (bit, kind) in ty.bits(name) {
                let i = self.pick(names.len());
                let (from, of) = &names[i];
                let value = match (of, kind) {
                    (Kind::Bits, Kind::Bits) => from.clone(),
                    (Kind::Bits, _) => format!("to_stdulogic({from})"),
                    (_, Kind::Bits) => format!("to_bit({from})"),
                    _ => from.clone(),
                };
                let _ = write!(body, "{bit} <= not {value}; ");
                if let Some(Some((s, i2))) = next.next() {
                    let logic = Logic::Not(Box::new(inputs[i].clone()));
                    self.steps.push(Step::Assign(s, i2, logic));
                }
            }
        }
        let label = self.name("b");
        let clause = Self::clause(&ports);
        self.statements.push(format!(
            "{label} : block port ({clause}); port map ({map}); begin {body} end block;"
        ));
    }

    /// A chain of instances of the sized entity from row to row, each with another `k`.
    fn chain(&mut self, units: &[Unit]) {
        let Some(of) = units.iter().position(|u| u.sized.is_some()) else {
            return;
        };
        let count = self.pick(3) + 2;
        let range = Range {
            left: -1,
            is_down: false,
            len: count + 1,
        };
        let s = self.declare(Ty::Rows(range));
        let name = self.signals[s].name.clone();
        let (first, bits) = self.actual(&Ty::Vector(Kind::Plain, ROW_RANGE));
        let (other, others) = self.actual(&Ty::Vector(Kind::Plain, ROW_RANGE));
        for (i, logic) in bits.into_iter().enumerate() {
            self.steps.push(Step::Assign(s, i, logic));
        }
        for row in 0..count {
            let before = (0..ROW).map(|i| Logic::Bit(s, row * ROW + i));
            self.steps.push(Step::Unit {
                of,
                shape: Shape { width: ROW, low: 2 },
                k: (false, u32::try_from(row + 3).unwrap()),
                inputs: before.chain(others.iter().cloned()).collect(),
                outputs: (0..ROW).map(|i| Some((s, (row + 1) * ROW + i))).collect(),
            });
        }
        self.signals[s].ready.fill(true);
        let (label, unit) = (self.name("g"), &units[of].name);
        let last = count - 1;
        self.statements.push(format!(
            "{name}(-1) <= {first}; {label} : for i in {last} downto 0 generate
               u : entity work.{unit} generic map (k => i + 3, w => 3, lo => 2)
                 port map (a => {name}(i - 1), b => {other}, y => {name}(i)); end generate;"
        ));
    }

    /// Drives the bits of the outputs that nothing drives.
    fn finish(&mut self, ports: usize) {
        for s in 0..ports {
            for i in 0..self.signals[s].ready.len() {
                if !self.signals[s].ready[i] {
                    let (text, logic) = self.logic();
                    let signal = &self.signals[s];
                    let (name, kind) = signal.ty.bits(&signal.name).swap_remove(i);
                    let text = if kind == Kind::Bits {
                        format!("to_bit({text})")
                    } else {
                        text
                    };
                    self.statements.push(format!("{name} <= {text};"));
                    self.steps.push(Step::Assign(s, i, logic));
                    self.signals[s].ready[i] = true;
                }
            }
        }
    }
}

/// Inputs and outputs of random types, in any order. Those of a top are plain vectors.
fn random_ports(maker: &mut Maker<'_>, inputs: usize, outputs: usize, is_top: bool) -> Ports {
    let mut ports = Vec::new();
    for i in 0..inputs + outputs {
        let is_input = i < inputs;
        let len = maker.pick(5) + 1;
        let range = maker.range(len);
        let several = Range {
            len: maker.pick(2) + 2,
            ..range
        };
        let kind = [Kind::Plain, Kind::Unsigned, Kind::Signed, Kind::Bits][maker.pick(4)];
        let ty = match maker.pick(8) {
            _ if is_top => Ty::Vector(Kind::Plain, range),
            0 => Ty::Bit([Kind::Plain, Kind::Bits][maker.pick(2)]),
            1 => Ty::Rows(several),
            2 => Ty::Pair,
            3 => Ty::Pairs(several),
            _ => Ty::Vector(kind, range),
        };
        let has_default = is_input && !is_top && maker.one_in(3);
        let default = has_default.then(|| maker.bits(ty.len()));
        let name = if is_input { "i" } else { "o" };
        ports.push((format!("{name}{i}"), is_input, ty, default));
    }
    for i in 0..ports.len() {
        let with = maker.pick(ports.len());
        ports.swap(i, with);
    }
    ports
}

/// The function that gives a bit of the generic.
const BIT_OF: &str = "function bit_of(k, i : natural) return std_ulogic is
    begin if (k / 2 ** i) mod 2 = 1 then return '1'; end if; return '0'; end;";

/// A unit with its text. A unit of no other ones is a leaf.
fn unit(random: &mut Gen, name: &str, below: &[Unit], is_top: bool) -> (Unit, String) {
    let mut maker = Maker {
        random,
        signals: Vec::new(),
        steps: Vec::new(),
        statements: Vec::new(),
        names: 0,
    };
    let (inputs, outputs) = if is_top { (4, 3) } else { (2, 2) };
    let ports = random_ports(&mut maker, inputs, outputs, is_top);
    for (name, is_input, ty, _) in &ports {
        maker.signals.push(Signal {
            name: name.clone(),
            ty: ty.clone(),
            ready: vec![*is_input; ty.len()],
            is_input: *is_input,
        });
    }
    if !below.is_empty() {
        for _ in 0..maker.pick(3) + 3 {
            match maker.pick(6) {
                0 => maker.block(),
                1 => maker.chain(below),
                _ => maker.instance(below),
            }
        }
    }
    maker.finish(ports.len());
    let mut body = String::new();
    while !maker.statements.is_empty() {
        let i = maker.pick(maker.statements.len());
        let _ = writeln!(body, "  {}", maker.statements.swap_remove(i));
    }
    let mut signals = String::new();
    for signal in &maker.signals[ports.len()..] {
        let _ = writeln!(signals, "  signal {} : {};", signal.name, signal.ty.text());
    }
    let clause = Maker::clause(&ports);
    let text = format!(
        "{HEAD}entity {name} is generic (k : natural := 5); port ({clause}); end;
architecture rtl of {name} is {BIT_OF}
{signals}begin
{body}end;\n"
    );
    let unit = Unit {
        name: name.to_owned(),
        sized: None,
        ports,
        signals: maker.signals.len(),
        steps: maker.steps,
    };
    (unit, text)
}

/// An entity whose generics give the ranges of its ports.
fn sized(random: &mut Gen, name: &str) -> (Unit, String) {
    let falls = [0; 3].map(|_| random.below(2) == 0);
    let range = |is_down: bool| {
        if is_down {
            "w + lo - 1 downto lo"
        } else {
            "lo to lo + w - 1"
        }
    };
    let at = |is_down: bool, place: &str| {
        if is_down {
            format!("w + lo - 1 - ({place})")
        } else {
            format!("lo + ({place})")
        }
    };
    let [a, b, y] = falls;
    let text = format!(
        "{HEAD}entity {name} is generic (w : positive; lo : integer; k : natural := 0);
  port (a : in std_ulogic_vector({}); b : in std_ulogic_vector({}); y : out std_ulogic_vector({})); end;
architecture rtl of {name} is {BIT_OF} begin
  g : for i in 0 to w - 1 generate y({}) <= a({}) xor (b({}) and bit_of(k, 2)); end generate;
end;\n",
        range(a),
        range(b),
        range(y),
        at(y, "i"),
        at(a, "(i + k) mod w"),
        at(b, "i"),
    );
    let unit = Unit {
        name: name.to_owned(),
        sized: Some(falls),
        ports: Vec::new(),
        signals: 0,
        steps: Vec::new(),
    };
    (unit, text)
}

/// A design of leaves, units of them, and the top `top`, which is the last unit.
fn design(seed: u64) -> (Vec<Unit>, String) {
    let mut random = Gen { state: seed };
    let mut text = format!("{HEAD}{TYPES}\n");
    let mut units = Vec::new();
    let mut add = |(unit, own): (Unit, String), units: &mut Vec<Unit>| {
        text.push_str(&own);
        units.push(unit);
    };
    add(sized(&mut random, "sized0"), &mut units);
    add(sized(&mut random, "sized1"), &mut units);
    for i in 0..3 {
        add(
            unit(&mut random, &format!("leaf{i}"), &[], false),
            &mut units,
        );
    }
    for i in 0..2 {
        let made = unit(&mut random, &format!("mid{i}"), &units, false);
        add(made, &mut units);
    }
    let made = unit(&mut random, "top", &units, true);
    add(made, &mut units);
    (units, text)
}

fn check(seed: u64) {
    let (units, text) = design(seed);
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let found = word(&[source], "work", "top", Options::default())
        .unwrap_or_else(|e| panic!("seed {seed}\n{text}\n{e:#?}"));
    let mut machine = Machine::new(&found.ir);
    let widths: Vec<u32> = machine.inputs().iter().map(|i| i.1).collect();
    for round in 0..16 {
        let inputs = pattern(round, &widths);
        // The left element is the most significant bit.
        let texts: Vec<String> = inputs.iter().map(to_text).collect();
        let bits: Vec<bool> = texts.concat().chars().map(|c| c == '1').collect();
        let want = run(&units, units.len() - 1, Shape::default(), 5, &bits);
        let want: String = want.iter().map(|b| if *b { '1' } else { '0' }).collect();
        let got = machine.run(&inputs);
        let got: String = got.iter().map(to_text).collect();
        assert_eq!(
            got,
            want,
            "seed {seed}, inputs {texts:?}\n{text}\n{}",
            print(&found.ir)
        );
    }
}

#[test]
fn a_generated_hierarchy_has_the_outputs_of_its_model() {
    for seed in 0..150 {
        check(seed);
    }
}
