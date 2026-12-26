//! What has no place in the exchange is refused by name at its place, never left out.

use sc_vhdl::{Failure, Source, exchange};

const HEAD: &str = "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;\n";

/// Checks that `text` is refused for the constructs `want`, each with the text at its place.
#[track_caller]
fn refused(text: &str, want: &[(&str, &str)]) {
    let text = format!("{HEAD}{text}");
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let all = match exchange(&[source], "work", "top") {
        Err(Failure::Unsupported(all)) => all,
        Err(other) => panic!("{other:#?}"),
        Ok(ex) => panic!("mapped to\n{}", crate::render::render(&ex)),
    };
    let got: Vec<(&str, &str)> = all
        .iter()
        .map(|u| {
            assert_eq!(&*u.path, "top.vhd");
            (&*u.construct, &text[u.range.clone()])
        })
        .collect();
    assert_eq!(got, want);
}

/// `statement` in a design with ports and signals of the common types.
#[track_caller]
fn statement(statement: &str, want: &[(&str, &str)]) {
    refused(
        &format!(
            "entity top is port (a, b : in std_ulogic_vector(3 downto 0); s, t : in signed(3 downto 0);
               i, j : in integer range -8 to 7; n : in natural range 0 to 3; c : in std_ulogic;
               v : in bit_vector(3 downto 0);
               q : out std_ulogic_vector(3 downto 0); r : out signed(3 downto 0);
               k : out integer; f : out std_ulogic; w : out bit_vector(3 downto 0)); end;
             architecture rtl of top is
               signal h : std_ulogic_vector(3 downto 0);
             begin {statement} end;"
        ),
        want,
    );
}

#[test]
fn every_statement_of_one_run_is_reported() {
    statement(
        "k <= i mod j;
         p1 : process (c) begin f <= c; end process;
         q <= a(n downto 0);",
        &[
            (
                "process statement: not in downto",
                "p1 : process (c) begin f <= c; end process;",
            ),
            (
                "integer `mod` with an operand that can be negative",
                "i mod j",
            ),
            ("slice with bounds that are not static", "a(n downto 0)"),
        ],
    );
}

#[test]
fn an_operation_whose_meaning_is_not_mapped_is_named() {
    for (e, target, want) in [
        ("s mod t", "r", "signed `mod`"),
        ("i / s", "r", "division of an integer by a signed vector"),
        (
            "shift_left(s, n) sll i",
            "r",
            "shift by a number that can be negative",
        ),
        (
            "rotate_left(s, n)",
            "r",
            "rotation by a number that is not static",
        ),
        ("v sra 1", "w", "predefined arithmetic shift of an array"),
        ("i ** 2", "k", "exponentiation that is not static"),
    ] {
        statement(&format!("{target} <= {e};"), &[(want, e)]);
    }
}

#[test]
fn a_comparison_that_two_values_do_not_decide_is_refused() {
    for (condition, want) in [
        ("c = 'L'", "comparison with the weak values 'L' and 'H'"),
        (
            "a < \"1Z00\"",
            "order of a std_ulogic value other than '0' and '1'",
        ),
        (
            "std_match(a, \"1X--\")",
            "matching with a value other than '0', '1' and '-'",
        ),
        ("is_x(a)", "subprogram std_logic_1164.is_x"),
    ] {
        statement(
            &format!("f <= '1' when {condition} else '0';"),
            &[(want, condition)],
        );
    }
}

#[test]
fn a_waveform_that_no_circuit_has_is_refused() {
    statement(
        "f <= '0', '1' after 2 ns;",
        &[("waveform of several elements", "f <= '0', '1' after 2 ns;")],
    );
}

#[test]
fn a_type_without_bits_is_refused_where_it_is_declared() {
    refused(
        "entity top is port (a : in real; b : linkage std_ulogic; c : in std_ulogic); end;
         architecture rtl of top is signal t : time; signal n : bit_vector(1 to 0);
           type pt is protected end protected; type pt is protected body end protected body;
           shared variable v : pt; begin end;",
        &[
            ("floating type", "a"),
            ("port of mode linkage", "b"),
            ("physical type", "t"),
            ("signal that is a null array", "n"),
            ("shared variable", "v"),
        ],
    );
}

#[test]
fn a_guarded_block_and_a_concurrent_call_are_refused() {
    refused(
        "entity top is port (c, d : in std_ulogic; q : out std_logic); end;
         architecture rtl of top is
           procedure run(signal x : in std_ulogic) is begin end procedure;
         begin
           b : block (c = '1') is begin q <= guarded d; end block;
           run(d);
         end;",
        &[
            ("concurrent procedure call: not in downto", "run(d);"),
            ("guarded block", "b"),
        ],
    );
}

