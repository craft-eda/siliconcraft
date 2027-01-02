//! Generated drivers whose data comes through shifts, conversions, registers, latches and other
//! entities from values that can be `'Z'`, `'L'` or `'H'`, against a model of the tables of
//! `std_logic_1164` (IEEE 1076-2008, 16.7). The model also says which designs have no form.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "test code")]

use std::fmt::Write as _;

use craft_downto::{Failure, Options, Source, word};
use craft_word::Bits;

use crate::generated::Gen;
use crate::instances::pattern;
use crate::machine::{Machine, to_text};
use crate::word::{HEAD, print};

const UNITS: &str = "
entity drv is port (en : in std_logic; d : in std_logic_vector(3 downto 0);
  y : out std_logic_vector(3 downto 0)); end;
architecture rtl of drv is begin y <= d when en else \"ZZZZ\"; end;
library ieee; use ieee.std_logic_1164.all;
entity holds is port (k, en : in std_logic; d : in std_logic_vector(3 downto 0);
  y : out std_logic_vector(3 downto 0)); end;
architecture rtl of holds is begin
  process (k) begin if rising_edge(k) then if en then y <= d; end if; end if; end process; end;
library ieee; use ieee.std_logic_1164.all;
entity turns is port (n : in natural range 0 to 3; d : in std_logic_vector(3 downto 0);
  y : out std_logic_vector(3 downto 0)); end;
architecture rtl of turns is signal t : std_logic_vector(3 downto 0); begin t <= d; y <= t rol n; end;
library ieee; use ieee.std_logic_1164.all;
entity cleans is port (d : in std_logic_vector(3 downto 0);
  y : out std_logic_vector(3 downto 0)); end;
architecture rtl of cleans is begin y <= to_x01(d); end;
";

const OFF: u8 = 1;
const WEAK: u8 = 2;

/// The elements of a vector from the left: `0`, `1`, `X`, `Z`, `W`, `L` and `H`.
type Value = [char; 4];

/// The value of two drivers.
fn resolved(a: char, b: char) -> char {
    match (a, b) {
        ('Z', x) | (x, 'Z') => x,
        _ if a == b => a,
        ('L' | 'H' | 'W', 'L' | 'H' | 'W') => 'W',
        ('L' | 'H' | 'W', x) | (x, 'L' | 'H' | 'W') => x,
        _ => 'X',
    }
}

fn strong(a: char) -> char {
    match a {
        '0' | 'L' => '0',
        '1' | 'H' => '1',
        _ => 'X',
    }
}

#[derive(Clone, Copy, Debug)]
enum Shift {
    Left,
    Right,
    Arithmetic,
    RotateLeft,
    RotateRight,
}

impl Shift {
    const ALL: [Self; 5] = [
        Self::Left,
        Self::Right,
        Self::Arithmetic,
        Self::RotateLeft,
        Self::RotateRight,
    ];

    fn value(self, v: Value, n: usize) -> Value {
        std::array::from_fn(|i| match self {
            Self::Left => v.get(i + n).copied().unwrap_or('0'),
            Self::Right => i.checked_sub(n).map_or('0', |i| v[i]),
            Self::Arithmetic => i.checked_sub(n).map_or(v[0], |i| v[i]),
            Self::RotateLeft => v[(i + n) % 4],
            Self::RotateRight => v[(i + 4 - n) % 4],
        })
    }

    fn text(self, v: &str, n: &str) -> String {
        match self {
            Self::Left => format!("({v} sll {n})"),
            Self::Right => format!("({v} srl {n})"),
            Self::Arithmetic => format!("std_logic_vector(shift_right(signed({v}), {n}))"),
            Self::RotateLeft => format!("({v} rol {n})"),
            Self::RotateRight => format!("std_logic_vector(rotate_right(unsigned({v}), {n}))"),
        }
    }
}

/// The number of places of a shift.
#[derive(Clone, Copy, Debug)]
enum Count {
    Static(usize),
    /// Two controls or two bits of data.
    Dynamic(usize),
}

/// What a store does when it is open or its clock rises.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Store {
    Register,
    Latch,
    Entity,
}

