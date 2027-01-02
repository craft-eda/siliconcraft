//! Generated buses with several drivers against a model of them: a value is the list of its
//! elements from the left, each one of `0`, `1`, `X` and `Z`, and a bus has the resolved value of
//! what its drivers give (IEEE 1076-2008, 16.7).

#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "test code")]

use std::fmt::Write as _;

use craft_downto::{Options, Source, word};

use crate::generated::Gen;
use crate::instances::pattern;
use crate::machine::{Machine, to_text};
use crate::word::print;

/// The entities that drive: one driver, one through two levels, two on one port, and one with an
/// enable of its own for the last element.
const UNITS: &str = "
entity drv is generic (w : positive); port (en : in std_logic;
  d : in std_logic_vector(w - 1 downto 0); y : out std_logic_vector(w - 1 downto 0)); end;
architecture rtl of drv is begin y <= d when en else (others => 'Z'); end;
library ieee; use ieee.std_logic_1164.all;
entity mid is generic (w : positive); port (en : in std_logic;
  d : in std_logic_vector(0 to w - 1); y : out std_logic_vector(0 to w - 1)); end;
architecture rtl of mid is begin u : entity work.drv generic map (w) port map (en, d, y); end;
library ieee; use ieee.std_logic_1164.all;
entity two is generic (w : positive); port (en, f : in std_logic;
  c, d : in std_logic_vector(w downto 1); y : out std_logic_vector(w downto 1)); end;
architecture rtl of two is begin
  process (all) begin y <= (others => 'Z'); if en then y <= c; end if; end process;
  u : entity work.mid generic map (w) port map (f, d, y);
end;
library ieee; use ieee.std_logic_1164.all;
package p is
  type pair is record f : std_logic_vector(0 to 1); g : std_logic; h : std_logic_vector(3 downto 1); end record;
end;
library ieee; use ieee.std_logic_1164.all;";

/// How many controls and how many bits of data the top has.
const CONTROLS: u64 = 6;
const DATA: usize = 16;

/// The value of two drivers.
fn resolved(a: char, b: char) -> char {
    match (a, b) {
        ('Z', x) | (x, 'Z') => x,
        _ if a == b => a,
        _ => 'X',
    }
}

fn inverted(a: char) -> char {
    match a {
        '0' => '1',
        '1' => '0',
        _ => 'X',
    }
}

fn both(a: char, b: char) -> char {
    match (a, b) {
        ('0', _) | (_, '0') => '0',
        ('1', '1') => '1',
        _ => 'X',
    }
}

fn differs(a: char, b: char) -> char {
    match (a, b) {
        ('0' | '1', '0' | '1') => char::from(b'0' + u8::from(a != b)),
        _ => 'X',
    }
}

/// When a driver is on, of the controls.
#[derive(Clone, Debug)]
enum Enable {
    Always,
    Never,
    Bit(usize),
    /// The first two controls have this number.
    Is(usize),
    And(Box<Enable>, Box<Enable>),
}

impl Enable {
    fn value(&self, c: &[char]) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Bit(i) => c[*i] == '1',
            Self::Is(n) => usize::from(c[0] == '1') * 2 + usize::from(c[1] == '1') == *n,
            Self::And(a, b) => a.value(c) && b.value(c),
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Always => "'1'".to_owned(),
            Self::Never => "never".to_owned(),
            Self::Bit(i) => format!("c({i})"),
            Self::Is(n) => {
                let not = |bit: usize| if n >> bit & 1 == 1 { "" } else { "not " };
                format!("({}c(0) and {}c(1))", not(1), not(0))
            }
            Self::And(a, b) => format!("({} and {})", a.text(), b.text()),
        }
    }
}

/// What a driver gives while it is on.
#[derive(Clone, Debug)]
enum Data {
    /// The data from this bit on.
    Slice(usize),
    Not(usize),
    Xor(usize, usize),
    Literal(String),
    /// A slice and the elements of a part of this bus from this place of the part on.
    Bus(usize, usize, Leaf, usize),
}

