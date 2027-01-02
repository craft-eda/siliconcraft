//! Generated processes with clocks, resets, enables, latches, memories and variables: the Word IR
//! of them, run step by step, against an execution of the same statements.
//!
//! The execution is a function with the delta cycles of a step written out, whose result for the
//! same inputs `downto` computes as a constant. So it shares neither the word stage nor the
//! lowering with the other side.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_downto::{Failure, Options, Source, word};
use craft_word::WordIr;
use std::fmt::Write as _;

use crate::generated::Gen;
use crate::machine::Machine;

const HEAD: &str = "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;\n";

const TYPES: &str = "
    subtype word is unsigned(3 downto 0);
    subtype back is std_ulogic_vector(0 to 4);
    subtype row is std_ulogic_vector(2 downto 0);
    type rows is array (natural range <>) of row;
    type banks is array (1 downto 0) of rows(2 to 5);
    type item is record flag : std_ulogic; num : natural range 0 to 7; bits : back; end record;
    type items is array (4 downto 2) of item;
    type file_of is record top : word; mem : rows(3 downto 0); end record;
    function bits_of(x : rows) return std_ulogic_vector is
      variable y : std_ulogic_vector(3 * x'length - 1 downto 0); variable n : natural := 0;
    begin for i in x'range loop y(n + 2 downto n) := x(i); n := n + 3; end loop; return y; end;
    function bits_of(x : items) return std_ulogic_vector is
      variable y : std_ulogic_vector(26 downto 0); variable n : natural := 0;
    begin for i in x'range loop
      y(n + 8 downto n) := x(i).flag & std_ulogic_vector(to_unsigned(x(i).num, 3)) & x(i).bits;
      n := n + 9; end loop; return y; end;
";

/// A signal or variable: its name, its type and the constant that asynchronous branches set.
struct Object {
    name: &'static str,
    ty: &'static str,
    zero: &'static str,
    reset: &'static str,
}

const fn object(
    name: &'static str,
    ty: &'static str,
    zero: &'static str,
    reset: &'static str,
) -> Object {
    Object {
        name,
        ty,
        zero,
        reset,
    }
}

const ROWS: &str = "(others => \"000\")";
const ITEMS: &str = "(others => ('0', 0, \"00000\"))";

const SIGNALS: [Object; 8] = [
    object("n", "word", "\"0000\"", "\"1010\""),
    object("v", "back", "\"00000\"", "\"10011\""),
    object("f", "std_ulogic", "'0'", "'1'"),
    object("i", "natural range 0 to 7", "0", "5"),
    object(
        "g",
        "banks",
        "(others => (others => \"000\"))",
        "(others => (others => \"110\"))",
    ),
    object("t", "items", ITEMS, "(others => ('1', 2, \"00110\"))"),
    object(
        "m",
        "file_of",
        "(\"0000\", (others => \"000\"))",
        "(\"0011\", (others => \"100\"))",
    ),
    object("h", "back", "\"00000\"", "\"00000\""),
];

/// The variables of a process, each also in the other one under its own name.
const VARIABLES: [Object; 4] = [
    object("w", "word", "\"0000\"", "\"0101\""),
    object("k", "natural range 0 to 7", "0", "3"),
    object("y", "rows(0 to 3)", ROWS, "(others => \"011\")"),
    object("z", "items", ITEMS, "(others => ('0', 1, \"10000\"))"),
];

/// The value of all the signals.
const ALL: &str = "std_ulogic_vector(n) & v & f & std_ulogic_vector(to_unsigned(i, 3))
    & bits_of(g(0)) & bits_of(g(1)) & bits_of(t) & std_ulogic_vector(m.top) & bits_of(m.mem) & h";
const WIDTH: usize = 4 + 5 + 1 + 3 + 12 + 12 + 27 + 4 + 12 + 5;

/// A process in the making. `{` and `}` in a statement are around the target of a signal, whose
/// name in the execution is another one, and `~` is its assignment.
struct Process<'a> {
    gen_: &'a mut Gen,
    /// The number of the process: it says which signals it drives.
    id: usize,
}

