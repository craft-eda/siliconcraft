//! Word IR from the word stage of `downto`: modules, ports, names, places, signals and the forms
//! of expressions, what is refused, and the recorded Word IR of `sc-frontend` by simulation.
//! `meaning.rs` checks the operators.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use sc_downto::{Elaborated, Failure, Note, NoteKind, Options, Source, exchange, word};
use sc_frontend::lower::{LowerOptions, lower};
use sc_word::{VerifyOptions, WordIr};
use std::fmt::Write as _;
use std::path::Path;

use crate::meaning::bits;
use crate::sim::{Difference, compare};

pub(crate) const HEAD: &str =
    "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;\n";

pub(crate) fn try_run(name: &str, text: &str) -> Result<Elaborated, Failure> {
    let path = format!("{name}.vhd");
    let source = Source {
        library: "work",
        path: &path,
        text,
    };
    word(&[source], "work", name, Options::default())
}

/// The Word IR of `text`, which the verifier accepts.
pub(crate) fn run(name: &str, text: &str) -> Elaborated {
    let found = try_run(name, text).unwrap_or_else(|e| panic!("{text}\n{e:#?}"));
    let regions = sc_db::Design::new().dp_regions.clone();
    let report = sc_word::verify(&found.ir, &regions, &VerifyOptions::structural(0));
    let text: String = print(&found.ir).chars().take(5000).collect();
    assert!(report.is_ok(), "{text}\n{:#?}", report.diags);
    // The select of every `onehot_mux` is proved.
    assert!(report.assumed.is_empty(), "{text}");
    found
}

pub(crate) fn print(ir: &WordIr) -> String {
    sc_word::print(ir, &sc_db::Design::new())
}

/// The ops of the one module without their places.
pub(crate) fn ops(ir: &WordIr) -> Vec<String> {
    let text = print(ir);
    text.lines()
        .filter(|l| l.starts_with("  "))
        .map(|l| l.split(" loc ").next().unwrap_or(l).trim().to_owned())
        .collect()
}

/// An entity with these ports and this architecture.
pub(crate) fn top(ports: &str, declarations: &str, body: &str) -> String {
    format!(
        "{HEAD}entity top is port ({ports}); end;
         architecture rtl of top is {declarations} begin {body} end;"
    )
}