impl Data {
    fn values(&self, d: &[char], buses: &[Vec<char>], len: usize) -> Vec<char> {
        let of = |i: usize| match self {
            Self::Slice(a) => d[a + i],
            Self::Not(a) => inverted(d[a + i]),
            Self::Xor(a, b) => differs(d[a + i], d[b + i]),
            Self::Literal(text) => text.chars().nth(i).unwrap(),
            Self::Bus(a, bus, leaf, from) => both(d[a + i], buses[*bus][leaf.first + from + i]),
        };
        (0..len).map(of).collect()
    }

    /// The part of it from `from` on.
    fn part(&self, from: usize, len: usize) -> Self {
        match self {
            Self::Slice(a) => Self::Slice(a + from),
            Self::Not(a) => Self::Not(a + from),
            Self::Xor(a, b) => Self::Xor(a + from, b + from),
            Self::Literal(text) => Self::Literal(text[from..from + len].to_owned()),
            Self::Bus(a, bus, leaf, at) => Self::Bus(a + from, *bus, leaf.clone(), at + from),
        }
    }

    /// An expression of a vector, or of one element.
    fn text(&self, len: usize, is_element: bool) -> String {
        let of = |a: usize| {
            if is_element {
                format!("d({a})")
            } else {
                format!("d({a} to {})", a + len - 1)
            }
        };
        let quote = if is_element { '\'' } else { '"' };
        match self {
            Self::Slice(a) => of(*a),
            Self::Not(a) => format!("(not {})", of(*a)),
            Self::Xor(a, b) => format!("({} xor {})", of(*a), of(*b)),
            Self::Literal(text) => format!("{quote}{text}{quote}"),
            Self::Bus(a, _, leaf, from) => {
                let bus = if is_element {
                    leaf.element(*from)
                } else {
                    leaf.part(*from, len)
                };
                format!("({} and {bus})", of(*a))
            }
        }
    }
}

/// A part of a bus that is a vector or one element.
#[derive(Clone, Debug)]
struct Leaf {
    name: String,
    /// The index of the element on the left and whether the indexes fall; `None` for an element.
    range: Option<(usize, bool)>,
    /// The place of its first element in the bus.
    first: usize,
    len: usize,
}

impl Leaf {
    /// The name of `len` elements from the place `from` of the leaf.
    fn part(&self, from: usize, len: usize) -> String {
        let Some((left, falls)) = self.range else {
            return self.name.clone();
        };
        if len == self.len {
            return self.name.clone();
        }
        let at = |place: usize| if falls { left - place } else { left + place };
        let direction = if falls { "downto" } else { "to" };
        let (first, last) = (at(from), at(from + len - 1));
        format!("{}({first} {direction} {last})", self.name)
    }

    fn element(&self, place: usize) -> String {
        match self.range {
            None => self.name.clone(),
            Some((left, true)) => format!("{}({})", self.name, left - place),
            Some((left, false)) => format!("{}({})", self.name, left + place),
        }
    }
}

/// The elements from `first` on of a bus while `enable` holds.
#[derive(Clone, Debug)]
struct Driver {
    first: usize,
    len: usize,
    enable: Enable,
    data: Data,
}

struct Bus {
    leaves: Vec<Leaf>,
    drivers: Vec<Driver>,
}

impl Bus {
    fn len(&self) -> usize {
        self.leaves.iter().map(|l| l.len).sum()
    }
}

/// A design and its model.
struct Design {
    text: String,
    buses: Vec<Bus>,
    /// The bus of each output and whether the output is its complement.
    outputs: Vec<(String, usize, bool)>,
}

impl Design {
    /// The outputs for these inputs.
    fn outputs(&self, c: &[char], d: &[char]) -> Vec<String> {
        let mut buses: Vec<Vec<char>> = Vec::new();
        for bus in &self.buses {
            let mut value = vec!['Z'; bus.len()];
            for driver in bus.drivers.iter().filter(|x| x.enable.value(c)) {
                let data = driver.data.values(d, &buses, driver.len);
                for (to, from) in value[driver.first..].iter_mut().zip(data) {
                    *to = resolved(*to, from);
                }
            }
            buses.push(value);
        }
        let of = |(_, bus, is_not): &(String, usize, bool)| {
            let all = buses[*bus].iter();
            all.map(|v| if *is_not { inverted(*v) } else { *v })
                .collect()
        };
        self.outputs.iter().map(of).collect()
    }
}

