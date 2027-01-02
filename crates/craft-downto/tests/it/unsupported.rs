//! What has no form in the Word IR is refused by name at its place, never left out, and what is
//! close to it and has one.

use crate::meaning::bits;
use crate::word::{HEAD, ops, refused, run, same};
use craft_downto::{BlackBox, Failure, Library, Options, Source, word};

/// Checks that `text` is refused for the constructs `want`, each with the text at its place.
#[track_caller]
fn check(text: &str, want: &[(&str, &str)]) {
    let text = format!("{HEAD}{text}");
    let want: Vec<String> = want.iter().map(|(c, at)| format!("{c} @ {at}")).collect();
    assert_eq!(refused(&text, "top"), want);
}

/// A design with ports and signals of the common types and these statements.
fn with(statements: &str) -> String {
    format!(
        "entity top is port (a, b : in std_ulogic_vector(3 downto 0); s, t : in signed(3 downto 0);
           i, j : in integer range -8 to 7; n : in natural range 0 to 3; c : in std_ulogic;
           v : in bit_vector(3 downto 0);
           q : out std_ulogic_vector(3 downto 0); r : out signed(3 downto 0);
           k : out integer; f : out std_ulogic; w : out bit_vector(3 downto 0)); end;
         architecture rtl of top is
           signal h : std_ulogic_vector(3 downto 0);
         begin {statements} end;"
    )
}

#[track_caller]
fn statement(statement: &str, want: &[(&str, &str)]) {
    check(&with(statement), want);
}

const WEAK: &str = "comparison of 'L' or 'H' with an element that counts as driven, as every \
                    result of a signal, a choice or an operation does";

#[test]
fn an_operation_whose_meaning_is_not_mapped_is_named() {
    for (e, target, want) in [
        ("i / s", "r", "division of an integer by a signed vector"),
        ("v sra 1", "w", "predefined arithmetic shift of an array"),
        ("v sla n", "w", "predefined arithmetic shift of an array"),
        ("i ** 2", "k", "exponentiation that is not static"),
        ("a(n downto 0)", "q", "slice whose width depends on values"),
    ] {
        statement(&format!("{target} <= {e};"), &[(want, e)]);
    }
}

#[test]
fn a_comparison_that_two_values_do_not_decide_is_refused() {
    let odd = "matching relation with a metavalue other than '-'";
    let order = "order of a value other than '0' and '1'";
    for (condition, want) in [
        ("c = 'L'", WEAK),
        ("a < \"1X00\"", order),
        ("a < (b(2 downto 0) & '-')", order),
        ("std_match(a, \"1X--\")", odd),
        ("std_match(a, b(2 downto 0) & 'X')", odd),
        ("a = (b(2 downto 0) & 'L')", WEAK),
        // The zero that the shift brings in is at the end, so an 'H' is beside a driven element.
        ("a = \"sll\"(std_ulogic_vector'(c & \"HHH\"), 1)", WEAK),
    ] {
        statement(
            &format!("f <= '1' when {condition} else '0';"),
            &[(want, condition)],
        );
    }
}

/// IEEE 1076-2008 16.8.2.4.6: an operation on a static metavalue is an error, also where a
/// relation has its result.
#[test]
fn an_operation_on_a_metavalue_in_a_comparison_is_refused() {
    for (condition, place) in [
        ("a = (a and \"1-11\")", "a and \"1-11\""),
        (
            "unsigned(a) = unsigned(not (b(2 downto 0) & '-'))",
            "not (b(2 downto 0) & '-')",
        ),
        ("std_match(a, a or \"1-11\")", "a or \"1-11\""),
    ] {
        statement(
            &format!("f <= '1' when {condition} else '0';"),
            &[("operation on a metavalue", place)],
        );
    }
    let off = "'Z' where no three-state driver is";
    statement("f <= '1' when a < \"1Z00\" else '0';", &[(off, "\"1Z00\"")]);
}

/// An element that is a static metavalue makes `=` of the whole value false (IEEE 1076-2008
/// 16.8.2.4.4, and 9.2.3 for a record).
#[test]
fn a_record_with_a_static_metavalue_is_equal_to_no_other() {
    let text = format!(
        "{HEAD}entity top is port (a, b : in std_ulogic; f, g : out std_ulogic); end;
         architecture rtl of top is type pair is record x, y : std_ulogic; end record;
           signal r : pair;
         begin r <= (a, b); f <= '1' when r = (a, '-') else '0';
           g <= '1' when r /= (a, 'X') else '0'; end;"
    );
    assert_eq!(
        ops(&run("top", &text).ir),
        [
            "%0 = input \"a\" : i1",
            "%1 = input \"b\" : i1",
            "%2 = const 0x0 : i1",
            "%3 = const 0x1 : i1",
            "output \"f\" %2",
            "output \"g\" %3",
        ]
    );
}