#[test]
fn a_process_in_a_generate_statement_counts_where_the_statement_has_a_block() {
    let text = |n: u32| {
        format!(
            "entity top is generic (n : natural := {n}); port (c : in std_ulogic); end;
             architecture rtl of top is begin
               gf : for i in 1 to n generate p : process (c) begin end process; end generate;
               gi : if n = 0 generate begin else generate
                 gg : if n = 1 generate q : process (c) begin end process; end generate;
               end generate;
               gc : case n generate
                 when 2 => r : process (c) begin end process;
                 when others => end generate;
             end;"
        )
    };
    let what = "process statement: not in downto";
    let p = (what, "p : process (c) begin end process;");
    let q = (what, "q : process (c) begin end process;");
    let r = (what, "r : process (c) begin end process;");
    refused(&text(1), &[p, q]);
    refused(&text(2), &[p, r]);
    let none = format!("{HEAD}{}", text(0));
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &none,
    };
    let ex = exchange(&[source], "work", "top").unwrap();
    assert_eq!(ex.modules.len(), 1);
}

#[test]
fn the_attribute_keep_is_refused_because_it_changes_the_logic() {
    refused(
        "entity top is port (c : in std_ulogic); end;
         architecture rtl of top is signal s : std_ulogic;
           attribute keep : string; attribute keep of s : signal is \"true\";
         begin s <= c; end;",
        &[(
            "attribute keep: not in downto",
            "attribute keep of s : signal is \"true\";",
        )],
    );
}

#[test]
fn a_user_function_and_parts_of_a_port_map_are_refused_with_the_reason_of_downto() {
    refused(
        "entity leaf is port (x : in std_ulogic_vector(1 downto 0)); end;
         architecture rtl of leaf is begin end;
         library ieee; use ieee.std_logic_1164.all;
         entity top is port (c : in std_ulogic; q : out std_ulogic); end;
         architecture rtl of top is
           function flip(x : std_ulogic) return std_ulogic is begin return not x; end function;
         begin q <= flip(c); u : entity work.leaf port map (x(0) => c, x(1) => c); end;",
        &[
            (
                "subprogram flip is not lowered (in work.top(rtl))",
                "flip(c)",
            ),
            (
                "the actual of port x of instance u is not lowered where the parts of the port or \
                 a conversion of it are associated (in work.top(rtl))",
                "x(0)",
            ),
        ],
    );
}

#[test]
fn a_directive_that_switches_text_off_is_refused() {
    refused(
        "entity top is port (c : in std_ulogic; q : out std_ulogic); end;
         architecture rtl of top is begin
           -- Synthesis TRANSLATE_OFF
           q <= '0';
           -- synthesis translate_on
           -- synthesis is not translate_off here
         end;",
        &[(
            "translate_off directive: not in downto",
            "-- Synthesis TRANSLATE_OFF",
        )],
    );
}

#[test]
fn a_black_box_with_generics_is_refused() {
    refused(
        "entity top is port (c : in std_ulogic); end;
         architecture rtl of top is
           component cell is generic (n : natural := 1); port (a : in std_ulogic); end component;
         begin u : cell port map (a => c); end;",
        &[("generics of a component that is not bound", "u")],
    );
}

/// The mapping recurses, so the deepest expression has to fit in the stack of a test thread.
#[test]
fn an_expression_near_the_limit_is_mapped_and_a_deeper_one_is_refused() {
    let run = |(open, close): (&str, &str), n: usize| {
        let text = format!(
            "{HEAD}entity top is port (a : in signed(3 downto 0); q : out signed(3 downto 0)); end;
             architecture rtl of top is begin q <= {}a{}; end;",
            open.repeat(n),
            close.repeat(n)
        );
        let source = Source {
            library: "work",
            path: "top.vhd",
            text: &text,
        };
        exchange(&[source], "work", "top")
    };
    for shape in [("", " and a"), ("", " + a")] {
        // The operand and the conversions to `q` are some levels more.
        let at_limit = run(shape, 250);
        assert!(at_limit.is_ok(), "{shape:?}: {at_limit:#?}");
        let Err(Failure::Unsupported(all)) = run(shape, 256) else {
            panic!("{shape:?}: 256 operations are mapped");
        };
        assert_eq!(all.len(), 1, "{shape:?}");
        assert_eq!(all[0].construct, "expression nested deeper than 256 levels");
    }
}

/// `abs` writes its operand three times.
#[test]
fn an_expression_that_grows_with_every_level_is_refused_before_it_fills_the_memory() {
    statement(
        &format!("r <= {}s{};", "abs (".repeat(30), ")".repeat(30)),
        &[("module with more than 4194304 expressions", "s")],
    );
}