struct Maker {
    random: Gen,
    buses: Vec<Bus>,
    declarations: String,
    statements: Vec<String>,
    /// How many labels and signals there are.
    names: usize,
}

impl Maker {
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.random.below(u64::try_from(n).unwrap())).unwrap()
    }

    fn name(&mut self, prefix: &str) -> String {
        self.names += 1;
        format!("{prefix}{}", self.names)
    }

    /// The literal that is off, or an aggregate of it.
    fn off(&mut self, len: usize, is_element: bool) -> String {
        match self.below(2) {
            _ if is_element => "'Z'".to_owned(),
            0 => format!("\"{}\"", "Z".repeat(len)),
            _ => "(others => 'Z')".to_owned(),
        }
    }

    fn bus(&mut self, at: usize) {
        let name = format!("b{at}");
        let leaf = |name: String, range, first, len| Leaf {
            name,
            range,
            first,
            len,
        };
        let is_equal = self.below(6) == 0;
        // A signal of this kind has guarded assignments only (11.6).
        let mut is_guarded = false;
        let leaves = match self.below(6) {
            0 => {
                let _ = writeln!(self.declarations, "  signal {name} : work.p.pair;");
                vec![
                    leaf(format!("{name}.f"), Some((0, false)), 0, 2),
                    leaf(format!("{name}.g"), None, 2, 1),
                    leaf(format!("{name}.h"), Some((3, true)), 3, 3),
                ]
            }
            1 => {
                let _ = writeln!(self.declarations, "  signal {name} : std_logic;");
                vec![leaf(name, None, 0, 1)]
            }
            _ => {
                let (len, low) = (1 + self.below(6), self.below(4));
                let falls = self.below(2) == 0;
                let (left, direction, right) = if falls {
                    (low + len - 1, "downto", low)
                } else {
                    (low, "to", low + len - 1)
                };
                is_guarded = !is_equal && self.below(4) == 0;
                let kind = if is_guarded { " bus" } else { "" };
                let _ = writeln!(
                    self.declarations,
                    "  signal {name} : std_logic_vector({left} {direction} {right}){kind};"
                );
                vec![leaf(name, Some((left, falls)), 0, len)]
            }
        };
        let len = leaves.iter().map(|l| l.len).sum();
        self.buses.push(Bus {
            leaves,
            drivers: Vec::new(),
        });
        // The same data for each element in every driver, enables that exclude each other, or
        // neither, so that the drivers conflict.
        let mode = self.below(3);
        let base = self.below(DATA - len + 1);
        let leaves = self.buses[at].leaves.clone();
        if is_equal {
            // Drivers that are always on. They are one value only when no op makes it.
            let data = match self.data(at, len) {
                data @ Data::Literal(_) => data,
                _ => Data::Slice(base),
            };
            for _ in 0..=self.below(3) {
                for leaf in &leaves {
                    let data = data.part(leaf.first, leaf.len);
                    self.assign(at, leaf, (0, leaf.len), &Enable::Always, &data, false);
                }
            }
            return;
        }
        for n in 0..=self.below(4) {
            self.driver(at, n, mode, base, is_guarded);
        }
        for leaf in &leaves {
            let is_driven = |i| {
                let mut all = self.buses[at].drivers.iter();
                all.any(|d| (d.first..d.first + d.len).contains(&i))
            };
            if !(leaf.first..leaf.first + leaf.len).all(is_driven) || self.below(4) == 0 {
                let off = self.off(leaf.len, leaf.range.is_none());
                let assign = format!("{} <= {off};", leaf.name);
                self.statements.push(if is_guarded {
                    format!("process (all) begin {assign} end process;")
                } else {
                    assign
                });
            }
        }
    }

    /// Any data for `len` elements of the bus `at`.
    fn data(&mut self, at: usize, len: usize) -> Data {
        let a = self.below(DATA - len + 1);
        match self.below(6) {
            0 => Data::Not(a),
            1 => Data::Xor(a, self.below(DATA - len + 1)),
            2 => {
                let literal = |m: &mut Self| ["0", "1"][m.below(2)];
                Data::Literal((0..len).map(|_| literal(self)).collect())
            }
            3 | 4 if at > 0 && len > 1 => {
                let bus = self.below(at);
                let leaf = self.below(self.buses[bus].leaves.len());
                let leaf = self.buses[bus].leaves[leaf].clone();
                if leaf.len < len || leaf.range.is_none() {
                    return Data::Slice(a);
                }
                let from = self.below(leaf.len - len + 1);
                Data::Bus(a, bus, leaf, from)
            }
            _ => Data::Slice(a),
        }
    }

    fn enable(&mut self, n: usize, mode: usize) -> Enable {
        let any = Enable::Bit(self.below(usize::try_from(CONTROLS).unwrap()));
        match self.below(12) {
            0 => Enable::Never,
            1 if mode == 1 => Enable::And(Box::new(Enable::Is(n)), Box::new(any)),
            _ if mode == 1 => Enable::Is(n),
            1 => Enable::And(Box::new(any), Box::new(Enable::Is(n))),
            _ => any,
        }
    }

    fn drives(&mut self, at: usize, first: usize, len: usize, enable: &Enable, data: &Data) {
        self.buses[at].drivers.push(Driver {
            first,
            len,
            enable: enable.clone(),
            data: data.clone(),
        });
    }

    /// `part` of the leaf gets the data while `enable` holds.
    fn assign(
        &mut self,
        at: usize,
        leaf: &Leaf,
        (from, len): (usize, usize),
        enable: &Enable,
        data: &Data,
        is_guarded: bool,
    ) {
        self.drives(at, leaf.first + from, len, enable, data);
        let is_element = leaf.range.is_none();
        let to = leaf.part(from, len);
        let value = data.text(len, is_element);
        let off = self.off(len, is_element);
        let en = enable.text();
        let form = match enable {
            Enable::Always => 0,
            _ if is_guarded => 6,
            _ => 1 + self.below(5),
        };
        let text = match form {
            0 => format!("{to} <= {value};"),
            1 => format!("{to} <= {value} when {en} else {off};"),
            2 => format!("{to} <= {off} when not {en} else {value};"),
            3 => format!(
                "process (all) begin {to} <= {off}; if {en} then {to} <= {value}; end if; end process;"
            ),
            4 => {
                // Through a signal of its own.
                let name = self.name("t");
                let ty = if is_element {
                    "std_logic".to_owned()
                } else {
                    format!("std_logic_vector(1 to {len})")
                };
                let _ = writeln!(self.declarations, "  signal {name} : {ty};");
                format!("{to} <= {name}; {name} <= {value} when {en} else {off};")
            }
            5 => {
                let label = self.name("k");
                let ty = if is_element {
                    "std_logic".to_owned()
                } else {
                    format!("std_logic_vector({len} downto 1)")
                };
                format!(
                    "{label} : block port (o : out {ty}); port map (o => {to});
                     begin o <= {value} when {en} else {off}; end block;"
                )
            }
            _ => {
                let label = self.name("k");
                format!("{label} : block ({en} = '1') begin {to} <= guarded {value}; end block;")
            }
        };
        self.statements.push(text);
    }

    /// A driver of all elements of a record, with the data from `base` on or any.
    fn record(&mut self, at: usize, enable: &Enable, base: Option<usize>) {
        let whole = self.buses[at].len();
        let data = Data::Slice(base.unwrap_or_else(|| self.below(DATA - whole + 1)));
        self.drives(at, 0, whole, enable, &data);
        let all = self.buses[at].leaves.clone();
        let of = |l: &Leaf| data.part(l.first, l.len).text(l.len, l.range.is_none());
        let values: Vec<String> = all.iter().map(of).collect();
        let off = |l: &Leaf| match l.range {
            None => "'Z'".to_owned(),
            Some(_) => format!("\"{}\"", "Z".repeat(l.len)),
        };
        let offs: Vec<String> = all.iter().map(off).collect();
        self.statements.push(format!(
            "b{at} <= ({}) when {} else ({});",
            values.join(", "),
            enable.text(),
            offs.join(", ")
        ));
    }

    /// Drivers of `len` elements of a leaf from a place on, with an enable for each element or
    /// one for the first elements and one for the others.
    fn parts(
        &mut self,
        at: usize,
        (leaf, from): (&Leaf, usize),
        (n, mode): (usize, usize),
        data: &Data,
        len: usize,
    ) {
        let first = leaf.first + from;
        if len == 1 || mode == 1 || self.below(2) == 0 {
            for i in 0..len {
                let enable = self.enable(n, mode);
                let data = data.part(i, 1);
                self.drives(at, first + i, 1, &enable, &data);
                self.statements.push(format!(
                    "{} <= {} when {} else 'Z';",
                    leaf.element(from + i),
                    data.text(1, true),
                    enable.text()
                ));
            }
            return;
        }
        let (to, enable) = (leaf.part(from, len), self.enable(n, mode));
        let cut = 1 + self.below(len - 1);
        let (high, low) = (data.part(0, cut), data.part(cut, len - cut));
        let other = self.enable(n, mode);
        self.drives(at, first, cut, &enable, &high);
        self.drives(at, first + cut, len - cut, &other, &low);
        let z = |n: usize| "Z".repeat(n);
        self.statements.push(format!(
            "process (all) variable v : std_logic_vector(1 to {len}); begin
               v := \"{}\"; if {} then v := {} & \"{}\"; end if;
               if {} then v({} to {len}) := {}; end if; {to} <= v; end process;",
            z(len),
            enable.text(),
            high.text(cut, false),
            z(len - cut),
            other.text(),
            cut + 1,
            low.text(len - cut, false)
        ));
    }

    /// One more driver of a part of the bus.
    fn driver(&mut self, at: usize, n: usize, mode: usize, base: usize, is_guarded: bool) {
        let enable = self.enable(n, mode);
        if self.buses[at].leaves.len() > 1 && self.below(2) == 0 {
            self.record(at, &enable, (mode == 0).then_some(base));
            return;
        }
        let i = self.below(self.buses[at].leaves.len());
        let leaf = self.buses[at].leaves[i].clone();
        let len = 1 + self.below(leaf.len);
        let from = self.below(leaf.len - len + 1);
        let first = leaf.first + from;
        let data = if mode == 0 {
            Data::Slice(base + first)
        } else {
            self.data(at, len)
        };
        if leaf.range.is_none() || is_guarded {
            self.assign(at, &leaf, (from, len), &enable, &data, is_guarded);
            return;
        }
        if self.below(3) == 0 {
            self.parts(at, (&leaf, from), (n, mode), &data, len);
            return;
        }
        let to = leaf.part(from, len);
        let (value, en) = (data.text(len, false), enable.text());
        let label = self.name("u");
        match self.below(7) {
            0 | 1 => {
                self.drives(at, first, len, &enable, &data);
                let unit = ["drv", "mid"][self.below(2)];
                self.statements.push(format!(
                    "{label} : entity work.{unit} generic map ({len}) port map ({en}, {value}, {to});"
                ));
            }
            2 if mode != 1 => {
                let other = self.enable(n, mode);
                let second = if mode == 0 {
                    data.clone()
                } else {
                    self.data(at, len)
                };
                self.drives(at, first, len, &enable, &data);
                self.drives(at, first, len, &other, &second);
                self.statements.push(format!(
                    "{label} : entity work.two generic map ({len}) port map ({en}, {}, {value}, {}, {to});",
                    other.text(),
                    second.text(len, false)
                ));
            }
            // The two ends of the port the other way round.
            3 if len > 1 => {
                let cut = 1 + self.below(len - 1);
                let data = Data::Slice(self.below(DATA - len + 1));
                let data = if mode == 0 {
                    Data::Slice(base + first)
                } else {
                    data
                };
                self.drives(at, first, len, &enable, &data);
                self.statements.push(format!(
                    "{label} : entity work.drv generic map ({len}) port map (en => {en},
                       d => {} & {}, y({} downto {cut}) => {}, y({} downto 0) => {});",
                    data.part(cut, len - cut).text(len - cut, false),
                    data.part(0, cut).text(cut, false),
                    len - 1,
                    leaf.part(from + cut, len - cut),
                    cut - 1,
                    leaf.part(from, cut)
                ));
            }
            _ => self.assign(at, &leaf, (from, len), &enable, &data, false),
        }
    }

    fn finish(mut self) -> Design {
        let mut outputs = Vec::new();
        let mut ports = String::new();
        for at in 0..self.buses.len() {
            let bus = &self.buses[at];
            let len = bus.len();
            let all: Vec<&str> = bus.leaves.iter().map(|l| &*l.name).collect();
            let all = all.join(" & ");
            let index = if len == 1 && bus.leaves[0].range.is_none() {
                "(1)"
            } else {
                ""
            };
            self.statements.push(format!("y{at}{index} <= {all};"));
            self.statements
                .push(format!("z{at}{index} <= not ({all});"));
            let _ = write!(
                ports,
                "; y{at} : out std_logic_vector({len} downto 1);
                 z{at} : out std_logic_vector(1 to {len})"
            );
            outputs.push((format!("y{at}"), at, false));
            outputs.push((format!("z{at}"), at, true));
        }
        for i in (1..self.statements.len()).rev() {
            let other = self.below(i + 1);
            self.statements.swap(i, other);
        }
        let text = format!(
            "library ieee; use ieee.std_logic_1164.all;{UNITS}
entity top is port (c : in std_logic_vector(0 to {}); d : in std_logic_vector(0 to {}){ports}); end;
architecture rtl of top is
  constant never : std_logic := '0';
{}begin
  {}
end;
",
            CONTROLS - 1,
            DATA - 1,
            self.declarations,
            self.statements.join("\n  ")
        );
        Design {
            text,
            buses: self.buses,
            outputs,
        }
    }
}