pub(crate) fn of_frontend(path: &str) -> String {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR").expect("the test runs under cargo");
    let path = Path::new(&dir).join("../sc-frontend/tests").join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub(crate) fn golden(name: &str) -> WordIr {
    let text = of_frontend(&format!("vhdl_word/{name}.word"));
    let mut db = sc_db::Db::new();
    sc_word::parse(&text, name, &mut db.begin()).unwrap().0
}

pub(crate) fn same(golden: &WordIr, found: &WordIr) {
    let last = |ir: &WordIr| *ir.modules().last().unwrap();
    let all = compare(golden, last(golden), found, last(found));
    assert!(all.compared > 0);
    let want = Difference {
        compared: all.compared,
        ..Difference::default()
    };
    assert_eq!(all, want, "{}", print(found));
}

#[test]
fn a_recorded_case_has_the_same_outputs() {
    for name in [
        "alu_numeric_std",
        "case_match",
        "counter",
        "for_generate",
        "ignored_assert_after",
        "subprograms",
    ] {
        let found = run(name, &of_frontend(&format!("vhdl/{name}.vhd")));
        same(&golden(name), &found.ir);
    }
}

/// The rule for the signals that a concurrent assignment waits for goes into the expressions of an
/// indexed name, but not into those in the prefix of a selected name (IEEE 1076-2008 10.2), so
/// `downto` refuses `rdata <= mem(i).data;`. With a signal for the element the rest is compared.
#[test]
fn the_recorded_memory_of_records_has_the_same_outputs() {
    let name = "records_arrays";
    let text = of_frontend(&format!("vhdl/{name}.vhd"));
    let read = "rdata <= mem(to_integer(unsigned(raddr))).data;";
    let all = refused(&text, name);
    let want = "the process does not wait for raddr (DT0713) @ unsigned(raddr)";
    assert_eq!(all, [want]);
    let text = text
        .replace(
            read,
            "row <= mem(to_integer(unsigned(raddr))); rdata <= row.data;",
        )
        .replace(
            "signal mem : mem_t;",
            "signal mem : mem_t; signal row : entry_t;",
        );
    same(&golden(name), &run(name, &text).ir);
}

/// The names and the values are those of the path through the exchange.
#[test]
fn both_paths_give_the_same_ports_and_values() {
    let package = "package p is
           type pair is record x : std_ulogic; n : unsigned(3 downto 0); end record;
           type pairs is array (1 downto 0) of pair;
           type rows is array (1 to 3) of std_ulogic_vector(0 to 2);
           type colour is (red, green, blue);
         end;";
    for (ports, body) in [
        (
            "a : in pairs; \\B c\\ : in rows; one : in std_ulogic_vector(5 to 5); q : out pairs;
             r : out rows; o : buffer std_ulogic_vector(5 to 5)",
            "q <= (a(0), a(1)); r <= (\\B c\\(3), \\B c\\(1), others => \"010\"); o <= not one;",
        ),
        (
            "a, b : in pair; i : in natural range 1 to 3; r : in rows; e : in colour;
             q : out boolean; v : out std_ulogic_vector(0 to 2); w : out std_ulogic; c : out colour",
            "q <= a = b or e > red; v <= r(i); w <= r(2)(i - 1);
             c <= blue when e = red else green when i = 2 else e;",
        ),
        (
            "n : in integer range -5 to 4; u : in unsigned(2 downto 0); k : out integer range -9 to 9;
             m : out natural; b : out bit_vector(0 to 3)",
            "k <= n * 2 when u(0) else abs n; m <= to_integer(u) mod 3 + 4;
             b <= \"0011\" when u > 5 else \"0110\";",
        ),
    ] {
        let text = format!(
            "{HEAD}{package} {HEAD}use work.p.all; entity top is port ({ports}); end;
             architecture rtl of top is begin {body} end;"
        );
        let source = Source {
            library: "work",
            path: "top.vhd",
            text: &text,
        };
        let ex = exchange(&[source], "work", "top", Options::default()).unwrap();
        let ex = lower(&ex, &LowerOptions::defaults(), None).unwrap();
        same(&ex.ir, &run("top", &text).ir);
    }
}

#[test]
fn a_port_has_a_name_for_each_packed_part() {
    let text = format!(
        "{HEAD}package p is
           type pair is record x : std_ulogic; n : unsigned(3 downto 0); end record;
           type pairs is array (1 downto 0) of pair;
           type rows is array (1 to 2, 0 to 0) of bit;
           type colour is (red, green, blue);
         end;
         {HEAD}use work.p.all;
         entity top is port (a : in pairs; \\B c\\ : in rows; one : in bit_vector(5 to 5);
           none : in bit_vector(0 downto 1); n : in integer range -4 to 9; e : in colour;
           q : out pairs; r : out rows; o : buffer bit_vector(5 to 5)); end;
         architecture rtl of top is begin q <= a; r <= \\B c\\; o <= one; end;"
    );
    let found = run("top", &text);
    assert_eq!(
        ops(&found.ir),
        [
            "%0 = input \"a[1].x\" : i1",
            "%1 = input \"a[1].n\" : i4",
            "%2 = input \"a[0].x\" : i1",
            "%3 = input \"a[0].n\" : i4",
            "%4 = input \"\\\\B c\\\\[1][0]\" : i1",
            "%5 = input \"\\\\B c\\\\[2][0]\" : i1",
            "%6 = input \"one\" vector : i1",
            "%7 = input \"n\" : i5",
            "%8 = input \"e\" : i2",
            "output \"q[1].x\" %0",
            "output \"q[1].n\" %1",
            "output \"q[0].x\" %2",
            "output \"q[0].n\" %3",
            "output \"r[1][0]\" %4",
            "output \"r[2][0]\" %5",
            "output \"o\" vector %6",
        ]
    );
    assert_eq!(
        found.ir.module_name(found.top),
        "top",
        "{}",
        print(&found.ir)
    );
}

/// The place is that of the source of the caller: of the operator, and in a function of the user
/// that of the expression in its body.
#[test]
fn an_op_has_the_place_of_its_expression() {
    let text = "package p is function f(a, b : bit) return bit; end;
package body p is function f(a, b : bit) return bit is begin return a xor b; end; end;
entity top is port (a, b : in bit; q, r : out bit); end;
architecture rtl of top is begin q <= a and b; r <= work.p.f(a, b); end;";
    let found = run("top", text);
    let printed = print(&found.ir);
    for (kind, place) in [
        ("and", "a and b"),
        ("xor", "a xor b"),
        ("input \"a\"", "a, b : in bit"),
        ("output \"r\"", "r : out bit"),
    ] {
        let line = printed.lines().find(|l| l.contains(kind)).unwrap();
        let place = text.rfind(place).unwrap();
        let of = line.split(" loc \"top.vhd\" ").nth(1).unwrap();
        let start: usize = of.split("..").next().unwrap().parse().unwrap();
        assert_eq!(start, place, "{line}");
    }
}

/// A signal has no op of its own: its readers read its driver, whatever the order of the
/// statements is.
#[test]
fn a_signal_is_a_wire_from_its_drivers_to_its_readers() {
    let text = top(
        "a, b : in std_ulogic_vector(3 downto 0); q : out std_ulogic_vector(3 downto 0);
         u : out std_ulogic",
        "signal s, t, w : std_ulogic_vector(3 downto 0); alias up : std_ulogic_vector(0 to 1) is s(3 downto 2);",
        "q <= t; t <= s; s(3 downto 2) <= a(1 downto 0); s(1) <= b(3); s(0) <= b(0);
         u <= up(1); w <= a and b;",
    );
    assert_eq!(
        ops(&run("top", &text).ir),
        [
            "%0 = input \"a\" : i4",
            "%1 = input \"b\" : i4",
            "%2 = concat %3, %4, %5 : i4",
            "%3 = extract %0, 0 : i2",
            "%4 = extract %1, 3 : i1",
            "%5 = extract %1, 0 : i1",
            "%6 = extract %0, 0 : i1",
            "output \"q\" %2",
            "output \"u\" %6",
        ]
    );
}

/// The carry of a ripple adder goes from one bit of a signal to the next one, which is no cycle.
#[test]
fn a_signal_whose_bits_depend_on_each_other_is_no_cycle() {
    let text = top(
        "a, b : in std_ulogic_vector(7 downto 0); q : out std_ulogic_vector(8 downto 0)",
        "signal c : std_ulogic_vector(8 downto 0);",
        "c(0) <= '0';
         g : for i in a'range generate
           q(i) <= a(i) xor b(i) xor c(i);
           c(i + 1) <= (a(i) and b(i)) or (c(i) and (a(i) or b(i)));
         end generate;
         q(8) <= c(8);",
    );
    let sum = top(
        "a, b : in std_ulogic_vector(7 downto 0); q : out std_ulogic_vector(8 downto 0)",
        "",
        "q <= std_ulogic_vector(resize(unsigned(a), 9) + unsigned(b));",
    );
    same(&run("top", &sum).ir, &run("top", &text).ir);

    // The same with one driver of the whole signal.
    let whole = top(
        "a : in std_ulogic_vector(3 downto 0); q : out std_ulogic_vector(3 downto 0)",
        "signal c : std_ulogic_vector(3 downto 0);",
        "c <= (c(2) and a(3)) & (c(1) and a(2)) & (c(0) and a(1)) & a(0); q <= c;",
    );
    let chain = top(
        "a : in std_ulogic_vector(3 downto 0); q : out std_ulogic_vector(3 downto 0)",
        "",
        "q(0) <= a(0); q(1) <= a(0) and a(1); q(2) <= (and a(2 downto 0)); q(3) <= (and a);",
    );
    same(&run("top", &chain).ir, &run("top", &whole).ir);
}

/// IEEE 1076-2008 14.7.3.4: a signal without a source keeps its initial value, by default the
/// left value of its type.
#[test]
fn bits_that_nothing_drives_have_the_initial_value() {
    let text = top(
        "a : in std_ulogic; q : out std_ulogic_vector(3 downto 0); n : out integer range 5 to 7;
         b : out std_ulogic_vector(1 downto 0); z : out std_ulogic",
        "signal s : std_ulogic_vector(3 downto 0) := \"1H00\"; signal m : integer range 5 to 7;
         signal t : std_ulogic_vector(1 downto 0);",
        "s(0) <= a; q <= s; n <= m; t(0) <= a; b <= t;",
    );
    let found = run("top", &text);
    assert_eq!(
        ops(&found.ir),
        [
            "%0 = input \"a\" : i1",
            "%1 = const 0x6 : i3",
            "%2 = concat %1, %0 : i4",
            "%3 = const 0x5 : i3",
            "%4 = undef : i1",
            "%5 = concat %4, %0 : i2",
            "output \"q\" %2",
            "output \"n\" %3",
            "output \"b\" %5",
            "%6 = undef : i1",
            "output \"z\" %6",
        ]
    );
    assert_eq!(
        notes(&text, &found.notes),
        [
            "Undriven: signal `z` is read and has bits that nothing drives @ z",
            "Ignored: the initial value of signal `s` has no effect where the signal is driven @ s",
            "Undriven: signal `t` is read and has bits that nothing drives @ t",
        ]
    );
}

/// A result that the source leaves to a default of a package or of nobody has a note.
#[test]
fn what_the_hardware_cannot_have_has_a_note() {
    for (declarations, body, want) in [
        (
            "",
            "k <= to_integer(unsigned'(\"1X\" & a));",
            "Metavalue: `to_integer` of a value with a metavalue is 0 \
             @ to_integer(unsigned'(\"1X\" & a))",
        ),
        (
            "",
            "k <= to_integer(u / 0);",
            "Division: the result of a division by 0 is undefined @ u / 0",
        ),
        (
            "constant z : unsigned(1 downto 0) := \"00\";",
            "k <= to_integer(u mod z);",
            "Division: the result of a division by 0 is undefined @ u mod z",
        ),
        (
            "",
            "k <= i rem 0;",
            "Division: the result of a division by 0 is undefined @ i rem 0",
        ),
        (
            "",
            "k <= i / 0;",
            "Division: the result of a division by 0 is undefined @ i / 0",
        ),
        (
            "signal s : integer range 0 to 7 := 3;",
            "s <= i; k <= s;",
            "Ignored: the initial value of signal `s` has no effect where the signal is driven @ s",
        ),
        (
            "",
            "process begin wait on i; k <= i; end process;",
            "Ignored: the wait before the first run of a process has no effect on the logic \
             @ wait on i;",
        ),
    ] {
        let text = top(
            "a : in unsigned(1 downto 0); u : in unsigned(3 downto 0);
             i : in integer range 0 to 7; k : out integer",
            declarations,
            body,
        );
        let found = run("top", &text);
        assert_eq!(notes(&text, &found.notes), [want], "{text}");
    }
}

pub(crate) fn notes(text: &str, notes: &[Note]) -> Vec<String> {
    let of = |n: &Note| format!("{:?}: {} @ {}", n.kind, n.message, &text[n.range.clone()]);
    notes.iter().map(of).collect()
}

#[test]
fn what_is_left_out_or_decided_has_a_note() {
    let text = top(
        "a : in std_ulogic_vector(1 downto 0); q, r : out std_ulogic",
        "type colour is (red, green, blue); signal c : colour;
         attribute hint : string; attribute hint of c : signal is \"x\";",
        "c <= green when a(0) else blue; q <= '1' after 2 ns when c = red else '0' after 2 ns;
         assert a(0) report \"no\"; r <= '1' when a = \"1X\" else '0';",
    );
    let found = run("top", &text);
    assert_eq!(
        notes(&text, &found.notes),
        [
            "Encoding: enumeration type `colour` uses binary encoding (2 bits, 3 literals) \
             @ colour",
            "Ignored: the attribute `hint` has no effect on the logic @ hint",
            "Ignored: the delay of an assignment has no effect on the logic \
             @ q <= '1' after 2 ns when c = red else '0' after 2 ns;",
            "Ignored: an assertion or report statement has no effect on the logic \
             @ assert a(0) report \"no\";",
            "Comparison: a comparison with a metavalue is always false @ a = \"1X\"",
        ]
    );
    assert!(found.notes.iter().all(|n| &*n.path == "top.vhd"));
    assert!(found.notes.is_sorted_by_key(|n| n.range.start));
    assert_eq!(found.notes[0].kind, NoteKind::Encoding);
}

/// An assigned metavalue has no interpretation (IEEE 1076-2008 16.8.2.4.9), so its bits are free.
#[test]
fn an_assigned_metavalue_is_undefined() {
    let text = top(
        "a : in std_ulogic; q : out std_ulogic_vector(3 downto 0)",
        "",
        "q <= \"1-X\" & a when a = '1' else (1 => 'H', others => '0');",
    );
    assert_eq!(
        ops(&run("top", &text).ir),
        [
            "%0 = input \"a\" : i1",
            "%1 = const 0x1 : i1",
            "%2 = icmp eq %0, %1 : i1",
            "%3 = undef : i2",
            "%4 = const 0x1 : i1",
            "%5 = concat %4, %3 : i3",
            "%6 = concat %5, %0 : i4",
            "%7 = const 0x2 : i4",
            "%8 = mux %2, %6, %7 : i4",
            "output \"q\" %8",
        ]
    );
}

/// A weak value is the strong one in the hardware (IEEE 1076-2008 16.8.2.4.2), so a choice
/// between the two is that value, whatever the constants of the source are.
#[test]
fn a_choice_of_a_weak_or_a_strong_value_has_the_value_of_both() {
    let one = "std_ulogic";
    let two = "std_ulogic_vector(1 downto 0)";
    for (ty, yes, no, test) in [
        (one, "'H'", "'1'", "x = '1'"),
        (one, "'1'", "'H'", "x = '1'"),
        (one, "'L'", "'0'", "x = '0'"),
        (one, "'0'", "'L'", "x /= '1'"),
        (one, "'H'", "'H'", "x = '1'"),
        (two, "\"1H\"", "\"H1\"", "x = \"11\""),
        (two, "\"LH\"", "\"01\"", "x(1) = '0' and x(0) = '1'"),
        (two, "\"L1\"", "\"0H\"", "(x & a) = (\"01\" & a)"),
    ] {
        for choice in [
            format!("if a then x := {yes}; else x := {no}; end if;"),
            format!("case a is when '1' => x := {yes}; when others => x := {no}; end case;"),
            format!(
                "if a then x := {yes}; else x := {no}; end if;
                 if b then x := {no}; end if;"
            ),
        ] {
            let text = top(
                "a, b : in std_ulogic; q : out std_ulogic_vector(0 to 1)",
                "",
                &format!(
                    "process (all) variable x : {ty}; begin {choice}
                       q <= \"01\"; if {test} then q(0) <= '1'; end if;
                     end process;"
                ),
            );
            let found = run("top", &text);
            for (a, b) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let got = bits(&found.ir, [("a", a), ("b", b)]);
                assert_eq!(got, [Some(true); 2], "a = {a}, b = {b}: {text}");
            }
        }
    }
}