/// A value of four elements; operands are entries before it.
#[derive(Clone, Debug)]
enum Node {
    Data(usize),
    Literal(String),
    /// Three-state, or weak: the operand while the control is 1, and else the literal.
    Else(usize, usize, String),
    Shift(Shift, usize, Count),
    /// By an entity.
    Turned(usize, usize),
    Strong(&'static str, usize),
    /// `to_x01z`.
    Off(usize),
    Cleaned(usize),
    Not(usize),
    And(usize, usize),
    Mux(usize, usize, usize),
    Swapped(usize),
    Stored(Store, usize, usize),
}

#[derive(Clone, Debug)]
enum Driver {
    Always(usize),
    When(usize, usize),
    Entity(usize, usize),
    /// With `to_x01` from the port to the bus.
    Converted(usize, usize),
}

struct Design {
    nodes: Vec<Node>,
    drivers: Vec<Driver>,
    text: String,
}

/// Whether a design has a form.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Verdict {
    Lowered,
    Refused,
    Either,
}

impl Design {
    /// What each node can be.
    fn traits(&self) -> Vec<u8> {
        let mut all: Vec<u8> = Vec::new();
        for node in &self.nodes {
            let of = |text: &str| match text.chars().next() {
                Some('Z') => OFF,
                Some('L' | 'H') => WEAK,
                _ => 0,
            };
            all.push(match node {
                Node::Data(_)
                | Node::Strong(..)
                | Node::Cleaned(_)
                | Node::Not(_)
                | Node::And(..) => 0,
                Node::Literal(text) => of(text),
                Node::Else(_, a, text) => all[*a] | of(text),
                Node::Shift(_, a, _) | Node::Turned(a, _) | Node::Swapped(a) => all[*a],
                Node::Off(a) => all[*a] & OFF,
                Node::Mux(_, a, b) => all[*a] | all[*b],
                Node::Stored(_, a, _) => all[*a] & WEAK,
            });
        }
        all
    }

    fn verdict(&self) -> Verdict {
        if self.drivers.len() == 1 {
            return Verdict::Lowered;
        }
        let traits = self.traits();
        let mut verdict = Verdict::Lowered;
        let mut all_on = true;
        for driver in &self.drivers {
            let (on, a) = match driver {
                Driver::Always(a) => (true, *a),
                Driver::When(_, a) | Driver::Entity(_, a) => (false, *a),
                Driver::Converted(..) => return Verdict::Refused,
            };
            if traits[a] & WEAK != 0 || !on && traits[a] & OFF != 0 {
                return Verdict::Refused;
            }
            all_on &= on;
            if on {
                verdict = if traits[a] & OFF != 0 && verdict != Verdict::Refused {
                    Verdict::Either
                } else {
                    Verdict::Refused
                };
            }
        }
        // Drivers that are all on can have one value.
        if all_on { Verdict::Either } else { verdict }
    }

    /// The value of each node. `old` has those of the stores, and gets the new ones.
    fn values(&self, c: &[char], d: &[char], rises: bool, old: &mut [Value]) -> Vec<Value> {
        let mut all: Vec<Value> = Vec::new();
        let number = |a: char, b: char| usize::from(a == '1') * 2 + usize::from(b == '1');
        let places = |count: Count| match count {
            Count::Static(n) => n,
            Count::Dynamic(0) => number(c[0], c[1]),
            Count::Dynamic(_) => number(d[0], d[1]),
        };
        for (i, node) in self.nodes.iter().enumerate() {
            let literal = |text: &str| -> Value {
                let mut all = text.chars();
                std::array::from_fn(|_| all.next().unwrap())
            };
            all.push(match node {
                Node::Data(a) => std::array::from_fn(|i| d[a + i]),
                Node::Literal(text) => literal(text),
                Node::Else(en, a, text) => {
                    if c[*en] == '1' {
                        all[*a]
                    } else {
                        literal(text)
                    }
                }
                Node::Shift(shift, a, count) => shift.value(all[*a], places(*count)),
                Node::Turned(a, count) => {
                    Shift::RotateLeft.value(all[*a], places(Count::Dynamic(*count)))
                }
                // The functions of a whole vector give one value for all of it.
                Node::Strong("to_x01" | "to_ux01", a) | Node::Cleaned(a) => all[*a].map(strong),
                Node::Strong(_, a) => {
                    let value = all[*a].map(strong);
                    if value.contains(&'X') {
                        ['X'; 4]
                    } else {
                        value
                    }
                }
                Node::Off(a) => all[*a].map(|v| if v == 'Z' { v } else { strong(v) }),
                Node::Not(a) => all[*a].map(|v| match strong(v) {
                    '0' => '1',
                    '1' => '0',
                    v => v,
                }),
                Node::And(a, b) => {
                    std::array::from_fn(|i| match (strong(all[*a][i]), strong(d[b + i])) {
                        ('0', _) | (_, '0') => '0',
                        ('1', '1') => '1',
                        _ => 'X',
                    })
                }
                Node::Mux(by, a, b) => all[if d[*by] == '1' { *a } else { *b }],
                Node::Swapped(a) => Shift::RotateLeft.value(all[*a], 2),
                // The registers have a value from before the clock rises, and a latch follows.
                Node::Stored(Store::Latch, a, en) if c[*en] == '1' => {
                    old[i] = all[*a];
                    old[i]
                }
                Node::Stored(..) => old[i],
            });
        }
        if rises {
            for (i, node) in self.nodes.iter().enumerate() {
                if let Node::Stored(Store::Register | Store::Entity, a, en) = node
                    && c[*en] == '1'
                {
                    old[i] = all[*a];
                }
            }
            return self.values(c, d, false, old);
        }
        all
    }