impl Process<'_> {
    fn bit(&mut self) -> String {
        match self.gen_.below(9) {
            0 => "x".to_owned(),
            1 => "f".to_owned(),
            2 => format!("n({})", self.small(4)),
            3 => format!("v({})", self.small(5)),
            4 => format!("t({} + 2).flag", self.small(3)),
            5 => format!("b({})", self.small(4)),
            6 => format!("w({})", self.small(4)),
            7 => format!(
                "g({})({} + 2)({})",
                self.gen_.below(2),
                self.small(4),
                self.small(3)
            ),
            _ => self.gen_.one(&["'0'", "'1'"]),
        }
    }

    /// A natural number below `end`.
    fn small(&mut self, end: u64) -> String {
        match self.gen_.below(7) {
            0 => format!("(a mod {end})"),
            1 => format!("(i mod {end})"),
            2 => format!("(k mod {end})"),
            3 => format!("(to_integer(unsigned(b)) mod {end})"),
            4 => format!("((a + k) mod {end})"),
            _ => self.gen_.below(end).to_string(),
        }
    }

    fn number(&mut self) -> String {
        match self.gen_.below(7) {
            0 => "n".to_owned(),
            1 => "w".to_owned(),
            2 => "unsigned(b)".to_owned(),
            3 => "m.top".to_owned(),
            4 => "(n + unsigned(b))".to_owned(),
            5 => format!("(w - to_unsigned({}, 4))", self.small(8)),
            _ => format!("(w xor (\"0\" & unsigned'(unsigned({}))))", self.three()),
        }
    }

    fn three(&mut self) -> String {
        match self.gen_.below(8) {
            0 => "b(2 downto 0)".to_owned(),
            1 => format!("y({})", self.small(4)),
            2 => format!("g({})({} + 2)", self.gen_.below(2), self.small(4)),
            3 => format!("m.mem({})", self.small(4)),
            4 => "v(1 to 3)".to_owned(),
            5 => format!("std_ulogic_vector(to_unsigned({}, 3))", self.small(8)),
            6 => format!("z({} + 2).bits(2 to 4)", self.small(3)),
            _ => format!("row'({}, {}, {})", self.bit(), self.bit(), self.bit()),
        }
    }

    fn five(&mut self) -> String {
        match self.gen_.below(5) {
            0 => "v".to_owned(),
            1 => format!("t({} + 2).bits", self.small(3)),
            2 => format!("z({} + 2).bits", self.small(3)),
            3 => format!("({} & b)", self.bit()),
            _ => format!("back'({} & v(0 to 3))", self.bit()),
        }
    }

    fn test(&mut self) -> String {
        match self.gen_.below(6) {
            0 => format!("{} < {}", self.number(), self.number()),
            1 => format!("{} = {}", self.three(), self.three()),
            2 => format!("{} > {}", self.small(8), self.small(8)),
            3 => "e = '1'".to_owned(),
            _ => format!("std_ulogic'({}) = '1'", self.bit()),
        }
    }

    /// An assignment to a signal of this process or to a variable.
    fn assignment(&mut self) -> String {
        let id = self.id;
        match self.gen_.below(20) {
            16..20 => self.slice(),
            0 | 1 if id == 0 => format!("{{n}} ~ {};", self.number()),
            0 if id == 1 => format!("{{v}} ~ {};", self.five()),
            1 if id == 1 => format!("{{v({})}} ~ {};", self.small(5), self.bit()),
            2 if id == 0 => format!("{{n({})}} ~ {};", self.small(4), self.bit()),
            2 if id == 1 => format!("{{f}} ~ {};", self.bit()),
            3 if id == 0 => format!("{{i}} ~ {};", self.small(8)),
            3 if id == 1 => format!("{{v(1 to 3)}} ~ {};", self.three()),
            4 => format!("{{g({id})({} + 2)}} ~ {};", self.small(4), self.three()),
            5 => {
                let (at, bit) = (self.small(4), self.small(3));
                format!("{{g({id})({at} + 2)({bit})}} ~ {};", self.bit())
            }
            6 if id == 0 => format!("{{m.mem({})}} ~ {};", self.small(4), self.three()),
            7 if id == 0 => format!("{{m.top}} ~ {};", self.number()),
            6 if id == 1 => {
                let item = self.small(3);
                let (flag, num) = (self.bit(), self.small(8));
                format!("{{t({item} + 2)}} ~ ({flag}, {num}, {});", self.five())
            }
            7 if id == 1 => match self.gen_.below(3) {
                0 => format!("{{t({} + 2).flag}} ~ {};", self.small(3), self.bit()),
                1 => format!("{{t({} + 2).num}} ~ {};", self.small(3), self.small(8)),
                _ => {
                    let (item, bit) = (self.small(3), self.small(5));
                    format!("{{t({item} + 2).bits({bit})}} ~ {};", self.bit())
                }
            },
            8 => format!("w := {};", self.number()),
            9 => format!("w({}) := {};", self.small(4), self.bit()),
            10 => format!("k := {};", self.small(8)),
            11 => format!("y({}) := {};", self.small(4), self.three()),
            12 => format!("y({})({}) := {};", self.small(4), self.small(3), self.bit()),
            13 => format!("z({} + 2).bits := {};", self.small(3), self.five()),
            14 => format!("z({} + 2).flag := {};", self.small(3), self.bit()),
            _ => "y := y(1 to 3) & y(0);".to_owned(),
        }
    }

    /// The value of a slice of two bits with the index range `range` or the other way round.
    fn two(&mut self, (high, low): (&str, &str)) -> String {
        let (a, b) = (self.bit(), self.bit());
        match self.gen_.below(7) {
            0 => format!("b({high} downto {low})"),
            1 => "b(2 downto 1)".to_owned(),
            2 => "std_ulogic_vector(n(3 downto 2))".to_owned(),
            3 => format!("(others => {a})"),
            4 => format!("(0 => {a}, 1 => {b})"),
            _ => format!("({a}, {b})"),
        }
    }

    /// An assignment to a slice whose bounds can depend on values. The same index stands in both of
    /// them, or the number of elements is that of the value.
    fn slice(&mut self) -> String {
        let id = self.id;
        let at = self.small(3);
        // A bound that does not say how far it is from the other one.
        let next = match self.gen_.below(3) {
            0 => format!("(({at} + 1) mod 8)"),
            _ => format!("{at} + 1"),
        };
        let two = self.two((&format!("{at} + 1"), &at));
        let number = |two: &str| {
            if two.starts_with("b(") {
                format!("unsigned({two})")
            } else if two.starts_with("std_") {
                "n(3 downto 2)".to_owned()
            } else {
                two.to_owned()
            }
        };
        // Only an aggregate without a length of its own needs bounds that say it.
        let next = if two.starts_with("(others") {
            format!("{at} + 1")
        } else {
            next
        };
        let rows = self.gen_.one(&["y(1 to 2)", "y(0) & y(3)", "(y(1), y(2))"]);
        match self.gen_.below(9) {
            0 if id == 0 => format!("{{n({next} downto {at})}} ~ {};", number(&two)),
            0 => format!("{{v({at} to {at} + 2)}} ~ {};", self.three()),
            1 if id == 0 => format!("{{m.mem({next} downto {at})}} ~ {rows};"),
            1 => format!("{{t({} + 2).bits({at} to {next})}} ~ {two};", self.small(3)),
            2 if id == 0 => format!(
                "{{m.mem({})({at} downto {at})}} ~ (0 => {});",
                self.small(4),
                self.bit()
            ),
            2 => {
                let low = self.small(2);
                format!(
                    "{{v({low} + 1 to {low} + 2)(2 to 2)}} ~ (2 => {});",
                    self.bit()
                )
            }
            3 => format!("{{g({id})({at} + 2 to {at} + 3)}} ~ {rows};"),
            4 => {
                let (row, low) = (self.small(4), self.small(2));
                let two = self.two((&format!("{low} + 1"), &low));
                format!("{{g({id})({row} + 2)({low} + 1 downto {low})}} ~ {two};")
            }
            5 => format!("w({next} downto {at}) := {};", number(&two)),
            6 => format!("y({at} to {next}) := {rows};"),
            7 => format!("z({} + 2).bits({at} to {next}) := {two};", self.small(3)),
            _ => format!("w({at} + 1 downto {at})({next}) := {};", self.bit()),
        }
    }

    fn statements(&mut self, count: u64, depth: u32) -> String {
        let count = 1 + self.gen_.below(count);
        (0..count).map(|_| self.statement(depth)).collect()
    }

    fn statement(&mut self, depth: u32) -> String {
        if depth == 0 {
            return self.assignment() + "\n";
        }
        let inner = depth - 1;
        match self.gen_.below(9) {
            0 => format!(
                "if {} then\n{}end if;\n",
                self.test(),
                self.statements(3, inner)
            ),
            1 => format!(
                "if {} then\n{}elsif {} then\n{}else\n{}end if;\n",
                self.test(),
                self.statements(2, inner),
                self.test(),
                self.statements(2, inner),
                self.statements(2, inner)
            ),
            2 => format!(
                "case {} is when \"000\" | \"011\" => {}when \"101\" => {}when others => {}end case;\n",
                self.three(),
                self.statements(2, inner),
                self.statements(2, inner),
                self.statements(2, inner)
            ),
            3 => format!(
                "for j in 0 to 2 loop if b(j) = '1' then y(j) := {}; w(j) := {}; end if; end loop;\n",
                self.three(),
                self.bit()
            ),
            4 => {
                // Each aggregate has the range of the slice in its iteration.
                let (a, b) = (self.bit(), self.bit());
                let pair = match self.gen_.below(3) {
                    0 => format!("({a}, {b})"),
                    1 => format!("(others => {a})"),
                    _ => format!("(1 => {a}, 0 => {b})"),
                };
                let own = ["{n(2 * j + 1 downto 2 * j)}", "{v(2 * j to 2 * j + 1)}"][self.id];
                let at = self.small(4);
                format!(
                    "for j in 0 to 1 loop {own} ~ {pair}; w(2 * j + 1 downto 2 * j) := {pair};
                     {{g({})({at} + 2)(j + 1 downto j)}} ~ (others => {b}); end loop;\n",
                    self.id
                )
            }
            _ => self.assignment() + "\n",
        }
    }

    /// The constants of an asynchronous branch, for some of the objects.
    fn branch(&mut self) -> String {
        let of = [&[0, 3, 6][..], &[1, 2, 5]][self.id];
        let mut out = String::new();
        for &at in of {
            let Object { name, reset, .. } = SIGNALS[at];
            if self.gen_.below(3) > 0 {
                let _ = writeln!(out, "{{{name}}} ~ {reset};");
            }
        }
        if self.gen_.below(2) == 0 {
            let _ = writeln!(out, "{{g({})}} ~ (others => \"110\");", self.id);
        }
        for Object { name, reset, .. } in &VARIABLES {
            if self.gen_.below(3) > 0 {
                let _ = writeln!(out, "{name} := {reset};");
            }
        }
        if self.id == 1 && self.gen_.below(3) == 0 {
            // The others keep their value.
            out.clear();
            out.push_str("{v(1 to 2)} ~ \"00\"; w(3) := '0';\n");
        }
        if self.gen_.below(3) == 0 {
            // One row, with the constant that the whole array has in the other branches.
            out = format!(
                "{{g({})({})}} ~ \"110\";\n",
                self.id,
                self.gen_.below(4) + 2
            );
            let _ = writeln!(out, "y({}) := \"011\";", self.gen_.below(4));
        }
        out + "null;\n"
    }

    /// The statements of the process. `EDGE` stands for its edge.
    fn body(&mut self) -> String {
        let mut out = String::new();
        let arms = self.gen_.below(3);
        for (at, level) in (0..arms).zip(["r = '1'", "s = '0'"]) {
            let word = if at == 0 { "if" } else { "elsif" };
            let _ = write!(out, "{word} {level} then\n{}", self.branch());
        }
        let word = if arms == 0 { "if" } else { "elsif" };
        let body = self.statements(7, 2);
        let body = match self.gen_.below(3) {
            0 => format!("if e = '1' then\n{body}end if;\n"),
            _ => body,
        };
        let _ = write!(out, "{word} EDGE then\n{body}end if;\n");
        out
    }
}