/// IEEE 1076-2008 16.8.2.4.2: after a shift by a number that is not static the hardware has the
/// bits, so an `'H'` is a 1 and an `'L'` a 0.
#[test]
fn a_weak_value_that_moves_has_the_value_of_the_strong_one() {
    let text = |weak: &str| {
        let moved = format!("std_ulogic_vector(shift_left(unsigned'(c & {weak}), n))");
        let statements = format!("q <= {moved}; f <= '1' when {moved} = a else '0';");
        format!("{HEAD}{}", with(&statements))
    };
    let (weak, strong) = (run("top", &text("\"HLH\"")), run("top", &text("\"101\"")));
    same(&strong.ir, &weak.ir);
}

#[test]
fn a_waveform_that_no_circuit_has_is_refused() {
    statement(
        "f <= '0', '1' after 2 ns;",
        &[("the waveform has 2 elements (DT0710)", "'1'")],
    );
    statement(
        "postponed f <= c;",
        &[(
            "the process is postponed, and runs in the last delta cycle of a time alone \
             (LRM 11.3, 14.7.5.3) (DT0701)",
            "postponed f <= c;",
        )],
    );
}

#[test]
fn a_type_without_bits_is_refused_where_it_is_used() {
    let physical = "a physical or floating-point value is not static (DT0706)";
    check(
        "entity top is port (a : in real; b : linkage std_ulogic; c : in std_ulogic;
           q : out std_ulogic); end;
         architecture rtl of top is signal t : time;
         begin t <= 1 ns when c else 2 ns; q <= '1' when t > 1 ns else '0'; end;",
        &[
            ("signal `a`: floating type", "a"),
            ("port of mode linkage", "b"),
            (physical, "1 ns"),
            (physical, "t"),
        ],
    );
    check(
        "entity top is port (c : in std_ulogic; q : out std_ulogic); end;
         architecture rtl of top is
           type store is protected
             procedure set(x : std_ulogic); impure function get return std_ulogic;
           end protected;
           type store is protected body
             variable v : std_ulogic;
             procedure set(x : std_ulogic) is begin v := x; end;
             impure function get return std_ulogic is begin return v; end;
           end protected body;
           shared variable v : store;
         begin process (c) begin v.set(c); q <= v.get; end process; end;",
        &[(
            "the design does not know subprogram set (DT0700): subprogram set is a method of a \
             protected type, which is not lowered (in work.top(rtl))",
            "v.set(c);",
        )],
    );
}

/// The warnings of `downto` come with the reason that there is no result, without those that only
/// repeat it. One that belongs to an entity that stands for a cell repeats nothing.
#[test]
fn a_refusal_has_the_warnings_beside_it() {
    let text = "package p is function f (n : integer) return integer; end;
                package body p is
                  function f (n : integer) return integer is begin
                    while true loop null; end loop;
                    return n;
                  end;
                end;
                entity ram is end;
                architecture a of ram is begin
                  process is begin wait for 2 ns; end process;
                end;
                entity top is port (y, z : out integer); end;
                architecture a of top is
                  constant c : integer := work.p.f(1);
                begin
                  process is begin wait for 1 ns; y <= 1; end process;
                  z <= c;
                  u : entity work.ram;
                end;";
    let source = Source {
        library: "work",
        path: "top.vhd",
        text,
    };
    let black_boxes = [BlackBox {
        module: "ram".to_owned(),
        parameters: Vec::new(),
        ignore: Vec::new(),
        cell: "RAM".to_owned(),
    }];
    let options = Options {
        library: Library {
            libs: None,
            black_boxes: &black_boxes,
        },
        ..Options::default()
    };
    let refused = word(&[source], "work", "top", options).unwrap_err();
    let Failure::Unsupported(uses) = &refused.failure else {
        panic!("{refused:#?}");
    };
    let uses: Vec<_> = uses.iter().map(|u| &text[u.range.clone()]).collect();
    assert_eq!(uses, ["wait for 1 ns;", "c"]);
    let findings = refused.findings.iter().map(|f| &f.diagnostic);
    let findings: Vec<_> = findings
        .map(|d| (d.code, &text[d.span.range.clone()]))
        .collect();
    assert_eq!(
        findings,
        [
            ("DT0707", "wait for 2 ns;"),
            ("DT0600", "c"),
            ("DT0408", "work.p.f(1)")
        ]
    );
}