    fn output(&self, c: &[char], values: &[Value]) -> Value {
        let mut bus = ['Z'; 4];
        for driver in &self.drivers {
            let value = match driver {
                Driver::Always(a) => values[*a],
                Driver::When(en, a) | Driver::Entity(en, a) if c[*en] == '1' => values[*a],
                Driver::Converted(en, a) if c[*en] == '1' => values[*a].map(strong),
                Driver::Converted(..) => ['X'; 4],
                Driver::When(..) | Driver::Entity(..) => ['Z'; 4],
            };
            bus = std::array::from_fn(|i| resolved(bus[i], value[i]));
        }
        bus
    }

    /// The steps of the inputs with the value of the bus in each.
    fn steps(&self, count: u64) -> Vec<([Bits; 3], String)> {
        let mut old = vec![['X'; 4]; self.nodes.len()];
        let mut all = Vec::new();
        for round in 0..count {
            let [c, d] = <[Bits; 2]>::try_from(pattern(round, &[6, 16])).unwrap();
            let chars = |bits: &Bits| to_text(bits).chars().collect::<Vec<char>>();
            let (cs, ds) = (chars(&c), chars(&d));
            for clock in [false, true] {
                let values = self.values(&cs, &ds, clock, &mut old);
                let bus = self.output(&cs, &values).iter().collect();
                let clock = Bits::from_words(1, &[u32::from(clock)]).unwrap();
                all.push(([clock, c.clone(), d.clone()], bus));
            }
        }
        all
    }
}

struct Maker {
    random: Gen,
    nodes: Vec<Node>,
    /// The expression of each node.
    texts: Vec<String>,
    declarations: String,
    statements: Vec<String>,
    signals: usize,
}

