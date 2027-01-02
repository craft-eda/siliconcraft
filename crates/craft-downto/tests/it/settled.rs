//! Processes that read a variable before they assign it: the items have the values that the process
//! gives once it has run again for the same signals until nothing changes, and a warning says so.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::fmt::Write as _;

use craft_downto::{Failure, Finding, Options, Severity, Source, word};

use crate::generated::Gen;
use crate::machine::Machine;
use crate::word::{ops, refused, run, top, try_run};

/// The code and the severity of each finding, with the texts of its places in `text`.
fn shown<'a>(findings: &[Finding], text: &'a str) -> Vec<(&'static str, Severity, Vec<&'a str>)> {
    let one = |f: &Finding| {
        let d = &f.diagnostic;
        let places = std::iter::once(&d.span).chain(d.related.iter().map(|(at, _)| at));
        let places = places.map(|at| &text[at.range.clone()]).collect();
        (d.code, d.severity, places)
    };
    findings.iter().map(one).collect()
}

/// A design in which `q` reads two variables of the run before, and a register stores it.
fn chain() -> String {
    top(
        "c, a, b : in std_ulogic; q, r, o : out std_ulogic",
        "signal s : std_ulogic;",
        "process (all) variable v, w : std_ulogic; begin
           s <= v; v := w xor b; w := a and b; r <= w; end process;
         q <= s; process (c) begin if rising_edge(c) then o <= s; end if; end process;",
    )
}

#[test]
fn a_variable_that_is_read_early_has_its_settled_value_and_one_warning() {
    let text = chain();
    let found = run("top", &text);
    let early = |read, assigned| ("DT0922", Severity::Warning, vec![read, assigned]);
    assert_eq!(
        shown(&found.findings, &text),
        [early("v", "v := w xor b;"), early("w", "w := a and b;")]
    );
    assert_eq!(found.notes, []);
    // The ops of the process in the order in which the values are needed.
    let sorted = text
        .replace("s <= v; v := w xor b; w := a and b;", "")
        .replace("r <= w;", "w := a and b; v := w xor b; s <= v; r <= w;");
    let sorted = run("top", &sorted);
    assert_eq!(sorted.findings, []);
    assert_eq!(ops(&found.ir), ops(&sorted.ir));
}

#[test]
fn the_strict_mode_has_an_error_for_a_variable_that_is_read_early() {
    let text = chain();
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let strict = Options {
        relaxed: false,
        ..Options::default()
    };
    let refused = word(&[source], "work", "top", strict).unwrap_err();
    assert_eq!(refused.findings, []);
    let Failure::Sources(findings) = refused.failure else {
        panic!("{:#?}", refused.failure);
    };
    let early = |read, assigned| ("DT0922", Severity::Error, vec![read, assigned]);
    assert_eq!(
        shown(&findings, &text),
        [early("v", "v := w xor b;"), early("w", "w := a and b;")]
    );
}

/// One process that has no settled value is refused, and the warnings on the other one are beside
/// the refusal.
#[test]
fn a_variable_without_a_settled_value_is_refused() {
    let text = top(
        "a, b : in std_ulogic; q, o : out std_ulogic",
        "",
        "process (all) variable v : std_ulogic; begin q <= v; v := a; end process;
         process (all) variable v : std_ulogic; begin o <= v; v := v xor b; end process;",
    );
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let found = word(&[source], "work", "top", Options::default()).unwrap_err();
    assert_eq!(
        shown(&found.findings, &text),
        [("DT0922", Severity::Warning, vec!["v", "v := a;"])]
    );
    let all = refused(&text, "top");
    assert_eq!(all.len(), 1, "{all:#?}");
    assert!(all[0].contains("(DT0714)"), "{all:#?}");
}

const COUNT: usize = 5;

/// Statements that give each variable a value from the inputs and from variables with a larger
/// number, in any order. So some read a variable before its assignment, and nothing goes round.
struct Process<'a> {
    gen_: &'a mut Gen,
}