const WEAK: &str = "comparison of 'L' or 'H' with an element that counts as driven, as every \
                    result of a signal, a choice or an operation does";

/// A weak value is not compared with one that the hardware has, not even where every branch gives
/// the same constant: there is one value for `'H'` and `'1'` then, and it is no static one
/// (IEEE 1076-2008 16.8.2.4.2). The answer would be a guess.
#[test]
fn a_weak_value_is_not_compared_with_one_of_the_hardware() {
    let one = "std_ulogic";
    let two = "std_ulogic_vector(1 downto 0)";
    for (ty, choice, test) in [
        (one, "if a then x := 'H'; else x := 'H'; end if;", "x = 'H'"),
        (one, "if a then x := 'H'; else x := '1'; end if;", "x = 'H'"),
        (one, "if a then x := '1'; else x := '1'; end if;", "x = 'H'"),
        (
            one,
            "if a then x := 'L'; else x := '0'; end if;",
            "x /= 'L'",
        ),
        (one, "x := 'H'; if a then x := 'H'; end if;", "x = 'H'"),
        (
            one,
            "case a is when '1' => x := 'L'; when others => x := '0'; end case;",
            "'L' = x",
        ),
        (
            two,
            "if a then x := \"H0\"; else x := \"10\"; end if;",
            "x = \"H0\"",
        ),
        (
            two,
            "if a then x := \"H0\"; else x := \"10\"; end if;",
            "(x & b) = \"H00\"",
        ),
        // Both branches have the same value of the report.
        (
            "std_ulogic; variable y : std_ulogic",
            "y := 'H'; if a then x := y; else x := y; end if;",
            "x = 'H'",
        ),
        // A part of a constant that the hardware has, and one beside a static one.
        (
            two,
            "if a then x := \"H0\"; else x := \"10\"; end if;",
            "x(1) = 'H'",
        ),
        (
            two,
            "if a then x := \"H0\"; else x := \"10\"; end if;",
            "(x & '0') = \"H00\"",
        ),
        // The zeros that an operation brings in.
        (
            two,
            "x := std_ulogic_vector(resize(unsigned'(0 => b), 2));",
            "x(1) = 'L'",
        ),
        (
            two,
            "x := std_ulogic_vector(shift_left(unsigned'(b & b), 1));",
            "x(0) = 'L'",
        ),
        // The operation makes the constant, from one that the hardware has.
        (
            two,
            "if a then x := \"01\"; else x := \"01\"; end if;",
            "not x = \"H0\"",
        ),
    ] {
        let text = top(
            "a, b : in std_ulogic; q : out std_ulogic",
            "",
            &format!(
                "process (all) variable x : {ty};
                 begin {choice} if {test} then q <= '1'; else q <= '0'; end if; end process;"
            ),
        );
        let want = format!("{WEAK} @ {test}");
        assert_eq!(refused(&text, "top"), [want], "{text}");
    }
    for (init, test) in [("'H'", "s = 'H'"), ("'0'", "s /= 'L'"), ("'L'", "s = 'L'")] {
        let text = top(
            "q : out std_ulogic",
            &format!("signal s : std_ulogic := {init};"),
            &format!("q <= '1' when {test} else '0';"),
        );
        let want = format!("{WEAK} @ {test}");
        assert_eq!(refused(&text, "top"), [want], "{text}");
    }
}