/// The statements of a design and of its execution.
struct Design {
    processes: [String; 2],
    edges: [(&'static str, &'static str); 2],
    latch: String,
}

fn design(seed: u64) -> Design {
    let mut gen_ = Gen { state: seed };
    let edges = [
        ("rising_edge(c)", "c = '1' and was_c = '0'"),
        ("falling_edge(c)", "c = '0' and was_c = '1'"),
        ("d'event and d = '1'", "d = '1' and was_d = '0'"),
    ];
    let edges = [0, 1].map(|_| edges[usize::try_from(gen_.below(3)).unwrap()]);
    let processes = [0, 1].map(|id| {
        let gen_ = &mut gen_;
        Process { gen_, id }.body()
    });
    // A latch reads no variable and not itself.
    let latch = match gen_.below(9) {
        4 => "if e = '1' then {h(a mod 5)} ~ x; end if;",
        5 => "if e = '1' then {h(a mod 4 to a mod 4 + 1)} ~ b(2 downto 1); end if;",
        6 => {
            "if e = '1' then {h(a mod 3 to a mod 3 + 2)} ~ v(0 to 2); if x = '1' then
              {h(0)} ~ b(3); end if; elsif x = '0' then {h(3 to 4)} ~ std_ulogic_vector(n(1 downto 0)); end if;"
        }
        7 => {
            "case b(1 downto 0) is when \"00\" => null; when \"01\" => {h} ~ (others => x);
              when \"10\" => {h(a mod 3 + 1 to a mod 3 + 2)} ~ (x, e);
              when others => {h(a mod 4)} ~ n(0); end case;"
        }
        0 => "if e = '1' then {h} ~ v xor (b & x); end if;",
        1 => "if f = '1' then {h(0 to 1)} ~ b(1 downto 0); else {h(3)} ~ n(0); end if;",
        2 => "if x = '0' and e = '1' then {h} ~ t(3).bits; elsif i > 3 then {h(4)} ~ x; end if;",
        _ => "{h} ~ v; if n(1) = '1' then {h(2)} ~ x; end if;",
    };
    Design {
        processes,
        edges,
        latch: latch.to_owned(),
    }
}