impl Process<'_> {
    fn one(&mut self, of: &[&str]) -> String {
        of[usize::try_from(self.gen_.below(of.len() as u64)).unwrap()].to_owned()
    }

    /// Four bits that a variable with a number below `from` can have.
    fn leaf(&mut self, from: usize) -> String {
        let all = (from..COUNT).map(|i| format!("v{i}"));
        let all: Vec<String> = all.chain(["a".to_owned(), "b".to_owned()]).collect();
        all[usize::try_from(self.gen_.below(all.len() as u64)).unwrap()].clone()
    }

    fn value(&mut self, from: usize) -> String {
        let form = self.one(&[
            "X",
            "X and Y",
            "X xor Y",
            "not X",
            "X(1 downto 0) & Y(3 downto 2)",
            "std_ulogic_vector(unsigned(X) + unsigned(Y))",
            "X(n) & Y(2 downto 0)",
            "(others => X(n))",
            "(3 => X(0), others => Y(3))",
        ]);
        let (x, y) = (self.leaf(from), self.leaf(from));
        form.replace('X', &x).replace('Y', &y)
    }

    fn condition(&mut self, from: usize) -> String {
        let form = self.one(&["s = '1'", "X(n) = '1'", "X = Y", "n > 1", "X(2) = '0'"]);
        let (x, y) = (self.leaf(from), self.leaf(from));
        form.replace('X', &x).replace('Y', &y)
    }

    /// An assignment of all of `to` with the sign `put`, and maybe others of its parts.
    fn assignment(&mut self, to: &str, put: &str, from: usize) -> String {
        let (x, y) = (self.value(from), self.value(from));
        let condition = self.condition(from);
        let mut text = match self.gen_.below(4) {
            0 => format!("if {condition} then {to} {put} {x}; else {to} {put} {y}; end if;"),
            1 => format!(
                "case n is when 0 | 2 => {to} {put} {x}; when others => {to} {put} {y}; end case;"
            ),
            2 => format!("{to} {put} {x}; if {condition} then {to} {put} {y}; end if;"),
            _ => format!("{to} {put} {x};"),
        };
        let leaf = self.leaf(from);
        text += &self
            .one(&[
                "",
                "",
                "TO(n) PUT X(1);",
                "TO(n mod 3 + 1 downto n mod 3) PUT X(2 downto 1);",
                "TO(2 downto 1) PUT X(3 downto 2);",
            ])
            .replace("TO", to)
            .replace("PUT", put)
            .replace('X', &leaf);
        text + "\n"
    }

    fn body(&mut self) -> String {
        let mut all: Vec<String> = (0..COUNT)
            .map(|i| self.assignment(&format!("v{i}"), ":=", i + 1))
            .collect();
        for to in ["p", "q"] {
            all.push(self.assignment(to, "<=", 0));
        }
        for i in (1..all.len()).rev() {
            all.swap(i, usize::try_from(self.gen_.below(i as u64 + 1)).unwrap());
        }
        all.concat()
    }
}

/// Runs the design of `seed`, and gives how many variables it reads early; `None` if it is refused.
fn check(seed: u64) -> Option<usize> {
    let mut gen_ = Gen { state: seed };
    let body = Process { gen_: &mut gen_ }.body();
    let names: Vec<String> = (0..COUNT).map(|i| format!("v{i}")).collect();
    let variables = format!(
        "variable {} : std_ulogic_vector(3 downto 0) := \"0101\";\n",
        names.join(", ")
    );
    let text = top(
        "a, b : in std_ulogic_vector(3 downto 0); n : in natural range 0 to 3; s : in std_ulogic;
         p, q : out std_ulogic_vector(3 downto 0)",
        "",
        &format!("process (all)\n{variables}begin\n{body}end process;"),
    );
    let found = match try_run("top", &text) {
        Ok(_) => run("top", &text),
        Err(Failure::Unsupported(all)) => {
            assert!(
                all.iter().all(|u| u.construct.contains("(DT0714)")),
                "seed {seed}\n{text}\n{all:#?}"
            );
            return None;
        }
        Err(e) => panic!("seed {seed}\n{text}\n{e:#?}"),
    };
    let warnings = shown(&found.findings, &text);
    for (i, (code, severity, places)) in warnings.iter().enumerate() {
        assert_eq!((*code, *severity), ("DT0922", Severity::Warning), "{text}");
        assert!(
            warnings[..i]
                .iter()
                .all(|(.., before)| before[0] != places[0]),
            "seed {seed}: two warnings for a variable\n{text}"
        );
    }

    let function = format!(
        "function f(a, b : std_ulogic_vector(3 downto 0); n : natural; s : std_ulogic)
           return std_ulogic_vector is {variables} variable p, q : std_ulogic_vector(3 downto 0);
         begin for run in 0 to {COUNT} loop {} end loop; return p & q; end;",
        body.replace("<=", ":=")
    );
    let inputs: Vec<[u64; 4]> = (0..24)
        .map(|_| [16, 16, 4, 2].map(|n| gen_.below(n)))
        .collect();
    let mut calls = String::new();
    for [a, b, n, s] in &inputs {
        let _ = write!(calls, " & f(\"{a:04b}\", \"{b:04b}\", {n}, '{s}')");
    }
    let last = inputs.len() * 8 - 1;
    let execution = top(
        &format!("o : out std_ulogic_vector({last} downto 0)"),
        &format!(
            "{function} constant all_of : std_ulogic_vector({last} downto 0) := {};",
            calls.trim_start_matches(" & ")
        ),
        "o <= all_of;",
    );
    let mut want = Machine::new(&run("top", &execution).ir).bits("o");
    want.reverse();
    let mut machine = Machine::new(&found.ir);
    for (inputs, want) in inputs.iter().zip(want.chunks(8)) {
        for (name, value) in ["a", "b", "n", "s"].iter().zip(inputs) {
            machine.set(name, *value);
        }
        machine.step();
        let mut got = [machine.bits("q"), machine.bits("p")].concat();
        got.reverse();
        assert_eq!(got, want, "seed {seed}, a b n s = {inputs:?}\n{text}");
    }
    Some(warnings.len())
}

#[test]
fn a_generated_process_has_the_values_that_it_settles_to() {
    let all: Vec<usize> = (0..150).filter_map(check).collect();

    let early = all.iter().filter(|count| **count > 0).count();
    assert!(all.len() > 120 && early > 80, "{} {early}", all.len());
}