impl Maker {
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.random.below(u64::try_from(n).unwrap())).unwrap()
    }

    fn signal(&mut self) -> String {
        let name = format!("s{}", self.signals);
        self.signals += 1;
        let _ = writeln!(
            self.declarations,
            "  signal {name} : std_logic_vector(3 downto 0);"
        );
        name
    }

    /// A signal with the value of a node.
    fn named(&mut self, a: usize) -> String {
        let (name, text) = (self.signal(), self.texts[a].clone());
        self.statements.push(format!("{name} <= {text};"));
        name
    }

    /// The expression of a node or a signal with it.
    fn text(&mut self, a: usize) -> String {
        if self.below(2) == 0 {
            self.named(a)
        } else {
            self.texts[a].clone()
        }
    }

    fn add(&mut self, node: Node) -> usize {
        let text = match &node {
            Node::Data(a) => format!("d({a} to {})", a + 3),
            Node::Literal(text) => format!("std_logic_vector'(\"{text}\")"),
            Node::Else(en, a, text) => {
                let (name, a) = (self.signal(), self.text(*a));
                self.statements
                    .push(format!("{name} <= {a} when c({en}) else \"{text}\";"));
                name
            }
            Node::Shift(shift, a, count) => {
                let a = self.text(*a);
                shift.text(
                    &a,
                    &match count {
                        Count::Static(n) => n.to_string(),
                        Count::Dynamic(n) => format!("n{n}"),
                    },
                )
            }
            Node::Turned(a, count) => {
                let (name, a) = (self.signal(), self.named(*a));
                self.statements.push(format!(
                    "u{name} : entity work.turns port map (n{count}, {a}, {name});"
                ));
                name
            }
            Node::Cleaned(a) => {
                let (name, a) = (self.signal(), self.named(*a));
                self.statements.push(format!(
                    "u{name} : entity work.cleans port map ({a}, {name});"
                ));
                name
            }
            Node::Strong(name, a) => {
                let a = self.text(*a);
                match *name {
                    "to_01" => format!("std_logic_vector(to_01(unsigned({a})))"),
                    "to_bitvector" => format!("to_stdlogicvector(to_bitvector({a}))"),
                    "to_integer" => {
                        format!("std_logic_vector(to_unsigned(to_integer(unsigned({a})), 4))")
                    }
                    name => format!("{name}({a})"),
                }
            }
            Node::Off(a) => format!("to_x01z({})", self.text(*a)),
            Node::Not(a) => format!("(not {})", self.text(*a)),
            Node::And(a, b) => format!("({} and d({b} to {}))", self.text(*a), b + 3),
            Node::Mux(by, a, b) => {
                let (name, a, b) = (self.signal(), self.text(*a), self.text(*b));
                let other = self.below(2) == 0;
                self.statements.push(if other {
                    format!("with d({by}) select {name} <= {a} when '1', {b} when others;")
                } else {
                    format!("{name} <= {a} when d({by}) else {b};")
                });
                name
            }
            Node::Swapped(a) => {
                let a = self.named(*a);
                format!("({a}(1 downto 0) & {a}(3 downto 2))")
            }
            Node::Stored(store, a, en) => {
                let (name, a) = (self.signal(), self.named(*a));
                self.statements.push(match store {
                    Store::Register => format!(
                        "process (k) begin if rising_edge(k) then if c({en}) then
                           {name} <= {a}; end if; end if; end process;"
                    ),
                    Store::Latch => format!(
                        "process (all) begin if c({en}) then {name} <= {a}; end if; end process;"
                    ),
                    Store::Entity => {
                        format!("u{name} : entity work.holds port map (k, c({en}), {a}, {name});")
                    }
                });
                name
            }
        };
        self.nodes.push(node);
        self.texts.push(text);
        self.nodes.len() - 1
    }

    /// A value with up to `depth` operations.
    fn value(&mut self, depth: usize, traits: u8) -> usize {
        if depth == 0 {
            let a = self.below(13);
            let node = match self.below(6) {
                0 if traits & WEAK != 0 => Node::Literal(self.literal("LH")),
                1 => Node::Literal(self.literal("01")),
                _ => Node::Data(a),
            };
            return self.add(node);
        }
        if traits & WEAK != 0 && self.below(5) == 0 {
            let (en, a) = (self.below(6), self.value(depth - 1, traits));
            let text = self.literal("LH");
            return self.add(Node::Else(en, a, text));
        }
        if traits & OFF != 0 && self.below(4) == 0 {
            let (en, a) = (self.below(6), self.value(depth - 1, traits));
            return self.add(Node::Else(en, a, "ZZZZ".to_owned()));
        }
        let form = self.below(12);
        // The machine stores no undefined value.
        let inner = if form == 0 { traits & WEAK } else { traits };
        let inner = if form == 0 && depth > 1 { 0 } else { inner };
        let a = self.value(depth - 1, inner);
        let node = match form {
            0 => {
                let of = [Store::Register, Store::Latch, Store::Entity];
                let (store, en) = (of[self.below(3)], self.below(6));
                let text = self.literal("LH");
                let a = if traits & WEAK != 0 && self.below(2) == 0 {
                    self.add(Node::Else(en, a, text))
                } else {
                    a
                };
                Node::Stored(store, a, self.below(6))
            }
            1..=3 => {
                let shift = Shift::ALL[self.below(5)];
                let count = match self.below(3) {
                    0 => Count::Static(self.below(4)),
                    n => Count::Dynamic(n - 1),
                };
                Node::Shift(shift, a, count)
            }
            4 => Node::Turned(a, self.below(2)),
            5 | 6 => {
                let all = ["to_x01", "to_ux01", "to_01", "to_bitvector", "to_integer"];
                Node::Strong(all[self.below(5)], a)
            }
            7 => Node::Off(a),
            8 => Node::Cleaned(a),
            9 if self.below(2) == 0 => Node::Not(a),
            9 => Node::And(a, self.below(13)),
            10 => Node::Swapped(a),
            _ => {
                let b = self.value(depth - 1, traits);
                Node::Mux(self.below(16), a, b)
            }
        };
        self.add(node)
    }

    fn literal(&mut self, of: &str) -> String {
        (0..4)
            .map(|_| of.chars().nth(self.below(2)).unwrap())
            .collect()
    }

    fn driver(&mut self, traits: u8) -> Driver {
        let depth = self.below(4);
        let (a, en) = (self.value(depth, traits), self.below(6));
        let text = self.text(a);
        let label = format!("v{}", self.statements.len());
        let (statement, driver) = match self.below(12) {
            0 => (format!("b <= {text};"), Driver::Always(a)),
            1 => {
                let text = self.named(a);
                let map = format!("(c({en}), {text}, to_x01(y) => b)");
                (
                    format!("{label} : entity work.drv port map {map};"),
                    Driver::Converted(en, a),
                )
            }
            2..=4 => {
                let text = self.named(a);
                let map = format!("(c({en}), {text}, b)");
                (
                    format!("{label} : entity work.drv port map {map};"),
                    Driver::Entity(en, a),
                )
            }
            _ => (
                format!("b <= {text} when c({en}) else \"ZZZZ\";"),
                Driver::When(en, a),
            ),
        };
        self.statements.push(statement);
        driver
    }
}