const INPUTS: [(&str, u32); 8] = [
    ("c", 1),
    ("d", 1),
    ("r", 1),
    ("s", 1),
    ("e", 1),
    ("x", 1),
    ("a", 3),
    ("b", 4),
];

fn declarations(word: &str, objects: &[Object], tail: &str) -> String {
    let all = objects.iter().map(|o| {
        let Object { name, ty, zero, .. } = o;
        format!("{word} {name}{tail} : {ty} := {zero};\n")
    });
    all.collect()
}

impl Design {
    fn circuit(&self) -> String {
        let of = |text: &str| text.replace(['{', '}'], "").replace('~', "<=");
        let mut out = format!(
            "{HEAD}entity top is port (c, d, r, s, e, x : in std_ulogic; a : in natural range 0 to 7;
             b : in std_ulogic_vector(3 downto 0); o : out std_ulogic_vector({} downto 0)); end;
             architecture rtl of top is {TYPES}{}begin\n",
            WIDTH - 1,
            declarations("signal", &SIGNALS, "")
        );
        for (body, edge) in self.processes.iter().zip(self.edges) {
            let _ = writeln!(
                out,
                "process (c, d, r, s)\n{}begin\n{}end process;",
                declarations("variable", &VARIABLES, ""),
                of(body).replace("EDGE", edge.0)
            );
        }
        let _ = writeln!(
            out,
            "process (all) begin {} end process;\no <= {ALL};\nend;",
            of(&self.latch)
        );
        out
    }

    /// A design whose output is the value of `o` after each of the steps.
    fn execution(&self, steps: &[Vec<u64>]) -> String {
        let of = |text: &str| {
            let mut out = String::new();
            for part in text.split('{') {
                // The name of the target ends before its first selector.
                match part.split_once('}') {
                    Some((target, rest)) => {
                        let end = target.find(['(', '.']).unwrap_or(target.len());
                        let (name, part) = target.split_at(end);
                        let _ = write!(out, "{name}_next{part}{rest}");
                    }
                    None => out.push_str(part),
                }
            }
            out.replace('~', ":=")
        };
        let mut inputs = String::new();
        for (value, (_, width)) in steps.iter().flatten().zip(INPUTS.iter().cycle()) {
            let _ = write!(inputs, "{value:0w$b}", w = *width as usize);
        }
        let count = steps.len();
        let take = "c := q(0); d := q(1); r := q(2); s := q(3); e := q(4); x := q(5);
            a := to_integer(unsigned(q(6 to 8))); b := q(9 to 12);";
        let mut out = format!(
            "{HEAD}entity top is port (o : out std_ulogic_vector(0 to {last})); end;
             architecture rtl of top is {TYPES}
             function run(all_of : std_ulogic_vector(0 to {end})) return std_ulogic_vector is
               variable res : std_ulogic_vector(0 to {last}); variable q : std_ulogic_vector(0 to 12);
               variable c, d, r, s, e, x, was_c, was_d : std_ulogic := '0';
               variable a : natural range 0 to 7; variable b : std_ulogic_vector(3 downto 0);
               {}{}",
            declarations("variable", &SIGNALS, ""),
            declarations("variable", &SIGNALS, "_next"),
            last = count * WIDTH - 1,
            end = count * 13 - 1,
        );
        let renamed = |text: &str, id: usize| {
            let mut text = format!(" {text} ");
            for Object { name, .. } in &VARIABLES {
                text = words(&text, name, &format!("{name}{id}"));
            }
            text
        };
        for id in 0..2 {
            let _ = writeln!(
                out,
                "{}",
                renamed(&declarations("variable", &VARIABLES, ""), id)
            );
        }
        let _ = writeln!(
            out,
            "begin for step in 0 to {} loop q := all_of(13 * step to 13 * step + 12); {take}
             for delta in 1 to 6 loop",
            count - 1
        );
        for (id, (body, edge)) in self.processes.iter().zip(self.edges).enumerate() {
            let _ = writeln!(
                out,
                "{}",
                renamed(&of(body).replace("EDGE", &format!("({})", edge.1)), id)
            );
        }
        let _ = writeln!(out, "{}", of(&self.latch));
        for Object { name, .. } in &SIGNALS {
            let _ = writeln!(out, "{name} := {name}_next;");
        }
        let _ = writeln!(
            out,
            "was_c := c; was_d := d; end loop;
             res({WIDTH} * step to {WIDTH} * step + {}) := {ALL}; end loop; return res; end;
             constant done : std_ulogic_vector(0 to {}) := run(\"{inputs}\");
             begin o <= done; end;",
            WIDTH - 1,
            count * WIDTH - 1
        );
        out
    }
}