/// A static element stays one where it is a part of a value with driven ones, so `=` compares it
/// as the value of the type that it is.
#[test]
fn a_part_of_a_static_part_is_static() {
    for test in ["x(0) = 'H'", "x(1) /= '0'", "x(1 downto 0) = \"0H\""] {
        let text = top(
            "a, b : in std_ulogic; q : out std_ulogic",
            "",
            &format!(
                "process (all) variable x : std_ulogic_vector(3 downto 0);
                 begin x := b & a & \"01\"; if {test} then q <= '1'; else q <= '0'; end if;
                 end process;"
            ),
        );
        let found = run("top", &text);
        assert_eq!(
            bits(&found.ir, [("a", 1), ("b", 0)]),
            [Some(false)],
            "{text}"
        );
    }
}

/// Only the part that an assignment copies must be without a `'Z'`.
#[test]
fn a_part_beside_an_element_that_is_off_has_its_value() {
    for part in ["x(1)", "x(2 downto 1)(1)", "to_x01z(x)(2)"] {
        let text = top(
            "a, b : in std_ulogic; q : out std_ulogic",
            "",
            &format!(
                "process (all) variable x : std_ulogic_vector(2 downto 0);
                 begin x := b & a & 'Z'; q <= {part}; end process;"
            ),
        );
        let found = run("top", &text);
        for (a, b) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let got = bits(&found.ir, [("a", a), ("b", b)]);
            assert_eq!(got, [Some(a == 1)], "a = {a}, b = {b}: {text}");
        }
    }
}

