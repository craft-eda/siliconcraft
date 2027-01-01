//! Generated functions: the circuit of a call against the values that `downto` computes for the
//! same call with constants. `downto` executes the body for a constant, and the word stage turns
//! it into the expressions that are lowered here.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::fmt::Write as _;

use sc_downto::{Failure, Options, Source, Unsupported, word};

use crate::meaning::{Case, In, Out, Package, Path, bits, direct};

/// What the generated functions use. `f0` to `fn` are beside them.
const DECLARATIONS: &str = "
    subtype word is unsigned(3 downto 0);
    subtype back is unsigned(0 to 3);
    subtype num is signed(3 downto 0);
    subtype vec is std_ulogic_vector(3 downto 0);
    subtype small is natural range 0 to 15;
    type colour is (red, green, blue, black, white);
    type words is array (0 to 3) of word;
    type falls is array (3 downto 0) of word;
    type grid is array (natural range <>) of vec;
    type pair is record w : word; flag : boolean; c : colour; end record;
    function w4(x : unsigned) return unsigned is variable y : word := x; begin return y; end;
    function b4(x : unsigned) return unsigned is variable y : back := x; begin return y; end;
    function v4(x : std_ulogic_vector) return std_ulogic_vector is variable y : vec := x;
    begin return y; end;
    function pick(c : boolean; x, y : unsigned) return unsigned is
      variable p : word := x; variable q : word := y;
    begin if c then return p; end if; return q; end;
    function at(x : unsigned; i : natural) return std_ulogic is
      alias y : unsigned(x'length - 1 downto 0) is x;
    begin return y(i mod x'length); end;
    function first(x : std_ulogic_vector) return std_ulogic is begin return x(x'left); end;
    function bit_of(c : boolean) return std_ulogic is
    begin if c then return '1'; else return '0'; end if; end;
    function turned(x : std_ulogic_vector) return std_ulogic_vector is
      variable y : std_ulogic_vector(x'reverse_range);
    begin for i in x'range loop y(i) := x(i); end loop; return y; end;
    function row(x : grid; i : natural) return std_ulogic_vector is
    begin return x(x'low + i mod x'length); end;
    function ones(x : std_ulogic_vector) return natural is variable n : natural := 0;
    begin for i in x'range loop if x(i) = '1' then n := n + 1; end if; end loop; return n; end;
";

/// A generator of text with a state of its own (`SplitMix64`).
struct Gen {
    state: u64,
}

impl Gen {
    fn below(&mut self, n: u64) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n
    }

    fn one(&mut self, of: &[&str]) -> String {
        let len = u64::try_from(of.len()).unwrap();
        of[usize::try_from(self.below(len)).unwrap()].to_owned()
    }

    fn literal(&mut self, width: u32) -> String {
        (0..width).map(|_| self.one(&["0", "1"])).collect()
    }

    fn word(&mut self, d: u32) -> String {
        if d == 0 {
            let literal = self.literal(4);
            let places = self.one(&["word'(3 => q(0), 0 => '1', others => q(2))", "xs(2)"]);
            return match self.below(8) {
                0 => format!("word'(\"{literal}\")"),
                1 => places,
                n => [
                    "w",
                    "unsigned(v)",
                    "r.w",
                    "xs(1)",
                    "ys(n mod 4)",
                    "xs(n mod 4)",
                ][usize::try_from(n - 2).unwrap()]
                .to_owned(),
            };
        }
        let d = d - 1;
        match self.below(14) {
            0 | 1 => {
                let op = self.one(&["+", "-", "and", "or", "xor", "nand", "xnor"]);
                format!("({} {op} {})", self.word(d), self.word(d))
            }
            2 => {
                let op = self.one(&["/", "rem", "mod"]);
                format!("({} {op} ({} or \"0001\"))", self.word(d), self.word(d))
            }
            3 => {
                let f = self.one(&["shift_left", "shift_right", "rotate_left", "rotate_right"]);
                format!("{f}({}, {})", self.word(d), self.small(d))
            }
            4 => {
                let f = self.one(&["minimum", "maximum"]);
                format!("{f}({}, {})", self.word(d), self.word(d))
            }
            5 => format!("pick({}, {}, {})", self.test(d), self.word(d), self.word(d)),
            6 => {
                let low = self.below(5);
                let e = format!("({} * {})", self.word(d), self.word(d));
                format!("resize({e}, 8)({} downto {low})", low + 3)
            }
            7 => {
                let ((a, b), op) = ((self.word(d), self.word(d)), self.one(&["", "not "]));
                format!(
                    "word'({op}{a}(1 downto 0) & {b}(3 downto 2))",
                    a = name(&a),
                    b = name(&b)
                )
            }
            8 => format!("resize({}, 4)", self.small_word(d)),
            9 => format!("to_unsigned({}, 4)", self.small(d)),
            10 => format!("unsigned({})", self.num(d)),
            11 => {
                let op = self.one(&["+", "-", "*"]);
                format!("resize({} {op} {}, 4)", self.word(d), self.small(0))
            }
            12 => format!("unsigned({})", self.vec(d)),
            _ => {
                let n = self.small(0);
                format!(
                    "word'(b4({})(0 to 1) & w4({})(3 downto 2))",
                    self.word(d),
                    {
                        let e = self.word(d);
                        format!("{e} srl ({n} mod 3)")
                    }
                )
            }
        }
    }

    /// An `unsigned` of another length.
    fn small_word(&mut self, d: u32) -> String {
        let (a, b) = (self.word(d), self.word(d));
        match self.below(3) {
            0 => format!("(\"0\" & {a} & {b})"),
            1 => format!("resize({a}, 3)"),
            _ => format!("({a} * to_unsigned({}, 2))", self.small(0)),
        }
    }

    fn num(&mut self, d: u32) -> String {
        if d == 0 {
            return self.one(&[
                "s",
                "num'(\"1000\")",
                "signed(w)",
                "num'(\"0111\")",
                "(s + 1)",
            ]);
        }
        let d = d - 1;
        match self.below(8) {
            0 | 1 => {
                let op = self.one(&["+", "-", "and", "or", "xor"]);
                format!("({} {op} {})", self.num(d), self.num(d))
            }
            2 => {
                let op = self.one(&["/", "rem"]);
                format!("({} {op} ({} or \"0001\"))", self.num(d), self.num(d))
            }
            3 => format!("(-{})", self.num(d)),
            4 => format!("(abs {})", self.num(d)),
            5 => {
                let f = self.one(&["shift_left", "shift_right", "rotate_left"]);
                format!("{f}({}, {})", self.num(d), self.small(d))
            }
            6 => format!("resize({} * {}, 4)", self.num(d), self.num(d)),
            _ => format!("resize(signed({}), 4)", self.small_word(d)),
        }
    }

    fn vec(&mut self, d: u32) -> String {
        if d == 0 {
            return self.one(&[
                "v",
                "std_ulogic_vector(w)",
                "vec'(0 => q(1), others => q(3))",
            ]);
        }
        let d = d - 1;
        match self.below(7) {
            0 => {
                let op = self.one(&["and", "or", "nor", "xor"]);
                format!("({} {op} {})", self.vec(d), self.vec(d))
            }
            1 => {
                let op = self.one(&["sll", "srl", "rol", "ror"]);
                format!("({} {op} {})", self.vec(d), self.small(d))
            }
            2 => format!("std_ulogic_vector({})", self.word(d)),
            3 => format!("turned(vec'({}))", self.vec(d)),
            4 => format!(
                "row(grid'({}, {}, {}), {})",
                self.vec(d),
                self.vec(d),
                self.vec(d),
                self.small(d)
            ),
            5 => format!("({} and {})", self.bit(d), self.vec(d)),
            _ => format!(
                "vec'({}, {}, {}, {})",
                self.bit(d),
                self.bit(0),
                self.bit(d),
                self.bit(0)
            ),
        }
    }

    fn bit(&mut self, d: u32) -> String {
        if d == 0 {
            return self.one(&[
                "q(5)",
                "w(0)",
                "s(3)",
                "v(2)",
                "bit_of(true)",
                "bit_of(false)",
                "q(n mod 8)",
            ]);
        }
        let d = d - 1;
        match self.below(6) {
            0 => format!("bit_of({})", self.test(d)),
            1 => format!("at(word'({}), {})", self.word(d), self.small(d)),
            2 => {
                let op = self.one(&["and", "or", "xor", "nand"]);
                format!("({op} {})", self.vec(d))
            }
            3 => format!("first(vec'({}))", self.vec(d)),
            4 => {
                let op = self.one(&["and", "xnor", "?=", "?/=", "?<"]);
                format!("({} {op} {})", self.bit(d), self.bit(d))
            }
            _ => format!("(not {})", self.bit(d)),
        }
    }

    /// An integer from 0 to 15.
    fn small(&mut self, d: u32) -> String {
        if d == 0 {
            let n = self.below(6).to_string();
            return self.one(&["n", "to_integer(w)", "colour'pos(c)", "ones(v)", &n]);
        }
        let d = d - 1;
        match self.below(6) {
            0 => {
                let op = self.one(&["+", "-", "*"]);
                format!("(({} {op} {}) mod 16)", self.small(d), self.small(d))
            }
            1 => {
                let op = self.one(&["mod", "rem", "/"]);
                format!("({} {op} ({} + 1))", self.small(d), self.small(d))
            }
            2 => format!("(to_integer({}) mod 9)", self.num(d)),
            3 => format!("(abs (to_integer({}) rem 7))", self.num(d)),
            4 => format!("to_integer({})", self.word(d)),
            _ => format!("minimum({}, {})", self.small(d), self.small(d)),
        }
    }

    fn colour(&mut self) -> String {
        self.one(&["c", "red", "blue", "white", "r.c", "colour'val(n mod 5)"])
    }

    fn test(&mut self, d: u32) -> String {
        let op = self.one(&["=", "/=", "<", "<=", ">", ">="]);
        if d == 0 {
            return match self.below(5) {
                0 => format!("(c {op} {})", self.colour()),
                1 => "r.flag".to_owned(),
                2 => "std_match(v, \"1--0\")".to_owned(),
                3 => "(xs = words(ys) or r = (w, true, c))".to_owned(),
                _ => format!("(n {op} {})", self.below(16)),
            };
        }
        let d = d - 1;
        match self.below(7) {
            0 => format!("({} {op} {})", self.word(d), self.word(d)),
            1 => format!("({} {op} {})", self.num(d), self.num(d)),
            2 => format!("({} {op} {})", self.vec(d), self.vec(d)),
            3 => format!("({} {op} {})", self.small(d), self.small(d)),
            4 => format!("({} {op} {})", self.num(d), self.small(d)),
            5 => {
                let op = self.one(&["and", "or", "xor", "nor"]);
                format!("({} {op} {})", self.test(d), self.test(d))
            }
            _ => format!("({} = '1')", self.bit(d)),
        }
    }

    fn statements(&mut self, count: u64, d: u32) -> String {
        (0..count).map(|_| self.statement(d)).collect()
    }

    fn statement(&mut self, d: u32) -> String {
        const E: u32 = 2;
        let simple = self.below(if d == 0 { 9 } else { 14 });
        match simple {
            0 => format!("w := {};\n", self.word(E)),
            1 => format!("s := {};\n", self.num(E)),
            2 => format!("v := {};\n", self.vec(E)),
            3 => format!("n := {};\n", self.small(E)),
            4 => format!("c := {};\n", self.colour()),
            5 => format!("xs({}) := {};\n", self.below(4), self.word(E)),
            6 => format!(
                "ys := ({}, 1 => {}, others => w);\n",
                "3 => w",
                self.word(1)
            ),
            7 => format!(
                "r := (w => {}, c => {}, flag => {});\n",
                self.word(1),
                self.colour(),
                self.test(1)
            ),
            8 => format!(
                "v({} downto 0) := v4({})(3 downto {});\n",
                self.below(1) + 1,
                self.vec(1),
                2
            ),
            9 | 10 => {
                let (c, e) = (self.test(E), self.test(1));
                let bodies = [(); 3].map(|()| self.statements(2, d - 1));
                let [x, y, z] = bodies;
                format!("if {c} then\n{x}elsif {e} then\n{y}else\n{z}end if;\n")
            }
            11 => {
                let bodies = [(); 4].map(|()| self.statements(1, d - 1));
                let [a, b, c, e] = bodies;
                match self.below(4) {
                    0 => format!(
                        "case n is when 0 | 3 =>\n{a}when 5 to 9 =>\n{b}when 12 downto 11 =>\n{c}\
                         when others =>\n{e}end case;\n"
                    ),
                    1 => format!(
                        "case c is when red | white =>\n{a}when green =>\n{b}when blue =>\n{c}\
                         when black =>\n{e}end case;\n"
                    ),
                    2 => format!(
                        "case v is when \"0000\" | \"1111\" =>\n{a}when \"1X11\" =>\n{b}\
                         when \"0110\" =>\n{c}when others =>\n{e}end case;\n"
                    ),
                    _ => format!(
                        "case? v is when \"1--0\" =>\n{a}when \"0-1-\" =>\n{b}\
                         when \"1--1\" =>\n{c}when others =>\n{e}end case?;\n"
                    ),
                }
            }
            12 => {
                let body = self.statements(1, d - 1);
                let (next, exit) = (self.test(1), self.test(1));
                format!(
                    "for i in 0 to 3 loop\nnext when {next};\n{body}w(i) := {};\n\
                     exit when {exit};\nend loop;\n",
                    self.bit(1)
                )
            }
            _ => format!(
                "if {} then res := result(w, s, v, n, c, r.flag); return res; end if;\n",
                self.test(1)
            ),
        }
    }

    fn function(&mut self, name: &str) -> String {
        let body = self.statements(6, 2);
        format!(
            "function {name}(q : std_ulogic_vector(7 downto 0)) return std_ulogic_vector is
               variable w : word := unsigned(q(3 downto 0)); variable s : num := signed(q(7 downto 4));
               variable v : vec := q(5 downto 2); variable n : small := to_integer(unsigned(q(6 downto 3)));
               variable c : colour := colour'val(to_integer(unsigned(q(2 downto 1))));
               variable xs : words := (w, not w, unsigned(v), unsigned(s));
               variable ys : falls := (w, unsigned(s), w + 1, w xor unsigned(v));
               variable r : pair := (w, q(0) = '1', c);
               variable res : std_ulogic_vector(19 downto 0);
               function result(w : word; s : num; v : vec; n : small; c : colour; f : boolean) return std_ulogic_vector is
               begin return std_ulogic_vector(w) & std_ulogic_vector(s) & v
                   & std_ulogic_vector(to_unsigned(n, 4)) & std_ulogic_vector(to_unsigned(colour'pos(c), 3))
                   & bit_of(f); end;
             begin\n{body}res := result(w + r.w, s, v xor std_ulogic_vector(xs(3) + ys(0)), n, c, r.flag);
             return res; end;\n"
        )
    }
}

/// A name can be sliced where an expression cannot.
fn name(e: &str) -> String {
    format!("w4({e})")
}

/// Checks the functions of `seeds`.
fn check(seeds: std::ops::Range<u64>) {
    const WIDTH: u32 = 20;
    for seed in seeds {
        let mut gen_ = Gen { state: seed };
        let mut declarations = DECLARATIONS.to_owned();
        let _ = writeln!(declarations, "-- seed {seed}\n{}", gen_.function("f"));
        let mut values: Vec<u64> = (0..24).map(|_| gen_.below(256)).collect();
        values.extend([0, 255]);
        values.sort_unstable();
        values.dedup();
        Case {
            package: Package::Std,
            declarations,
            results: vec![("f(a)".to_owned(), Out::Vector, WIDTH)],
            a: In::Vector(8),
            b: In::Logic,
            range: None,
            values: [values, vec![0]],
            paths: &[Path::Word],
        }
        .run();
    }
}

#[test]
fn a_generated_function_gives_the_values_of_its_execution() {
    check(0..60);
}

/// The bits of the signals in a generated network.
const BITS: usize = 12;

const TYPES: &str = "
    subtype falls is std_ulogic_vector(11 downto 0);
    subtype rises is std_ulogic_vector(3 to 14);
    type rows is array (0 to 2) of std_ulogic_vector(3 downto 0);
    type backs is array (2 downto 0) of std_ulogic_vector(1 to 4);
    type pairs is array (0 to 1) of std_ulogic_vector(2 downto 0);
    type fields is record a : std_ulogic_vector(0 to 4); b : std_ulogic; c : pairs; end record;
";

/// A vector or an element in a signal: its name, its left index, if that is the greater end, and
/// its length.
type Part = (String, usize, bool, usize);

/// The parts of a signal `s` of the type `ty`, the leftmost first.
fn parts(s: &str, ty: &str) -> Vec<Part> {
    let part = |suffix: &str, left, down, len| (format!("{s}{suffix}"), left, down, len);
    match ty {
        "falls" => vec![part("", 11, true, 12)],
        "rises" => vec![part("", 3, false, 12)],
        "rows" => ["(0)", "(1)", "(2)"].map(|i| part(i, 3, true, 4)).to_vec(),
        "backs" => ["(2)", "(1)", "(0)"].map(|i| part(i, 1, false, 4)).to_vec(),
        _ => vec![
            part(".a", 0, false, 5),
            part(".b", 0, false, 1),
            part(".c(0)", 2, true, 3),
            part(".c(1)", 2, true, 3),
        ],
    }
}

/// The name of `len` elements from the place `at` of a signal, when they are in one part.
fn run(parts: &[Part], mut at: usize, len: usize) -> Option<String> {
    let (name, left, down, all) = parts.iter().find(|p| {
        let is_here = at < p.3;
        if !is_here {
            at -= p.3;
        }
        is_here
    })?;
    if at + len > *all {
        return None;
    }
    if *all == 1 {
        return Some(name.clone());
    }
    let index = |i: usize| if *down { left - i } else { left + i };
    let to = if *down { "downto" } else { "to" };
    Some(if len == 1 {
        format!("{name}({})", index(at))
    } else {
        format!("{name}({} {to} {})", index(at), index(at + len - 1))
    })
}

/// A network of signals of several types, each driven in runs from parts of the one before it and
/// of its own, with its value computed beside it.
fn network(seed: u64) {
    let mut gen_ = Gen { state: seed };
    let mut pick = |n: usize| usize::try_from(gen_.below(n as u64)).unwrap();
    let inputs: Vec<(u64, u64)> = (0..16).map(|i| (pick(1 << BITS) as u64, i % 2)).collect();
    // The places of a signal from the left, for each pair of inputs.
    let mut before: Vec<Vec<bool>> = (inputs.iter())
        .map(|(a, _)| (0..BITS).map(|i| a >> (BITS - 1 - i) & 1 == 1).collect())
        .collect();
    let mut last = parts("a", "falls");
    let (mut signals, mut text) = (String::new(), String::new());
    for layer in 0..5 {
        let ty = ["falls", "rises", "rows", "backs", "fields"][pick(5)];
        let _ = writeln!(signals, "signal s{layer} : {ty};");
        let own = parts(&format!("s{layer}"), ty);
        let mut now = vec![vec![false; BITS]; inputs.len()];
        // The runs from one end or from the other, so a run reads those that stand after it too.
        let mut runs = Vec::new();
        let mut at = 0;
        while at < BITS {
            let len = 1 + pick(4);
            if run(&own, at, len).is_some() {
                runs.push((at, len));
                at += len;
            }
        }
        if pick(2) == 0 {
            runs.reverse();
        }
        let mut done = [false; BITS];
        for (at, len) in runs {
            let mut source = || loop {
                let from = pick(BITS);
                let of_own = pick(3) == 0;
                let parts = if of_own { &own } else { &last };
                if of_own && !(from..from + len).all(|i| done.get(i) == Some(&true)) {
                    continue;
                }
                if let Some(name) = run(parts, from, len) {
                    return (name, of_own, from, pick(2) == 0);
                }
            };
            let (x, y) = (source(), source());
            let chooses = pick(2) == 0;
            let term = |s: &(String, bool, usize, bool)| {
                format!("{}{}", if s.3 { "not " } else { "" }, s.0)
            };
            let target = run(&own, at, len).unwrap();
            let _ = if chooses {
                let (x, y) = (term(&x), term(&y));
                writeln!(text, "{target} <= {x} when b = '1' else {y};")
            } else {
                writeln!(text, "{target} <= {};", term(&x))
            };
            for (case, now) in now.iter_mut().enumerate() {
                let (_, of_own, from, inverts) = if chooses && inputs[case].1 == 0 {
                    &y
                } else {
                    &x
                };
                for i in 0..len {
                    let of = if *of_own { &*now } else { &before[case] };
                    let value = of[from + i] != *inverts;
                    now[at + i] = value;
                }
            }
            done[at..at + len].fill(true);
        }
        (last, before) = (own, now);
    }
    let all: Vec<_> = last.iter().map(|p| p.0.as_str()).collect();
    let text = format!(
        "library ieee; use ieee.std_logic_1164.all;
         entity top is port (a : in std_ulogic_vector(11 downto 0); b : in std_ulogic;
           y : out std_ulogic_vector(11 downto 0)); end;
         architecture rtl of top is {TYPES} {signals} begin
         {text} y <= {}; end;",
        all.join(" & ")
    );
    let ir = direct(&text);
    for (&(a, b), want) in inputs.iter().zip(before) {
        let got = bits(&ir, [("a", a), ("b", b)]);
        let want: Vec<_> = want.into_iter().rev().map(Some).collect();
        assert_eq!(got, want, "seed {seed}, a = {a}, b = {b}:\n{text}");
    }
}

#[test]
fn a_generated_network_of_parts_of_signals_connects_each_bit() {
    for seed in 0..60 {
        network(seed);
    }
}

/// Statements on variables that an input chooses between constants, with the weak values or with
/// the strong ones in their places.
fn chosen(seed: u64, is_weak: bool) -> String {
    let mut gen_ = Gen { state: seed };
    let literal = |gen_: &mut Gen, width: u32| -> String {
        let weak = (0..width).map(|_| gen_.one(&["0", "1", "L", "H"]));
        let text: String = weak.collect();
        if is_weak {
            text
        } else {
            text.replace('L', "0").replace('H', "1")
        }
    };
    let mut body = String::new();
    for _ in 0..3 {
        for x in ["x", "y"] {
            let (k, n) = (gen_.below(6), gen_.below(5));
            let [first, second] = [(); 2].map(|()| literal(&mut gen_, 4));
            let _ = match n {
                0 => writeln!(
                    body,
                    "case a({k}) is when '1' => {x} := \"{first}\"; when others => \
                     {x} := \"{second}\"; end case;"
                ),
                1 => writeln!(
                    body,
                    "if a({k}) then {x}(2 downto 1) := \"{}\"; end if;",
                    &first[..2]
                ),
                2 => writeln!(
                    body,
                    "{x} := \"{first}\" when a({k}) else \"{second}\" when b else a(3 downto 0);"
                ),
                _ => writeln!(
                    body,
                    "if a({k}) then {x} := \"{first}\"; else {x} := \"{second}\"; end if;"
                ),
            };
        }
        let plain: String = (0..4).map(|_| gen_.one(&["0", "1"])).collect();
        let masked = literal(&mut gen_, 4).replacen(['0', 'L'], "-", 1);
        let (i, j, k) = (gen_.below(4), gen_.below(4), gen_.below(8));
        for test in [
            "x = y".to_owned(),
            format!("x = \"{plain}\""),
            format!("x({i}) = y({j})"),
            format!("(x & a) /= (\"{plain}\" & a)"),
            "x(3 downto 2) & y(1 downto 0) = a(5 downto 2)".to_owned(),
            format!("std_match(x, \"{masked}\")"),
            "unsigned(x) < unsigned(y)".to_owned(),
            format!("signed(x) + signed(y) = {}", i64::try_from(k).unwrap() - 4),
            format!("(x({i}) ?= y({j})) = '1'"),
        ] {
            if gen_.below(2) == 0 {
                let _ = writeln!(
                    body,
                    "if {test} then q := q xor (q(2 downto 0) & '1'); end if;"
                );
            }
        }
        let _ = writeln!(
            body,
            "case x is when \"{plain}\" => q(0) := not q(0); when others => q := q(0) & q(3 downto 1);
             end case;
             q := q xor (to_x01(x) and y);"
        );
    }
    format!(
        "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
         entity top is port (a : in std_ulogic_vector(7 downto 0); b : in std_ulogic;
           z : out std_ulogic_vector(3 downto 0)); end;
         architecture rtl of top is begin
           process (all) variable x, y, q : std_ulogic_vector(3 downto 0); begin
             x := a(7 downto 4); y := a(3 downto 0); q := \"0101\";
             {body} z <= q;
           end process; end;"
    )
}

/// A value that the hardware chooses is the strong one of a weak constant (IEEE 1076-2008
/// 16.8.2.4.2). The test of the generated functions compares strong constants
/// with an execution.
#[test]
fn a_generated_choice_of_weak_constants_is_that_of_the_strong_ones() {
    for seed in 0..60 {
        let (weak, strong) = (chosen(seed, true), chosen(seed, false));
        let (found, want) = (direct(&weak), direct(&strong));
        for a in 0..256 {
            let inputs = [("a", a), ("b", (a ^ a >> 3) & 1)];
            let (found, want) = (bits(&found, inputs), bits(&want, inputs));
            assert_eq!(found, want, "seed {seed}, a = {a}:\n{weak}");
        }
    }
}

/// A variable or a signal that is compared once, and what it is for each value of `a`.
struct Compared {
    text: String,
    /// The elements of the left side, from the left.
    values: Vec<String>,
    /// Those of the right side.
    literal: String,
    is_equal: bool,
}

/// A comparison of `x` with a constant of any elements. `x` is a variable that an input chooses
/// between constants, or a signal that has its initial value in the bits that nothing drives.
fn compared(seed: u64) -> Compared {
    let mut gen_ = Gen { state: seed };
    let few = ["0", "1", "L", "H", "L", "H", "0", "1", "X", "-"];
    // Few of them have a metavalue.
    let kinds = if gen_.below(4) == 0 { 10 } else { 8 };
    let literal =
        |gen_: &mut Gen, n: usize| -> String { (0..n).map(|_| gen_.one(&few[..kinds])).collect() };
    let bit = |a: usize, i: usize| if a >> i & 1 == 1 { "1" } else { "0" };
    let first = literal(&mut gen_, 2);
    // Most of the time the bits are the same.
    let near = |gen_: &mut Gen, of: &str| -> String {
        let other = |c: char| match c {
            '0' => "L".to_owned(),
            'L' => "0".to_owned(),
            '1' => "H".to_owned(),
            'H' => "1".to_owned(),
            c => c.to_string(),
        };
        let all = of.chars();
        all.map(|c| match gen_.below(6) {
            0..=2 => c.to_string(),
            3 | 4 => other(c),
            _ => gen_.one(&few[..kinds]),
        })
        .collect()
    };
    let second = near(&mut gen_, &first);
    let right = near(&mut gen_, &first);
    let (i, j) = (gen_.below(2), gen_.below(2));
    let (at, other) = (usize::from(i == 0), usize::try_from(j).unwrap());
    // `value` with the element with index `i` from `part`.
    let with = |value: &str, part: &str| -> String {
        let mut all: Vec<&str> = value.split("").filter(|c| !c.is_empty()).collect();
        all[at] = part;
        all.concat()
    };
    let part = &second[..1];
    let (init, body, values): (_, _, Vec<String>) = match gen_.below(7) {
        0 => (
            "",
            format!("if a(0) then x := \"{first}\"; else x := \"{second}\"; end if;"),
            (0..4).map(|a| [&second, &first][a & 1].clone()).collect(),
        ),
        1 => (
            "",
            format!("x := \"{first}\"; if a(0) then x := \"{second}\"; end if;"),
            (0..4).map(|a| [&first, &second][a & 1].clone()).collect(),
        ),
        2 => (
            "",
            format!("x := \"{first}\"; if a(0) then x({i}) := '{part}'; end if;"),
            (0..4)
                .map(|a| {
                    if a & 1 == 1 {
                        with(&first, part)
                    } else {
                        first.clone()
                    }
                })
                .collect(),
        ),
        3 => (
            "",
            format!("x := \"{first}\"; x({i}) := a({j});"),
            (0..4).map(|a| with(&first, bit(a, other))).collect(),
        ),
        4 => (
            "",
            format!(
                "case a is when \"01\" => x := \"{first}\"; when \"10\" => x := \"{second}\";
                 when others => x := \"{first}\"; end case;"
            ),
            (0..4)
                .map(|a| {
                    if a == 2 {
                        second.clone()
                    } else {
                        first.clone()
                    }
                })
                .collect(),
        ),
        5 => (first.as_str(), String::new(), vec![first.clone(); 4]),
        _ => (
            first.as_str(),
            format!("s({i}) <= a({j});"),
            (0..4).map(|a| with(&first, bit(a, other))).collect(),
        ),
    };
    let is_equal = gen_.below(2) == 0;
    let relation = if is_equal { "=" } else { "/=" };
    let (signal, process) = if init.is_empty() {
        (
            String::new(),
            format!("{body} q := x {relation} \"{right}\";"),
        )
    } else {
        (body, format!("q := s {relation} \"{right}\";"))
    };
    let init = if init.is_empty() { "00" } else { init };
    let text = format!(
        "library ieee; use ieee.std_logic_1164.all;
         entity top is port (a : in std_ulogic_vector(1 downto 0); b : in std_ulogic;
           z : out std_ulogic); end;
         architecture rtl of top is signal s : std_ulogic_vector(1 downto 0) := \"{init}\"; begin
           {signal}
           process (all) variable x : std_ulogic_vector(1 downto 0); variable q : boolean; begin
             {process} if q then z <= '1'; else z <= '0'; end if;
           end process; end;"
    );
    Compared {
        text,
        values,
        literal: right,
        is_equal,
    }
}

/// A comparison has the value that an execution gives, or the one of the bits of the hardware
/// where that is another one (IEEE 1076-2008 16.8.2.4.2), or it is refused. A metavalue that the
/// hardware chooses can be any bit.
#[test]
fn a_generated_comparison_with_a_weak_value_has_its_value_or_is_refused() {
    let hardware = |s: &str| s.replace('L', "0").replace('H', "1");
    let mut known = 0;
    for seed in 0..60 {
        let case = compared(seed);
        let source = Source {
            library: "work",
            path: "top.vhd",
            text: &case.text,
        };
        let ir = match word(&[source], "work", "top", Options::default()) {
            Ok(found) => found.ir,
            Err(Failure::Unsupported(all)) => {
                let is_comparison = |u: &Unsupported| u.construct.starts_with("comparison ");
                assert!(all.iter().all(is_comparison), "{}\n{all:#?}", case.text);
                continue;
            }
            Err(e) => panic!("{}\n{e:#?}", case.text),
        };
        known += 1;
        for (a, value) in (0..).zip(&case.values) {
            if value.contains(['X', '-']) {
                continue;
            }
            let run = (*value == case.literal) == case.is_equal;
            let bits_of = (hardware(value) == hardware(&case.literal)) == case.is_equal;
            let found = bits(&ir, [("a", a), ("b", 0)]);
            assert!(
                found == [Some(run)] || found == [Some(bits_of)],
                "seed {seed}, a = {a}, {found:?}:\n{}",
                case.text
            );
        }
    }
    // Not all are refused.
    assert!(known > 10, "{known}");
}

/// A chain of signals of other types that hold the same number, each by conversions of the one
/// before it.
fn carried(seed: u64) -> String {
    let mut gen_ = Gen { state: seed };
    let (mut declarations, mut body) = (String::new(), String::new());
    // The number that the last signal holds.
    let mut number = gen_.one(&["n", "integer(n)", "natural(n)", "natural'(n)"]);
    for i in 0..6 {
        let s = format!("s{i}");
        let (ty, name, value, read) = match gen_.below(8) {
            0 => ("natural range 0 to 15", s.clone(), number, s),
            1 => ("integer", s.clone(), number, s),
            2 => ("integer range -20 to 15", s.clone(), number, s),
            3 => ("field", format!("{s}.x"), number, format!("{s}.x")),
            4 => ("numbers", format!("{s}(2)"), number, format!("{s}(2)")),
            5 => (
                "unsigned(3 downto 0)",
                s.clone(),
                format!("to_unsigned({number}, 4)"),
                format!("to_integer({s})"),
            ),
            6 => (
                "signed(0 to 6)",
                s.clone(),
                format!("to_signed({number}, 7)"),
                format!("to_integer({s}(2 to 6))"),
            ),
            _ => (
                "std_ulogic_vector(1 to 4)",
                s.clone(),
                format!("std_ulogic_vector(to_unsigned({number}, 4))"),
                format!("to_integer(unsigned({s}))"),
            ),
        };
        let _ = writeln!(declarations, "signal s{i} : {ty};");
        let _ = writeln!(body, "{name} <= {value};");
        number = match gen_.below(6) {
            0 => read,
            1 => format!("integer({read})"),
            2 => format!("natural({read})"),
            3 => format!("natural'({read})"),
            4 => format!("integer'(natural({read}))"),
            _ => format!("(integer({read}) + 3 - 3)"),
        };
    }
    format!(
        "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
         entity top is port (n : in natural range 0 to 15; b : in std_ulogic;
           z : out unsigned(3 downto 0)); end;
         architecture rtl of top is
           type field is record e : bit; x : natural range 0 to 31; end record;
           type numbers is array (1 to 2) of integer range -1 to 15;
           {declarations} begin {body} z <= to_unsigned({number}, 4); end;"
    )
}

#[test]
fn a_generated_chain_of_conversions_of_signals_keeps_the_number() {
    for seed in 0..60 {
        let text = carried(seed);
        let ir = direct(&text);
        for n in 0..16 {
            let want: Vec<_> = (0..4).map(|i| Some(n >> i & 1 == 1)).collect();
            assert_eq!(
                bits(&ir, [("n", n), ("b", 0)]),
                want,
                "seed {seed}:\n{text}"
            );
        }
    }
}