fn design(seed: u64) -> Design {
    let mut maker = Maker {
        random: Gen { state: seed },
        nodes: Vec::new(),
        texts: Vec::new(),
        declarations: String::new(),
        statements: Vec::new(),
        signals: 0,
    };
    let traits = [0, OFF, WEAK, OFF | WEAK][maker.below(4)];
    let count = 1 + maker.below(3);
    let drivers: Vec<Driver> = (0..count).map(|_| maker.driver(traits)).collect();
    let text = format!(
        "{HEAD}{UNITS}{HEAD}
entity top is port (k : in std_logic; c : in std_logic_vector(0 to 5);
  d : in std_logic_vector(0 to 15); y : out std_logic_vector(3 downto 0);
  z : out std_logic_vector(3 downto 0)); end;
architecture rtl of top is
  signal b : std_logic_vector(3 downto 0);
  signal n0, n1 : natural range 0 to 3;
{}begin
  n0 <= to_integer(unsigned(c(0 to 1))); n1 <= to_integer(unsigned(d(0 to 1)));
  y <= b; z <= not b;
  {}
end;
",
        maker.declarations,
        maker.statements.join("\n  ")
    );
    Design {
        nodes: maker.nodes,
        drivers,
        text,
    }
}

/// Checks the design of `seed` for 32 inputs, each before and after the clock rises, and says
/// whether it has a form.
fn check(seed: u64) -> bool {
    let design = design(seed);
    let text = &design.text;
    let source = Source {
        library: "work",
        path: "top.vhd",
        text,
    };
    let verdict = design.verdict();
    let found = match word(&[source], "work", "top", Options::default()).map_err(|e| e.failure) {
        Ok(found) => found,
        Err(Failure::Unsupported(all)) => {
            let whys = [
                "one is always on",
                "the data of this one can be 'Z'",
                "no single enable",
                "can be 'L' or 'H'",
            ];
            let is_known = |why: &String| whys.iter().any(|known| why.contains(known));
            assert!(
                verdict != Verdict::Lowered && all.iter().all(|u| is_known(&u.construct)),
                "seed {seed}\n{text}\n{all:#?}"
            );
            return false;
        }
        Err(e) => panic!("seed {seed}\n{text}\n{e:#?}"),
    };
    assert!(
        verdict != Verdict::Refused,
        "seed {seed} has no form\n{text}\n{}",
        print(&found.ir)
    );
    let mut machines = [false, true].map(|fill| Machine::with_fill(&found.ir, fill));
    for (at, (inputs, want)) in design.steps(32).into_iter().enumerate() {
        for machine in &mut machines {
            machine.run(&inputs);
            for (name, is_not) in [("y", false), ("z", true)] {
                let got = machine.bits(name).into_iter().rev();
                for (got, want) in got.zip(want.chars()) {
                    let bit = match strong(want) {
                        'X' => continue,
                        bit => (bit == '1') != is_not,
                    };
                    assert_eq!(
                        got,
                        Some(bit),
                        "seed {seed}, step {at}, {name}, want {want} of {inputs:?}\n{text}\n{}",
                        print(&found.ir)
                    );
                }
            }
        }
    }
    true
}

#[test]
fn a_generated_driver_has_the_strength_of_its_data() {
    let lowered = (0..100).filter(|seed| check(*seed)).count();
    // Both verdicts occur.
    assert!((30..90).contains(&lowered), "{lowered}");
}