/// A conversion to another subtype of a scalar can need more or less bits than the signal has.
#[test]
fn a_signal_in_another_subtype_has_the_same_number() {
    let ports = "i : in integer range 0 to 7; n : in integer range -8 to 7; k : out integer;
                 m : out integer range -8 to 7";
    let plain = top(ports, "", "k <= i + 1; m <= n;");
    for (declarations, body) in [
        (
            "signal s : integer range 0 to 7;",
            "s <= i; k <= integer(s) + 1; m <= n;",
        ),
        (
            "signal s : integer range 0 to 7;",
            "s <= i; k <= natural'(s) + 1; m <= n;",
        ),
        (
            "signal s : integer range 0 to 7;",
            "s <= i; k <= natural(s) + 1; m <= integer(n);",
        ),
        (
            "type r is record x : integer range 0 to 7; end record; signal s : r;",
            "s.x <= i; k <= integer(s.x) + 1; m <= n;",
        ),
        (
            "signal s : integer;",
            "s <= n; k <= i + 1; m <= integer'(integer(s));",
        ),
    ] {
        same(
            &run("top", &plain).ir,
            &run("top", &top(ports, declarations, body)).ir,
        );
    }
    let text = top(
        "i : in integer range 0 to 7; k : out integer",
        "",
        "k <= integer(i);",
    );
    assert_eq!(
        ops(&run("top", &text).ir),
        [
            "%0 = input \"i\" : i3",
            "%1 = zext %0 : i32",
            "output \"k\" %1"
        ]
    );
}

/// What is refused, each as the construct and the text at its place.
pub(crate) fn refused(text: &str, name: &str) -> Vec<String> {
    match try_run(name, text) {
        Err(Failure::Unsupported(all)) => all
            .iter()
            .map(|u| {
                assert_eq!(&*u.path, format!("{name}.vhd"));
                format!("{} @ {}", u.construct, &text[u.range.clone()])
            })
            .collect(),
        Err(e) => panic!("{text}\n{e:#?}"),
        Ok(found) => panic!("{text}\n{}", print(&found.ir)),
    }
}

pub(crate) const PORTS: &str = "clk : in std_ulogic; a : in std_ulogic_vector(3 downto 0);
    u : in unsigned(3 downto 0); i : in integer range -4 to 3; q : out std_ulogic;
    v : out std_ulogic_vector(3 downto 0); k : out integer";

/// Signals with a resolution function of the user, for the whole, the elements of an array and
/// those of a record.
const USER: &str = "function one (x : std_ulogic_vector) return std_ulogic is
      begin for i in x'range loop if x(i) = '1' then return '1'; end if; end loop; return '0'; end;
    type pair is record x, y : std_ulogic; end record;
    signal s : one std_ulogic; signal t : (one) std_ulogic_vector(3 downto 0);
    signal r : (x one, y one) pair;";

/// A constant that needs a file.
const UNKNOWN: &str = "type numbers is file of integer;
    impure function first return integer is
      file f : numbers open read_mode is \"none\"; variable n : integer;
    begin read(f, n); return n; end;
    constant n : integer := first;";

/// Two signals of one type with as many bits in all, in elements of other lengths.
const PARTS: &str = "type pair is record x, y : std_ulogic_vector; end record;
    signal s : pair(x(0 downto 0), y(2 downto 0));
    signal t : pair(x(2 downto 0), y(0 downto 0));";

/// Checks for each architecture that the construct is refused at the place.
pub(crate) fn check_refused(all: &[(&str, &str, &str)]) {
    for (declarations, body, want) in all {
        let text = top(PORTS, declarations, body);
        let all = refused(&text, "top");
        assert!(all.iter().any(|f| f == want), "{want}\n{all:#?}");
    }
}

#[test]
fn a_construct_without_a_form_is_named_at_its_place() {
    check_refused(&[
        (
            "",
            "q <= a(0) when clk else 'Z';",
            "three-state driver @ q <= a(0) when clk else 'Z';",
        ),
        (
            "",
            "b : block (clk = '1') begin q <= a(0); end block;",
            "guarded block @ b",
        ),
        (
            "",
            "process begin wait for 1 ns; q <= a(0); end process;",
            "the process waits for a time (DT0707) @ wait for 1 ns;",
        ),
        (
            "function f (x : std_ulogic) return std_ulogic; attribute foreign of f \
             [std_ulogic return std_ulogic] : function is \"f\";",
            "q <= f(clk);",
            "work.top(rtl).f[ieee.std_logic_1164.std_ulogic return \
             ieee.std_logic_1164.std_ulogic] has no body in VHDL (DT0702) @ f(clk)",
        ),
        (
            "",
            "q <= a(0);
             -- synthesis translate_off
             v <= a;",
            "translate_off directive: not in downto @ -- synthesis translate_off",
        ),
        (
            "signal s : std_logic;",
            "s <= clk; s <= a(0); q <= s;",
            "signal `s` with several drivers @ s",
        ),
        (
            "signal s, t : std_ulogic;",
            "s <= t; t <= s; q <= t;",
            "signal that is driven by nothing but itself @ t",
        ),
        (
            "type r is record x : real; end record; signal s, t : r;",
            "s <= t;",
            "a physical or floating-point value is not static (DT0706) @ t",
        ),
    ]);
}

