//! Values that the hardware chooses among static ones with metavalues, such as an element of a
//! table, in the operations that look at the values of the type: each against an execution of the
//! same function by `downto`.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

use crate::generated::Gen;
use crate::machine::Machine;
use crate::word::{ops, refused, run, top, try_run};

const ROWS: usize = 4;

/// What the generated functions use.
const BESIDE: &str = "
    subtype vec is std_ulogic_vector(3 downto 0);
    type rom is array (natural range <>) of vec;
    type pair is record u : std_ulogic; v : vec; end record;
    type pairs is array (natural range <>) of pair;
    type cube is array (0 to 1) of rom(0 to 1);";

struct Table {
    /// The declarations of the function.
    declarations: String,
    body: String,
    /// The type and the number of bits of the result.
    is_wide: bool,
}

impl Table {
    fn new(gen_: &mut Gen) -> Self {
        let (last, is_wide) = last(gen_);
        let change = gen_.one(&[
            "",
            "",
            "",
            "",
            "v := not v;",
            "v := v and a;",
            "v := v or b;",
            "v := v xor b;",
            "v := std_ulogic_vector(unsigned(v) + unsigned(a));",
            "v := std_ulogic_vector(-signed(v));",
            "v := std_ulogic_vector(abs signed(v));",
            "v := std_ulogic_vector(signed(v) mod signed(a or \"0001\"));",
            "v := std_ulogic_vector(unsigned(v) / (m + 1));",
            "v := std_ulogic_vector(resize(unsigned(v) * unsigned(b), 4));",
            "v(1 downto 0) := std_ulogic_vector(unsigned(v(1 downto 0)) + 1);",
            "v := std_ulogic_vector(shift_left(unsigned(v), m));",
            "v := std_ulogic_vector(shift_right(signed(v), m));",
            "v := std_ulogic_vector(rotate_left(unsigned(v), m));",
            "if b(0) = '1' then v := a; end if;",
            "v(m) := b(0);",
            "v(2) := b(0);",
            "v := std_ulogic_vector(resize(signed(v(2 downto 0)), 4));",
            "v := v(0) & v(3 downto 1);",
            "v := a and v;",
            "v := b or v;",
            "v(m) := v(0);",
            "v := std_ulogic_vector(resize(unsigned(v(2 downto 0)), 4));",
        ]);
        // A weak value is the strong one in the hardware, and the predefined relations tell them
        // apart.
        let mut cells = vec!["0", "1", "0", "1", "0", "1", "-", "X", "-"];
        if !matches!(gen_.below(3), 0) {
            cells = vec!["0", "1", "0", "1", "0", "1", "0", "1", "-"];
        } else if gen_.below(2) == 0 {
            cells.extend(["U", "Z", "W"]);
        }
        // The body of `mod` compares a sign with `'1'`.
        if last.contains("-- strong") && !change.contains(" mod ") {
            cells.extend(["L", "H"]);
        }
        let mut row = || -> String { (0..4).map(|_| gen_.one(&cells)).collect() };
        let (one, two): (Vec<String>, Vec<String>) = (0..ROWS).map(|_| (row(), row())).unzip();
        let quoted = |rows: &[String]| format!("(\"{}\")", rows.join("\", \""));
        let declarations = format!(
            "constant k : rom(0 to 3) := {};
             constant k2 : rom(3 downto 0) := {};
             constant flat : std_ulogic_vector(0 to 15) := \"{}\";
             constant p : pairs(0 to 3) := (('-', \"{}\"), ('0', \"{}\"), ('1', \"{}\"), \
               ('X', \"{}\"));
             constant c : cube := ((\"{}\", \"{}\"), (\"{}\", \"{}\"));
             function pick(n : natural) return std_ulogic_vector is begin
               case n is when 0 => return \"{}\"; when 1 => return \"{}\";
                 when 2 => return \"{}\"; when others => return \"{}\"; end case;
             end;
             variable v, w, x : vec; variable t : rom(0 to 3); variable r : std_ulogic;
             variable o : std_ulogic_vector(3 downto 0);",
            quoted(&one),
            quoted(&two),
            two.concat(),
            one[0],
            two[1],
            one[2],
            two[3],
            one[1],
            two[0],
            two[2],
            one[3],
            two[0],
            one[1],
            one[3],
            two[1],
        );
        let source = |gen_: &mut Gen| {
            gen_.one(&[
                "k(n)",
                "k(n)",
                "k2(n)",
                "flat(4 * n to 4 * n + 3)",
                "flat(3 * n + m to 3 * n + m + 3)",
                "p(n).v",
                "c(n mod 2)(m mod 2)",
                "pick(n)",
                "pick(n)",
                "k(n)(3 downto 2) & k2(m)(1 downto 0)",
                "a(1 downto 0) & k(n)(2 downto 1)",
                "t(n)",
            ])
        };
        let (first, second) = (source(gen_), source(gen_));
        let body = format!(
            "t := k; t(m) := b; r := '0'; o := \"0000\"; v := {first}; w := {second}; x := a;
             {change}
             {last}
"
        );
        Self {
            declarations,
            body,
            is_wide,
        }
    }

    fn function(&self) -> String {
        let (ty, out) = if self.is_wide {
            ("std_ulogic_vector", "o")
        } else {
            ("std_ulogic", "r")
        };
        format!(
            "{BESIDE} function f(a, b : vec; n, m : natural) return {ty} is {}
             begin {} return {out}; end;",
            self.declarations, self.body
        )
    }
}

/// The last operation, and whether its result is a vector. Those with the mark `strong` give the
/// same for a weak value as for the strong one.
fn last(gen_: &mut Gen) -> (String, bool) {
    let condition = match gen_.below(5) {
        0 => gen_.one(&[
            "v = a",
            "v /= a",
            "a = v",
            "v = w",
            "v(m) = a(0)",
            "v(3) = b(1)",
        ]),
        1 => gen_.one(&[
            "std_match(v, a) -- strong",
            "std_match(a, v) -- strong",
            "std_match(v, w) -- strong",
            "std_match(v(m), a(0)) -- strong",
            "std_match(v, \"1--0\") -- strong",
            "not std_match(v, a) -- strong",
        ]),
        2 => gen_.one(&[
            "is_x(v) -- strong",
            "is_x(v(1)) -- strong",
            "is_x(v & a) -- strong",
            "v(m) -- strong",
            "(and v) = '1' -- strong",
            "(or v) = '0' -- strong",
            "(xor v) = '1' -- strong",
            "(v ?= a) = '1' -- strong",
            "(v ?/= a) = '1' -- strong",
        ]),
        3 => gen_.one(&[
            "unsigned(v) = unsigned(a) -- strong",
            "unsigned(v) /= unsigned(a) -- strong",
            "signed(v) < signed(a) -- strong",
            "unsigned(a) <= unsigned(v) -- strong",
            "unsigned(v) > unsigned(w) -- strong",
            "signed(v) >= 2 -- strong",
            "unsigned(v) = m -- strong",
            "to_integer(unsigned(v)) = m -- strong",
            "to_integer(signed(v)) < 3 -- strong",
            "v < a",
            "(unsigned(v) ?< unsigned(a)) = '1' -- strong",
            "maximum(unsigned(v), unsigned(a)) = 7 -- strong",
        ]),
        _ => {
            let all = gen_.one(&[
                "case v is when \"0000\" | \"1010\" => r := '1'; when \"0101\" => r := b(0);
                     when others => r := b(1); end case;",
                "case v is when \"1111\" => r := '1'; when others => null; end case;",
                "case v(1) is when '1' => r := b(0); when '0' => r := b(1);
                     when others => r := b(2); end case;",
                "o := to_x01(v); -- strong",
                "o := v; -- strong",
                "o := std_ulogic_vector(unsigned(v) + 1); -- strong",
                "o := v or a; -- strong",
                "o := x; if v = w then o := b; end if;",
            ]);
            let is_wide = all.starts_with('o');
            return (all, is_wide);
        }
    };
    let (condition, mark) = condition.split_once(" --").unwrap_or((&condition, ""));
    let mark = if mark.is_empty() { "" } else { "-- strong" };
    (
        format!("if {condition} then r := '1'; end if; {mark}\n"),
        false,
    )
}

/// The value of `f` for some inputs in the circuit and in an execution. Gives whether the circuit
/// was not refused.
fn check(seed: u64) -> Result<(), String> {
    let mut gen_ = Gen { state: seed };
    let table = Table::new(&mut gen_);
    let function = table.function();
    let (out, width) = if table.is_wide {
        ("std_ulogic_vector(3 downto 0)", 4)
    } else {
        ("std_ulogic", 1)
    };
    let text = top(
        &format!(
            "a, b : in std_ulogic_vector(3 downto 0); n, m : in natural range 0 to 3; q : out {out}"
        ),
        &function,
        "q <= f(a, b, n, m);",
    );
    let inputs: Vec<[u64; 4]> = (0..40)
        .map(|_| [16, 16, 4, 4].map(|n| gen_.below(n)))
        .filter(|[.., n, m]| !function.contains("flat(3 * n") || 3 * n + m <= 12)
        .collect();
    // The execution gives each element as two bits: whether it is a metavalue, and its value.
    let mut calls = String::new();
    for [a, b, n, m] in &inputs {
        let _ = write!(calls, " & g(f(\"{a:04b}\", \"{b:04b}\", {n}, {m}))");
    }
    let all = inputs.len() * width * 2;
    let ports = format!("q : out std_ulogic_vector(0 to {})", all - 1);
    let execution = top(
        &ports,
        &format!(
            "{function}
             function g(x : std_ulogic) return std_ulogic_vector is begin
               if is_x(x) then return \"10\"; elsif to_x01(x) = '1' then return \"01\";
               end if; return \"00\"; end;
             function g(x : std_ulogic_vector) return std_ulogic_vector is
               variable r : std_ulogic_vector(0 to 2 * x'length - 1); variable i : natural := 0;
             begin for j in x'range loop r(i to i + 1) := g(x(j)); i := i + 2; end loop;
               return r; end;
             constant all_of : std_ulogic_vector(0 to {}) := {};",
            all - 1,
            calls.trim_start_matches(" & ")
        ),
        "q <= all_of;",
    );
    let Ok(found) = try_run("top", &text) else {
        return Err(refused(&text, "top").join("; "));
    };
    let executed = run("top", &execution);
    let mut want = Machine::new(&executed.ir).bits("q");
    want.reverse();
    let mut machine = Machine::new(&found.ir);
    for (inputs, want) in inputs.iter().zip(want.chunks(2 * width)) {
        for (name, value) in ["a", "b", "n", "m"].iter().zip(inputs) {
            machine.set(name, *value);
        }
        machine.step();
        let mut got = machine.bits("q");
        got.reverse();
        for (got, want) in got.iter().zip(want.chunks(2)) {
            // A metavalue that is assigned is free.
            if want[0] == Some(false) {
                assert_eq!(*got, want[1], "seed {seed}, a b n m = {inputs:?}\n{text}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_generated_table_with_metavalues_is_read_by_their_values() {
    let mut refusals = Vec::new();
    for seed in 0..200 {
        if let Err(why) = check(seed) {
            refusals.push(why);
        }
    }
    // Each of them needs to know which metavalue it is, or has an error for one.
    let known = [
        "order of a value that can be a metavalue",
        "minimum or maximum of a value that can be a metavalue",
        "comparison of two values that can have the same metavalue",
        "matching relation with a value that can be a metavalue other than '-'",
        "strength conversion of a value that can be a metavalue",
        "'Z' where no three-state driver is",
    ];
    for why in &refusals {
        assert!(known.iter().any(|k| why.starts_with(k)), "{why}");
    }
    assert!(refusals.len() < 40, "{} {refusals:#?}", refusals.len());
}

const ROM: &str = "type rom is array (natural range <>) of std_ulogic_vector(1 downto 0);
    constant k : rom(0 to 1) := (\"1-\", \"00\"); constant x : rom(0 to 1) := (\"1X\", \"00\");
    constant y : rom(0 to 1) := (\"10\", \"-1\");
    constant z : rom(0 to 1) := (\"1-\", \"1X\"); constant sure : rom(0 to 1) := (\"10\", \"01\");
    constant t : rom(0 to 1) := (\"1-\", \"10\"); constant w : rom(0 to 1) := (\"UU\", \"00\");
    constant flat : std_ulogic_vector(0 to 3) := \"1-00\";
    function pick(n : natural) return std_ulogic_vector is begin
      if n = 0 then return \"1-\"; end if; return \"00\"; end;
    function put(n : natural) return std_ulogic_vector is
      variable v : std_ulogic_vector(1 downto 0) := \"00\";
    begin v(n) := k(n)(0); return v; end;";
const PORTS: &str = "a : in std_ulogic_vector(1 downto 0); n, m : in natural range 0 to 1;
    q : out std_ulogic; v : out std_ulogic_vector(1 downto 0)";

/// The values of `condition` for `a` from 0 to 3, with `n` 0 and then 1, and `m` 0.
fn truth(condition: &str) -> String {
    let body = format!("v <= a; q <= '1' when {condition} else '0';");
    let found = run("top", &top(PORTS, ROM, &body));
    let mut machine = Machine::new(&found.ir);
    let mut out = String::new();
    for n in 0..2 {
        for a in 0..4 {
            machine.set("a", a);
            machine.set("n", n);
            machine.step();
            out.push(match *machine.bits("q") {
                [Some(true)] => '1',
                [Some(false)] => '0',
                _ => '?',
            });
        }
    }
    out
}

/// `'-'` is equal to neither `'0'` nor `'1'` and matches both (IEEE 1076-2008 9.2.3, 16.8.3).
#[test]
fn a_comparison_looks_at_the_metavalue_of_a_table() {
    for (condition, want) in [
        ("std_match(a, k(n))", "00111000"),
        ("std_match(k(n), a)", "00111000"),
        ("(a ?= k(n)) = '1'", "00111000"),
        ("(a ?/= k(n)) = '1'", "11000111"),
        ("a = k(n)", "00001000"),
        ("a /= k(n)", "11110111"),
        ("is_x(k(n))", "11110000"),
        ("is_x(k(n)(1))", "00000000"),
        ("a(0) = k(0)(n)", "00000101"),
        ("std_match(a, flat(2 * n to 2 * n + 1))", "00111000"),
        ("a = flat(2 * n to 2 * n + 1)", "00001000"),
        ("std_match(a, pick(n))", "00111000"),
        ("a = pick(n)", "00001000"),
        ("is_x(pick(n))", "11110000"),
        // The bodies give false for a metavalue, and 0 in `to_integer`.
        ("unsigned(a) = unsigned(k(n))", "00001000"),
        ("unsigned(a) /= unsigned(k(n))", "11110111"),
        ("unsigned(a) >= unsigned(k(n))", "00001111"),
        ("to_integer(unsigned(k(n))) = unsigned(a)", "10001000"),
        ("std_match(a, x(n))", "00001000"),
        // `'0' and '-'` is `'0'`, and `'-' + 1` is `'X'` everywhere.
        ("(k(n) and \"10\") = a", "00101000"),
        ("(k(n) and a) = \"00\"", "10001111"),
        ("is_x(std_ulogic_vector(unsigned(k(n)) + 1))", "11110000"),
        (
            "is_x(std_ulogic_vector(signed(flat(2 * n to 2 * n + 1)) * signed(a)))",
            "11110000",
        ),
        (
            "std_match(std_ulogic_vector(abs signed(y(n))), a)",
            "00100000",
        ),
        (
            "std_match(std_ulogic_vector(unsigned(y(n)) / 1), a)",
            "00100000",
        ),
        (
            "std_match(std_ulogic_vector(signed(y(n)) mod \"01\"), a)",
            "10000000",
        ),
        ("k(n) = k(n)", "11111111"),
        ("k(n) = y(n)", "00000000"),
        ("k(n) = x(n)", "00001111"),
        ("t(n) = t(1 - n)", "00000000"),
        ("(a and k(n)) = \"00\"", "10001111"),
        ("(unsigned(a) ?= unsigned(k(n))) = '1'", "00111000"),
        ("(unsigned(a) ?/= unsigned(k(n))) = '1'", "11000111"),
        ("is_x(put(n))", "11110000"),
        // A static metavalue at the same place, but another one.
        ("k(n) = \"1X\"", "00000000"),
        ("k(n) /= \"1X\"", "11111111"),
        (
            "to_integer(unsigned(k(n))) < to_integer(unsigned(a))",
            "01110111",
        ),
        // The place of the metavalue moves with the elements.
        ("is_x(resize(unsigned(k(n)), 3)(0))", "11110000"),
        ("is_x(resize(unsigned(y(n)), 3)(2))", "00000000"),
        ("is_x(resize(signed(y(n)), 3)(2))", "00001111"),
        ("is_x(shift_left(unsigned(k(n)), 1 - n)(1))", "11110000"),
        ("is_x(shift_left(unsigned(k(n)), 1 - n)(0))", "00000000"),
    ] {
        assert_eq!(truth(condition), want, "{condition}");
    }
}

/// A choice of a plain case is compared like `=`, and that of a matching case like `?=`
/// (IEEE 1076-2008 10.9).
#[test]
fn a_case_on_a_table_looks_at_its_metavalues() {
    let run = |body: &str| {
        let body = format!("process (all) begin v <= a; {body} end process;");
        let found = run("top", &top(PORTS, ROM, &body));
        let mut machine = Machine::new(&found.ir);
        [0, 1].map(|n| {
            machine.set("n", n);
            machine.step();
            machine.get("q")
        })
    };
    let plain = |choice: &str| {
        run(&format!(
            "case k(n) is when {choice} => q <= '1'; when others => q <= '0'; end case;"
        ))
    };
    assert_eq!(plain("\"10\" | \"11\""), [0, 0]);
    assert_eq!(plain("\"00\""), [0, 1]);
    assert_eq!(
        run(
            "case k(n) is when \"10\" | \"11\" => q <= '0'; when \"00\" => q <= '0'; \
             when others => q <= '1'; end case;"
        ),
        [1, 0]
    );
    assert_eq!(
        run("case? x(n) is when \"1-\" => q <= '1'; when others => q <= '0'; end case?;"),
        [1, 0]
    );
    assert_eq!(
        run("case? x(n) is when \"-1\" | \"-0\" => q <= '1'; when others => q <= '0'; end case?;"),
        [0, 1]
    );
}

/// A metavalue of a table that is assigned is free, and a table without one has no more logic than
/// its element (IEEE 1076-2008 16.8.2.4.9).
#[test]
fn a_metavalue_that_is_assigned_stays_free() {
    let text = |body: &str| {
        let beside = format!("{ROM} signal s : std_ulogic_vector(1 downto 0);");
        ops(&run("top", &top(PORTS, &beside, body)).ir).join("\n")
    };
    let free = text("s <= k(n); v <= k(n); q <= '1' when s = a else '0';");
    assert!(!free.contains("and") && !free.contains("orr"), "{free}");
    assert!(free.contains("undef"), "{free}");
    let plain = text("v <= a; q <= '1' when sure(n) = a else '0';");
    assert!(!plain.contains("and") && !plain.contains("orr"), "{plain}");
}

#[test]
fn an_operation_without_a_form_for_a_metavalue_is_refused() {
    for (body, want) in [
        (
            "q <= '1' when a < k(n) else '0';",
            "order of a value that can be a metavalue @ a < k(n)",
        ),
        (
            "q <= unsigned(a) ?< unsigned(k(n));",
            "order of a value that can be a metavalue @ unsigned(a) ?< unsigned(k(n))",
        ),
        (
            "q <= a ?= x(n);",
            "matching relation with a value that can be a metavalue other than '-' @ a ?= x(n)",
        ),
        (
            "q <= '1' when k(n) = z(m) else '0';",
            "comparison of two values that can have the same metavalue @ k(n) = z(m)",
        ),
        (
            "q <= '1' when k(n) = \"1-\" else '0';",
            "comparison of two values that can have the same metavalue @ k(n) = \"1-\"",
        ),
        (
            // `not 'U'` is `'U'`.
            "q <= '1' when (not w(n)) = w(n) else '0';",
            "comparison of two values that can have the same metavalue @ (not w(n)) = w(n)",
        ),
        (
            "v <= to_x01(k(n));",
            "strength conversion of a value that can be a metavalue @ to_x01(k(n))",
        ),
        (
            "v <= to_stdulogicvector(to_bitvector(k(n)));",
            "strength conversion of a value that can be a metavalue @ to_bitvector(k(n))",
        ),
        (
            "v <= std_ulogic_vector(maximum(unsigned(a), unsigned(k(n))));",
            "minimum or maximum of a value that can be a metavalue \
             @ maximum(unsigned(a), unsigned(k(n)))",
        ),
        (
            "v <= std_ulogic_vector(abs ('0' & signed(k(n))(0 downto 0)));",
            "\"abs\" of a value that can be a metavalue @ abs ('0' & signed(k(n))(0 downto 0))",
        ),
        (
            "process (all) begin case k(n) is when \"1-\" => q <= '1'; \
             when others => q <= '0'; end case; end process;",
            "choice with a metavalue for a value that can be one \
             @ case k(n) is when \"1-\" => q <= '1'; when others => q <= '0'; end case;",
        ),
    ] {
        assert_eq!(refused(&top(PORTS, ROM, body), "top"), [want], "{body}");
    }
    // `'X'` stays `'X'`.
    run("top", &top(PORTS, ROM, "v <= to_x01(x(n));"));
}