fn design(seed: u64) -> Design {
    let mut maker = Maker {
        random: Gen { state: seed },
        buses: Vec::new(),
        declarations: String::new(),
        statements: Vec::new(),
        names: 0,
    };
    for at in 0..=maker.below(4) {
        maker.bus(at);
    }
    maker.finish()
}

/// Checks the design of `seed` for 48 inputs.
fn check(seed: u64) {
    let design = design(seed);
    let text = &design.text;
    let source = Source {
        library: "work",
        path: "top.vhd",
        text,
    };
    let found = word(&[source], "work", "top", Options::default())
        .unwrap_or_else(|e| panic!("seed {seed}\n{text}\n{e:#?}"));
    // A bit of a port that is undefined can have either value on its other side.
    let mut machines = [false, true].map(|fill| Machine::with_fill(&found.ir, fill));
    for round in 0..48 {
        let inputs = pattern(round, &[u32::try_from(CONTROLS).unwrap(), 16]);
        let chars: Vec<Vec<char>> = (inputs.iter())
            .map(|bits| to_text(bits).chars().collect())
            .collect();
        for machine in &mut machines {
            machine.run(&inputs);
        }
        let want = design.outputs(&chars[0], &chars[1]);
        for ((name, ..), want) in design.outputs.iter().zip(want) {
            let [a, b] = machines.each_ref().map(|m| m.bits(name));
            let bit = |(a, b): (Option<bool>, Option<bool>)| match (a, b) {
                (Some(a), Some(b)) if a == b => char::from(b'0' + u8::from(a)),
                _ => '-',
            };
            let got: String = a.into_iter().zip(b).rev().map(bit).collect();
            assert_eq!(
                got,
                want.replace(['X', 'Z'], "-"),
                "seed {seed}, round {round}, {name}, inputs {inputs:?}\n{text}\n{}",
                print(&found.ir)
            );
        }
    }
}

#[test]
fn a_generated_bus_has_the_value_of_its_drivers() {
    for seed in 0..100 {
        check(seed);
    }
}