#[test]
fn an_operation_without_a_form_is_named_at_its_place() {
    check_refused(&[
        (
            "",
            "k <= 3 ** to_integer(u);",
            "exponentiation that is not static @ 3 ** to_integer(u)",
        ),
        (
            "",
            "q <= '1' when u < \"1X00\" else '0';",
            "operation on a metavalue @ u < \"1X00\"",
        ),
        (
            "",
            "v <= a and \"1X00\";",
            "operation on a metavalue @ a and \"1X00\"",
        ),
        (
            "",
            "q <= '1' when a < \"1L00\" else '0';",
            "order of a value other than '0' and '1' @ a < \"1L00\"",
        ),
        (
            "",
            "q <= '1' when (a & 'X') = (u(0) & \"100X\") else '0';",
            "comparison of two values with the same metavalue in them \
             @ (a & 'X') = (u(0) & \"100X\")",
        ),
        (
            "",
            "q <= '1' when a = \"1L00\" else '0';",
            "comparison of 'L' or 'H' with an element that counts as driven, as every result of a \
             signal, a choice or an operation does @ a = \"1L00\"",
        ),
        (
            "",
            "with a(0) select q <= '1' when 'H', '0' when others;",
            "choice of 'L' or 'H' without that of '0' or '1' \
             @ with a(0) select q <= '1' when 'H', '0' when others;",
        ),
        ("", "q <= 'Z';", "'Z' where no three-state driver is @ 'Z'"),
        (
            "",
            "v <= to_x01z(a(3 downto 1) & 'Z');",
            "'Z' where no three-state driver is @ 'Z'",
        ),
        (
            "",
            "process (all) variable x : std_ulogic_vector(1 downto 0);
             begin
               if clk then x := \"Z0\"; else x := \"01\"; end if;
               q <= to_x01z(x)(1);
             end process;",
            "'Z' where no three-state driver is @ \"Z0\"",
        ),
        (
            "constant t : std_ulogic_vector(0 to 3) := \"0Z10\";",
            "q <= t(to_integer(u(1 downto 0)));",
            "'Z' where no three-state driver is @ t(to_integer(u(1 downto 0)))",
        ),
        (
            "type rows is array (0 to 1) of std_ulogic_vector(1 downto 0);
             constant t : rows := (\"Z0\", \"01\");",
            "q <= t(to_integer(u(0 downto 0)))(1);",
            "'Z' where no three-state driver is @ t(to_integer(u(0 downto 0)))(1)",
        ),
        (
            "signal s : signed(4 to 7);",
            "s <= signed(a); q <= shift_right(s, to_integer(u))(5);",
            "an index into a value with an index range that is not known is not lowered by this \
             version of the stage (DT0700) @ shift_right(s, to_integer(u))(5)",
        ),
        (
            PARTS,
            "s <= (a(0 downto 0), a(3 downto 1)); t <= s;",
            "value of another composite type @ s",
        ),
        (
            PARTS,
            "s <= (a(0 downto 0), a(3 downto 1)); t <= (a(2 downto 0), a(3 downto 3));
             q <= '1' when s = t else '0';",
            "equality of values of different composite types @ s = t",
        ),
        (
            "",
            "v <= a(to_integer(u) downto 0) & a(3 downto to_integer(u) + 1);",
            "slice whose width depends on values @ a(to_integer(u) downto 0)",
        ),
        (
            "",
            "q <= '1' when a'event else '0';",
            "an event is used without the level that the signal has after it, which gives an edge \
             its direction (DT0712) @ a'event",
        ),
    ]);
}

#[test]
fn a_signal_or_block_whose_drivers_are_not_plain_is_named_at_its_place() {
    check_refused(&[
        (
            "",
            "process (clk) begin q <= force out clk; end process; q <= a(0);",
            "signal `q` that is forced @ q",
        ),
        (
            "",
            "process (clk) begin q <= force in clk; end process; q <= a(0);",
            "signal `q` that is forced @ q",
        ),
        (
            USER,
            "s <= clk; q <= s;",
            "signal `s` with a resolution function of the user @ s",
        ),
        (
            USER,
            "t <= a; v <= t;",
            "signal `t` with a resolution function of the user @ t",
        ),
        (
            USER,
            "r.x <= clk; r.y <= a(0); q <= r.x;",
            "signal `r` with a resolution function of the user @ r",
        ),
        (
            UNKNOWN,
            "g : if n > 2 generate q <= '1'; else generate q <= clk; end generate;",
            "what generate statement g generates is not evaluated (file) (in work.top(rtl)) @ g",
        ),
        (
            UNKNOWN,
            "g : if n > 2 generate q <= '1'; else generate q <= clk; end generate;",
            "signal `q` with a source that is not known @ q",
        ),
    ]);
}

/// `downto` elaborates no more package instances than 65536 in a unit.
#[test]
fn a_package_instance_beyond_the_limit_is_refused() {
    let text = format!(
        "package p is generic (n : natural); constant k : natural := n; end; {}",
        top(
            PORTS,
            "",
            "g : for i in 0 to 65536 generate package x is new work.p generic map (n => i);
             begin end generate;",
        )
    );
    let all = refused(&text, "top");
    let want = "what package instance x and any after it declare is beyond the limit of 65536 \
                package instances in a design unit (in work.top(rtl)) @ g";
    assert!(all.iter().any(|f| f == want), "{all:#?}");
}

#[test]
fn a_port_without_a_direction_or_bits_is_refused() {
    for (port, want) in [
        ("p : inout std_ulogic", "port of mode inout @ p"),
        ("p : linkage std_ulogic", "port of mode linkage @ p"),
        ("p : in real", "signal `p`: floating type @ p"),
        ("p : in time", "signal `p`: physical type @ p"),
    ] {
        let text = top(port, "", "");
        assert_eq!(refused(&text, "top"), [want]);
    }
}

/// An object that an external name denotes is in another unit (IEEE 1076-2008 8.7). The value of a
/// constant is known here, and a signal has its other side there.
#[test]
fn a_signal_with_an_external_name_is_refused_on_both_sides() {
    let leaf = format!(
        "{HEAD}entity leaf is port (d : in std_ulogic; q : out std_ulogic); end;
         architecture rtl of leaf is
           signal s, t : std_ulogic;
           constant c : std_ulogic_vector(3 downto 0) := \"1010\";
         begin t <= d; q <= s xor t; end;\n"
    );
    let all = |body: &str| {
        let ports = "d, e : in std_ulogic; q : out std_ulogic";
        refused(&format!("{leaf}{}", top(ports, "", body)), "top")
    };
    let instance = "u : entity work.leaf port map (d => d, q => q);";
    assert_eq!(
        all(&format!(
            "{instance} << signal .top.u.s : std_ulogic >> <= e;"
        )),
        [
            "signal `s` that `:top` drives by an external name @ s",
            "assignment to a signal outside the unit \
             @ << signal .top.u.s : std_ulogic >> <= e;",
        ]
    );
    assert_eq!(
        all("u : entity work.leaf port map (d => d, q => open);
             q <= << signal .top.u.t : std_ulogic >>;"),
        ["signal or variable declared outside the unit @ << signal .top.u.t : std_ulogic >>",]
    );
    // The port map of another instance drives it.
    assert_eq!(
        all(&format!(
            "{instance} v : entity work.leaf
               port map (d => e, q => << signal .top.u.s : std_ulogic >>);"
        )),
        [
            "signal `s` that `:top` drives by an external name @ s",
            "signal or variable declared outside the unit @ << signal .top.u.s : std_ulogic >>",
        ]
    );
    // So does that of a block.
    assert_eq!(
        all(&format!(
            "{instance} b : block port (p : out std_ulogic);
               port map (p => << signal .top.u.s : std_ulogic >>); begin p <= e; end block;"
        )),
        [
            "signal `s` that `:top` drives by an external name @ s",
            "signal or variable declared outside the unit @ << signal .top.u.s : std_ulogic >>",
        ]
    );
}

/// A signal of a package is refused where a port map drives it, once.
#[test]
fn a_signal_of_a_package_as_an_actual_is_refused() {
    let text = |actual: &str| {
        format!(
            "{HEAD}package p is type r is record v : std_ulogic_vector(1 downto 0); end record; signal s : r; end;
             {HEAD}entity leaf is port (d : in std_ulogic; q : out std_ulogic); end;
             architecture rtl of leaf is begin q <= not d; end;\n{}",
            top(
                "d : in std_ulogic; q : out std_ulogic",
                "",
                &format!("q <= d; u : entity work.leaf port map (d => d, q => {actual});"),
            )
        )
    };
    let want = "signal or variable declared outside the unit @ work.p.s.v(1)";
    assert_eq!(refused(&text("work.p.s.v(1)"), "top"), [want]);
    // In the unit it has its name.
    let inner = text("x.s.v(1)").replace(
        "of top is  begin",
        "of top is package x is signal s : work.p.r; end; begin",
    );
    assert_eq!(
        refused(&inner, "top"),
        ["signal `s` of a package @ x.s.v(1)"]
    );
}

/// An external name can denote a signal of the unit itself, in a block before it. Such a one is a
/// signal as any other (IEEE 1076-2008 8.7).
#[test]
fn an_external_name_of_a_signal_of_the_unit_is_that_signal() {
    let text = format!(
        "{HEAD}entity leaf is port (d : in std_ulogic; q : out std_ulogic); end;
         architecture rtl of leaf is begin q <= not d; end;\n{}",
        top(
            "d : in std_ulogic; q : out std_ulogic",
            "",
            "b : block signal s : std_ulogic; begin q <= s; end block;
             u : entity work.leaf port map (d => d, q => << signal .top.b.s : std_ulogic >>);",
        )
    );
    let found = run("top", &text);
    let mut machine = crate::machine::Machine::new(&found.ir);
    for d in [0, 1] {
        machine.set("d", d);
        machine.step();
        assert_eq!(machine.get("q"), 1 - d);
    }
}

/// The values of a function with an open result can have different index ranges. Its users take the
/// elements by position, from the left (IEEE 1076-2008 9.2, 9.3.6, 10.6.2.1).
#[test]
fn a_value_with_one_of_several_index_ranges_is_taken_by_position() {
    let text = top(
        "a : in std_ulogic_vector(3 downto 0); b : in std_ulogic_vector(0 to 3);
         s : in std_ulogic_vector(1 downto 0); k : in natural range 1 to 4;
         q, sum, both : out std_ulogic_vector(3 downto 0); up : out std_ulogic_vector(0 to 3);
         wide : out std_ulogic_vector(5 downto 0); is_six, bit_of : out std_ulogic",
        "function f (a, b, s : std_ulogic_vector) return std_ulogic_vector is begin
           case s is
             when \"00\" => return a;
             when \"01\" => return \"0110\";
             when \"10\" => return b;
             when others => return a(3 downto 2) & b(2 to 3);
           end case;
         end;",
        "q <= f(a, b, s); up <= f(a, b, s); wide <= '1' & f(a, b, s) & '0';
         sum <= std_ulogic_vector(unsigned(f(a, b, s)) + 1); both <= f(a, b, s) and a;
         is_six <= '1' when f(a, b, s) = \"0110\" else '0'; bit_of <= \"and\"(a, b)(k);",
    );
    let found = run("top", &text);
    let mut machine = crate::machine::Machine::new(&found.ir);
    for (a, b, s, k) in (0..1024).map(|i| (i % 16, i / 16 % 16, i / 256, (i * 7 + i / 5) % 4 + 1)) {
        for (name, value) in [("a", a), ("b", b), ("s", s), ("k", k)] {
            machine.set(name, value);
        }
        machine.step();
        let want = [a, 6, b, (a & 0b1100) | (b & 0b0011)][usize::try_from(s).unwrap()];
        for (name, value) in [
            ("q", want),
            ("up", want),
            ("wide", 32 | want << 1),
            ("sum", (want + 1) % 16),
            ("both", want & a),
            ("is_six", u64::from(want == 6)),
            // The result of `and` has the index range `1 to 4`, by the body of the package.
            ("bit_of", (a & b) >> (4 - k) & 1),
        ] {
            assert_eq!(
                machine.get(name),
                value,
                "{name}: {a} {b} {s} {k}\n{:#?}",
                ops(&found.ir)
            );
        }
    }
}

/// One run reports the uses of every unit and every statement, in the order of the source.
#[test]
fn every_use_of_one_run_is_reported() {
    let text = top(
        PORTS,
        "signal s : std_ulogic;",
        "process (clk) begin if rising_edge(clk) then s <= a(0);
           elsif falling_edge(clk) then s <= a(1); end if; end process;
         k <= 3 ** to_integer(u); v <= a and \"1X00\"; q <= s;",
    );
    assert_eq!(
        refused(&text, "top"),
        [
            "register with several clocks @ s <= a(0);",
            "exponentiation that is not static @ 3 ** to_integer(u)",
            "operation on a metavalue @ a and \"1X00\"",
        ]
    );
}

/// What nothing reads is not looked at, but what is refused in an item is reported.
#[test]
fn a_part_that_is_not_used_is_no_refusal() {
    let text = top(
        "a : in std_ulogic; q : out std_ulogic",
        "signal r : real; signal unused : std_ulogic;
         type table is array (natural range <>) of real;
         constant c : table(0 to 1) := (1.0, 2.0);",
        "q <= a;",
    );
    assert_eq!(ops(&run("top", &text).ir).len(), 2);
}

/// Each form of an expression that `downto` gives a tree of is one op or one op more for each
/// level, and none of them recurses.
#[test]
fn a_deep_expression_takes_a_linear_number_of_ops() {
    for (open, close) in [
        ("not (", ")"),
        ("(a xor ", ")"),
        ("(b and not ", ")"),
        ("maximum(a, ", ")"),
        ("to_integer(to_unsigned(1 + ", ", 9))"),
    ] {
        let size = |depth: usize| {
            let is_number = open.starts_with("to_integer");
            let (leaf, ty) = if is_number {
                ("n", "natural range 0 to 511")
            } else {
                ("a", "std_ulogic_vector(3 downto 0)")
            };
            let e = format!("{}{leaf}{}", open.repeat(depth), close.repeat(depth));
            let text = top(
                &format!(
                    "a, b : in std_ulogic_vector(3 downto 0); n : in natural range 0 to 511;
                     q : out {ty}"
                ),
                "",
                &format!("q <= {e};"),
            );
            ops(&run("top", &text).ir).len()
        };
        let (one, two, four) = (size(6), size(12), size(24));
        assert_eq!(four - two, 2 * (two - one), "{open}: {one}, {two}, {four}");
    }
}

/// A chain of conditions, of signals and of choices, each long enough that work on a square of
/// it would not end.
#[test]
fn long_chains_and_wide_choices_take_linear_work() {
    const COUNT: usize = 4000;
    let mut text = String::new();
    for i in 0..COUNT {
        let _ = write!(text, "'{}' when n = {i} else ", i % 2);
    }
    let select = top(
        "n : in natural range 0 to 8191; q : out std_ulogic",
        "",
        &format!("q <= {text} '1';"),
    );
    let found = ops(&run("top", &select).ir);
    let muxes = found.iter().filter(|o| o.contains("= mux")).count();
    // Two arms with the value of the one behind them need no mux.
    assert!(muxes >= COUNT - 2, "{muxes}");

    let chain = top(
        "a : in std_ulogic; q : out std_ulogic",
        &format!("signal s : std_ulogic_vector(0 to {COUNT});"),
        &format!(
            "s(0) <= a; g : for i in 1 to {COUNT} generate s(i) <= s(i - 1) nand a; end generate;
             q <= s({COUNT});"
        ),
    );
    assert_eq!(ops(&run("top", &chain).ir).len(), 2 + 2 * COUNT);

    let mut choices = String::new();
    for i in 0..COUNT / 4 {
        let _ = write!(
            choices,
            "std_ulogic_vector(to_unsigned({i}, 13)) when {i}, "
        );
    }
    let case = top(
        "n : in natural range 0 to 8191; q : out std_ulogic_vector(12 downto 0)",
        "",
        &format!("with n select q <= {choices} (others => '0') when others;"),
    );
    let found = ops(&run("top", &case).ir);
    assert_eq!(found.iter().filter(|o| o.contains("onehot_mux")).count(), 1);

    let steps = top(
        "a, b : in std_ulogic_vector(3 downto 0); q : out std_ulogic_vector(3 downto 0)",
        "",
        &format!(
            "process (all) variable v : std_ulogic_vector(3 downto 0); begin v := a;
               for i in 1 to {COUNT} loop v := (v(2 downto 0) & v(3)) xor b; end loop; q <= v;
             end process;"
        ),
    );
    assert_eq!(ops(&run("top", &steps).ir).len(), 3 + 4 * COUNT);

    let wide = top(
        "a, b : in std_ulogic_vector(99999 downto 0); q : out std_ulogic_vector(0 to 99999)",
        "",
        "q <= (a and b) xor (0 to 99999 => a(7));",
    );
    assert_eq!(ops(&run("top", &wide).ir).len(), 7);
}