/// Statements of an alternative or of a null range that is not elaborated (IEEE 1076-2008 11.9,
/// 14.5.3) give nothing, also where they have no form.
#[test]
fn a_statement_counts_where_its_generate_statement_has_a_block() {
    let text = |n: u32| {
        format!(
            "entity top is generic (n : natural := {n}); port (c : in std_ulogic); end;
             architecture rtl of top is begin
               gf : for i in 1 to n generate process begin wait for 1 ns; end process; end generate;
               gi : if n = 0 generate begin else generate
                 gg : if n = 1 generate process begin wait for 2 ns; end process; end generate;
               end generate;
               gc : case n generate
                 when 2 => process begin wait for 3 ns; end process;
                 when others => end generate;
             end;"
        )
    };
    let what = "the process waits for a time (DT0707)";
    let [p, q, r] = ["wait for 1 ns;", "wait for 2 ns;", "wait for 3 ns;"].map(|at| (what, at));
    check(&text(1), &[p, q]);
    check(&text(2), &[p, r]);
    let found = run("top", &format!("{HEAD}{}", text(0)));
    assert_eq!(ops(&found.ir).len(), 1);
}

#[test]
fn a_directive_that_switches_text_off_is_refused() {
    let what = "translate_off directive: not in downto";
    check(
        "entity top is port (c : in std_ulogic; q : out std_ulogic); end;
         architecture rtl of top is begin
           -- Synthesis TRANSLATE_OFF
           q <= '0';
           -- synthesis translate_on
           -- synthesis is not translate_off here
         end;",
        &[(what, "-- Synthesis TRANSLATE_OFF")],
    );
    let directive = "-- synthesis translate_off";
    for before in [
        "constant s : string(1 to 2) := \"--\";",
        "constant s : string(1 to 4) := \"a\"\"--\";",
        "signal \\a--b\\ : std_ulogic;",
        "constant c : character := '-'; /* -- */",
    ] {
        check(
            &format!(
                "entity top is end; architecture rtl of top is
                   {before} {directive}
                   signal t : std_ulogic;
                 begin end;"
            ),
            &[(what, directive)],
        );
    }
    let block = "/* pragma translate_off */";
    let text = "entity top is end; architecture rtl of top is begin end;";
    check(&format!("{block} {text}"), &[(what, block)]);
    // The words in a literal or in a longer comment are no directive.
    let text = format!(
        "{HEAD}entity top is port (q : out std_ulogic); end; architecture rtl of top is
           constant s : string(1 to 26) := \"-- synthesis translate_off\";
           /* see
              -- synthesis translate_off */
         begin q <= '1'; end;"
    );
    assert_eq!(ops(&run("top", &text).ir).len(), 2);
}

/// A name of the Word IR is one module, so a cell cannot have the name of an entity.
#[test]
fn a_component_that_is_left_open_beside_an_entity_of_its_name_is_refused() {
    check(
        "entity leaf is port (x : in std_ulogic); end;
         architecture rtl of leaf is begin end;
         library ieee; use ieee.std_logic_1164.all;
         entity top is port (c : in std_ulogic); end;
         architecture rtl of top is
           component leaf is port (x : in std_ulogic); end component;
           for u : leaf use open;
         begin u : leaf port map (x => c); v : entity work.leaf port map (x => c); end;",
        &[(
            "component `leaf` as the cell `leaf` in a design that has a design entity of this name",
            "u",
        )],
    );
}

#[test]
fn a_value_that_is_too_wide_is_refused_before_it_is_made() {
    check(
        "entity top is port (a : in std_ulogic_vector(16777216 downto 0)); end;
         architecture rtl of top is begin end;",
        &[("signal `a`: value wider than 16777216 bits", "a")],
    );
    let e = "resize(unsigned'(c & \"HH\"), 2147483647)";
    statement(
        &format!("k <= to_integer({e});"),
        &[("value wider than 16777216 bits", e)],
    );
    check(
        &format!(
            "{HEAD}entity top is port (a : in unsigned(8388608 downto 0); q : out std_ulogic); end;
             architecture rtl of top is begin q <= xor (a * a); end;"
        ),
        &[("value wider than 16777216 bits", "a * a")],
    );
}

/// The lowering has no limit of its own on the length of an expression, and the value is right.
#[test]
fn a_long_expression_has_its_value() {
    let text = format!(
        "{HEAD}entity top is port (a, b : in unsigned(3 downto 0); q : out unsigned(3 downto 0)); end;
         architecture rtl of top is begin q <= b{}; end;",
        " + a".repeat(999)
    );
    let found = run("top", &text);
    for (a, b) in [(0, 3), (1, 0), (5, 9), (15, 15)] {
        let got = bits(&found.ir, [("a", a), ("b", b)]);
        let want = (b + 999 * a) % 16;
        let want: Vec<_> = (0..4).map(|i| Some(want >> i & 1 == 1)).collect();
        assert_eq!(got, want, "a = {a}, b = {b}");
    }
}