/// `text` with the word `from` replaced.
fn words(text: &str, from: &str, to: &str) -> String {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(from) {
        let (before, after) = (&rest[..at], &rest[at + from.len()..]);
        let is_whole = !before.ends_with(is_word) && !after.starts_with(|c| is_word(c) && c != '.');
        out.push_str(before);
        out.push_str(if is_whole { to } else { from });
        rest = after;
    }
    out + rest
}

fn lower(text: &str) -> Result<WordIr, Failure> {
    let source = Source {
        library: "work",
        path: "top.vhd",
        text,
    };
    word(&[source], "work", "top", Options::default())
        .map(|e| e.ir)
        .map_err(|e| e.failure)
}

/// Runs the design of `seed`; `false` if it is refused.
fn check(seed: u64) -> bool {
    let design = design(seed);
    let circuit = design.circuit();
    let ir = match lower(&circuit) {
        Ok(ir) => ir,
        Err(Failure::Unsupported(all)) => {
            let known = ["(DT07", "asynchronous value", "asynchronous branches"];
            assert!(
                all.iter()
                    .all(|u| known.iter().any(|k| u.construct.contains(k))),
                "seed {seed}\n{circuit}\n{all:#?}"
            );
            return false;
        }
        Err(e) => panic!("seed {seed}\n{circuit}\n{e:#?}"),
    };
    let regions = craft_db::Design::new().dp_regions.clone();
    let report = craft_word::verify(&ir, &regions, &craft_word::VerifyOptions::structural(0));
    assert!(
        report.is_ok(),
        "seed {seed}\n{circuit}\n{:#?}",
        report.diags
    );

    let mut gen_ = Gen { state: !seed };
    let mut inputs = vec![0; INPUTS.len()];
    let steps: Vec<Vec<u64>> = (0..48)
        .map(|step| {
            if step > 0 {
                inputs[0] ^= u64::from(gen_.below(3) > 0);
                inputs[1] ^= gen_.below(2);
                inputs[2] = u64::from(gen_.below(12) == 0);
                inputs[3] = u64::from(gen_.below(12) > 0);
                inputs[4] = u64::from(gen_.below(4) > 0);
                inputs[5] = gen_.below(2);
                inputs[6] = gen_.below(8);
                inputs[7] = gen_.below(16);
            }
            inputs.clone()
        })
        .collect();
    let execution = design.execution(&steps);
    let values = lower(&execution).unwrap_or_else(|e| panic!("seed {seed}\n{execution}\n{e:#?}"));
    let values = Machine::new(&values).bits("o");
    let mut machine = Machine::new(&ir);
    for (at, step) in steps.iter().enumerate() {
        for ((name, _), value) in INPUTS.iter().zip(step) {
            machine.set(name, *value);
        }
        machine.step();
        let mut found = machine.bits("o");
        found.reverse();
        let want: Vec<_> = values.iter().rev().skip(at * WIDTH).take(WIDTH).collect();
        assert!(
            found.iter().eq(want.iter().copied()),
            "seed {seed}, step {at}: {step:?}\n{found:?}\n{want:?}\n{circuit}"
        );
    }
    true
}

#[test]
fn a_generated_design_with_stores_has_the_steps_of_its_execution() {
    let count = (0..60).filter(|seed| check(*seed)).count();

    assert!(count >= 30, "{count}");
}
