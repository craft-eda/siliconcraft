//! What an operation does with a value that can be `'Z'`, `'L'` or `'H'`: it gives elements of it
//! on, or it drives a value of its own (IEEE 1076-2008 16.7, 16.8).

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_downto::{Elaborated, NoteKind};

use crate::buses::{DRIVER, body, design, merged};
use crate::word::{HEAD, ops, refused, run};

/// A bus that can be off, and one that can be weak.
const OFF: &str = "s <= d2 when e2 else \"ZZZZ\";";
const WEAK: &str = "s <= d2 when e2 else \"HHLH\";";
const SIGNALS: &str = "signal s, t : std_logic_vector(3 downto 0); signal n : natural range 0 to 3;
    signal i : integer range -4 to 3; signal b : bit_vector(3 downto 0);";

const IS_ON: &str = "of which one is always on";
const IS_OFF: &str = "the data of this one can be 'Z'";
const IS_WEAK: &str = "can be 'L' or 'H'";

/// The design with `data` under an enable beside another three-state driver.
fn driven(units: &str, first: &str, data: &str) -> String {
    design(
        units,
        SIGNALS,
        &format!(
            "n <= to_integer(unsigned(d1(1 downto 0))); i <= to_integer(signed(d1(2 downto 0)));
             {first} y <= {data} when e0 else \"ZZZZ\"; y <= d1 when e1 else \"ZZZZ\";"
        ),
    )
}

fn check_refused(text: &str, want: &str) {
    let all = refused(text, "top");
    assert!(
        all.len() == 1 && all[0].contains(want),
        "{text}\nwant {want}\n{all:#?}"
    );
}

fn built(text: &str) -> Elaborated {
    run("top", text)
}

/// A shift by a number that the hardware has gives the elements of its operand on, as one by a
/// static number does.
#[test]
fn a_shift_gives_what_its_operand_has() {
    let mut all: Vec<String> = ["sll", "srl", "rol", "ror"]
        .iter()
        .flat_map(|op| ["n", "i", "1"].map(|count| format!("s {op} {count}")))
        .collect();
    for ty in ["unsigned", "signed"] {
        for name in ["shift_left", "shift_right", "rotate_left", "rotate_right"] {
            for count in ["n", "1"] {
                all.push(format!("std_logic_vector({name}({ty}(s), {count}))"));
            }
        }
        for op in ["sla", "sra"] {
            for count in ["n", "i"] {
                all.push(format!("std_logic_vector({ty}(s) {op} {count})"));
            }
        }
    }
    all.push("maximum(s, d0)".to_owned());
    all.push("std_logic_vector(minimum(unsigned(d0), unsigned(s)))".to_owned());
    for data in &all {
        check_refused(&driven("", OFF, data), IS_OFF);
        check_refused(&driven("", WEAK, data), IS_WEAK);
    }
    for data in [
        "std_logic_vector(shift_left(unsigned'(\"HHHH\"), n))",
        "std_logic_vector(shift_left(unsigned'(\"LLLL\"), n))",
        "std_logic_vector(shift_right(signed'(\"HHHH\"), n))",
        "std_logic_vector'(\"HLHL\") ror n",
        "d0(3 downto 2) & (std_logic_vector'(\"HL\") srl to_integer(unsigned'(unsigned(d1(1 downto 0)) & \"00\")))",
        "std_logic_vector(maximum(unsigned'(\"HLHL\"), unsigned(d0)))",
        "std_logic_vector(minimum(unsigned(d0), unsigned'(\"HLHL\")))",
    ] {
        check_refused(&driven("", "", data), IS_WEAK);
    }
}

/// So does an assignment to a slice whose bounds depend on values, for what was there and for what
/// it gets.
#[test]
fn a_write_to_a_slice_gives_what_its_values_have() {
    let data = |before: &str, new: &str| {
        let moves = format!(
            "process (all) variable v : std_logic_vector(3 downto 0); begin v := {before};
             if n < 3 then v(n + 1 downto n) := {new}; end if; t <= v; end process;"
        );
        move |first: &str| driven("", &format!("{first} {moves}"), "t")
    };
    for text in [data("s", "d0(1 downto 0)"), data("d0", "s(3 downto 2)")] {
        check_refused(&text(OFF), IS_OFF);
        check_refused(&text(WEAK), IS_WEAK);
    }
    check_refused(&data("\"HHHH\"", "d0(1 downto 0)")(""), IS_WEAK);
    check_refused(&data("d0", "\"HL\"")(""), IS_WEAK);
    // A strong value in both.
    let found = built(&data("to_x01(s)", "to_x01(s(3 downto 2))")(OFF));
    assert_eq!(merged(&found).len(), 1);
    // And a result that is made strong.
    let strong = "process (all) variable v : std_logic_vector(3 downto 0); begin v := d0;
         v(n + 1 downto n) := s(3 downto 2); t <= to_x01(v); end process;";
    for first in [OFF, WEAK] {
        let found = built(&driven("", &format!("{first} {strong}"), "t"));
        assert_eq!(merged(&found).len(), 1);
    }
}

/// So does one in another entity.
#[test]
fn a_shift_in_an_entity_gives_what_its_input_has() {
    let unit = format!(
        "{HEAD}entity shifts is port (a : in std_logic_vector(3 downto 0);
           n : in natural range 0 to 3; y : out std_logic_vector(3 downto 0)); end;
         architecture rtl of shifts is begin y <= a srl n; end;
         {HEAD}entity merges is port (e, f : in std_logic; a, c : in std_logic_vector(3 downto 0);
           n : in natural range 0 to 3; y : out std_logic_vector(3 downto 0)); end;
         architecture rtl of merges is begin
           y <= a rol n when e else \"ZZZZ\"; y <= c when f else \"ZZZZ\"; end;"
    );
    for (first, want, of_input) in [(OFF, IS_OFF, "can be 'Z'"), (WEAK, IS_WEAK, IS_WEAK)] {
        let bus = first;
        let first = format!("{bus} u : entity work.shifts port map (s, n, t);");
        check_refused(&driven(&unit, &first, "t"), want);
        let first = format!("{bus} v : entity work.merges port map (e0, e1, s, d0, n, t);");
        check_refused(&driven(&unit, &first, "d2"), of_input);
    }
}

/// An entity can give a `'Z'` of an input on and not its weak value.
#[test]
fn an_entity_gives_each_strength_on_by_itself() {
    let unit = format!(
        "{HEAD}entity pair is port (a, c : in std_logic_vector(3 downto 0);
           x, z : out std_logic_vector(3 downto 0)); end;
         architecture rtl of pair is begin x <= a; z <= to_x01z(c); end;
         {HEAD}entity merges is port (e, f : in std_logic; a, c : in std_logic_vector(3 downto 0);
           y : out std_logic_vector(3 downto 0)); end;
         architecture rtl of merges is begin
           y <= to_x01z(a) when e else \"ZZZZ\"; y <= c when f else \"ZZZZ\"; end;"
    );
    // The weak value is at the other input, or at the one that gives no weak value on.
    for map in ["d0, s, t, open", "s, d0, open, t", "d0, s, open, t"] {
        let first = format!("{WEAK} u : entity work.pair port map ({map});");
        assert_eq!(
            merged(&built(&driven(&unit, &first, "t"))).len(),
            1,
            "{map}"
        );
    }
    // So has the one that is in several drivers there.
    let merges = |bus: &str| {
        let body = format!("{bus} u : entity work.merges port map (e0, e1, s, d0, y);");
        design(&unit, SIGNALS, &body)
    };
    check_refused(&merges(OFF), "can be 'Z'");
    assert_eq!(merged(&built(&merges(WEAK))).len(), 1);
}

/// The values that are `'0'`, `'1'` or `'X'` whatever the operand is.
const STRONG: [&str; 9] = [
    "to_x01(s)",
    "to_ux01(s)",
    "to_x01(to_x01z(s))",
    "std_logic_vector(to_01(unsigned(s)))",
    "to_stdlogicvector(to_bitvector(s))",
    "std_logic_vector(to_unsigned(to_integer(unsigned(s)), 4))",
    "std_logic_vector(abs signed(s))",
    "(s and \"1111\")",
    "(not s)",
];

/// A conversion to `'0'`, `'1'` and `'X'` drives all the time, as a logical operation does.
#[test]
fn a_strength_conversion_is_a_driver_of_its_own() {
    for data in STRONG {
        for first in [OFF, WEAK] {
            let found = built(&driven("", first, data));
            assert_eq!(merged(&found).len(), 1, "{data}");
            let first = format!("{first} y <= {data};");
            check_refused(
                &design(
                    "",
                    SIGNALS,
                    &format!("{first} y <= d1 when e1 else \"ZZZZ\";"),
                ),
                IS_ON,
            );
        }
        // The output is no three-state one: nothing turns it off.
        let all = body(SIGNALS, &format!("{OFF} y <= {data};"));
        let output = all.last().unwrap().split(' ').next_back().unwrap();
        let off = format!("{output} = tristate");
        assert!(!all.iter().any(|l| l.starts_with(&off)), "{data}\n{all:#?}");
    }
    // This one keeps a 'Z', and a weak value becomes a strong one.
    check_refused(&driven("", OFF, "to_x01z(s)"), IS_OFF);
    assert_eq!(merged(&built(&driven("", WEAK, "to_x01z(s)"))).len(), 1);
    let text = design(
        "",
        SIGNALS,
        &format!("{OFF} y <= to_x01z(s); y <= d1 when e1 else \"ZZZZ\";"),
    );
    assert_eq!(merged(&built(&text)).len(), 1);
}

/// The instances of an entity see the conversions in it.
#[test]
fn a_strength_conversion_in_an_entity_is_a_driver_of_its_own() {
    for (data, is_on) in [("to_x01(d)", true), ("to_x01z(d)", false)] {
        let unit = format!(
            "{HEAD}entity conv is port (d : in std_logic_vector(3 downto 0);
               y : out std_logic_vector(3 downto 0)); end;
             architecture rtl of conv is begin y <= {data}; end;"
        );
        let first = |first: &str| format!("{first} u : entity work.conv port map (s, t);");
        assert_eq!(merged(&built(&driven(&unit, &first(WEAK), "t"))).len(), 1);
        let text = driven(&unit, &first(OFF), "t");
        if is_on {
            assert_eq!(merged(&built(&text)).len(), 1);
        } else {
            check_refused(&text, IS_OFF);
        }
    }
}

/// A signal of a type without `'Z'` is never off.
#[test]
fn a_port_of_another_type_is_always_on() {
    let text = format!(
        "{HEAD}entity top is port (e : in std_logic; d : in std_logic_vector(3 downto 0);
           b : out bit_vector(3 downto 0); n : out natural range 0 to 15; c : out boolean); end;
         architecture rtl of top is signal s : std_logic_vector(3 downto 0); begin
           s <= d when e else \"ZZZZ\"; b <= to_bitvector(s); n <= to_integer(unsigned(s));
           c <= ?? s(0); end;"
    );
    let all = ops(&built(&text).ir);
    for name in ["b", "n", "c"] {
        let start = format!("output \"{name}\" ");
        let output = all.iter().find_map(|l| l.strip_prefix(&start)).unwrap();
        let off = format!("{output} = tristate");
        assert!(!all.iter().any(|l| l.starts_with(&off)), "{all:#?}");
    }
}

/// The conversion of an association is on the way from the port to the signal.
#[test]
fn a_conversion_in_a_port_map_is_a_driver_of_its_own() {
    for (name, is_on) in [("to_x01", true), ("to_ux01", true), ("to_x01z", false)] {
        let text = design(
            DRIVER,
            "",
            &format!(
                "u : entity work.drv port map (e0, d0, {name}(y) => y);
                 v : entity work.drv port map (e1, d1, y);"
            ),
        );
        if is_on {
            check_refused(&text, IS_ON);
        } else {
            assert_eq!(merged(&built(&text)).len(), 1, "{name}");
        }
    }
}

/// A register or latch keeps the strength of what it stores. The refusal names the weak value.
#[test]
fn a_weak_value_in_a_store_is_weak() {
    let edge = "rising_edge(e2)";
    for (stores, weak) in [
        (
            format!("process (e2) begin if {edge} then s <= \"HHLL\"; end if; end process;"),
            "\"HHLL\"",
        ),
        (
            format!(
                "process (e2) begin if {edge} then if d0(0) then s <= \"1H01\"; else s <= d1;
                 end if; end if; end process;"
            ),
            "\"1H01\"",
        ),
        (
            "process (all) begin if e2 then s <= \"LLLL\"; end if; end process;".to_owned(),
            "\"LLLL\"",
        ),
        (
            format!(
                "process (e2, d0) begin if d0(0) then s <= \"00H0\"; elsif {edge} then s <= d1;
                 end if; end process;"
            ),
            "\"00H0\"",
        ),
        (
            format!(
                "process (e2) variable v : std_logic_vector(3 downto 0); begin
                 if {edge} then s <= v; v := \"HHHH\"; end if; end process;"
            ),
            "\"HHHH\"",
        ),
        (
            format!(
                "t <= \"HLHL\" when d0(0) else d1;
                 process (e2) begin if {edge} then s <= t; end if; end process;"
            ),
            "\"HLHL\"",
        ),
        // Both branches have the same bits.
        (
            format!(
                "t <= \"1111\" when d0(1) else \"HHHH\" when d0(0) else \"1111\";
                 process (e2) begin if {edge} then s <= t; end if; end process;"
            ),
            "\"HHHH\"",
        ),
    ] {
        let text = driven("", &stores, "s");
        let start = text.find(weak).unwrap();
        let place = format!("top.vhd:{start}..{}", start + weak.len());
        let all = refused(&text, "top");
        assert!(
            all.len() == 1 && all[0].contains(IS_WEAK) && all[0].contains(&place),
            "{text}\n{place}\n{all:#?}"
        );
        // The one driver has the bits.
        let text = design(
            "",
            SIGNALS,
            &format!("{stores} y <= s when e0 else \"ZZZZ\";"),
        );
        assert_eq!(merged(&built(&text)), Vec::<&str>::new());
    }
    // A reset to a strong value is none.
    let stores = format!(
        "process (e2, d0) begin if d0(0) then s <= \"0010\"; elsif {edge} then s <= d1; end if;
         end process;"
    );
    assert_eq!(merged(&built(&driven("", &stores, "s"))).len(), 1);
    // A bus that is stored is a value of the hardware.
    let stores = format!("{OFF} process (e2) begin if {edge} then t <= s; end if; end process;");
    assert_eq!(merged(&built(&driven("", &stores, "t"))).len(), 1);
}

/// What a store in an entity gets weak is weak at its output, and what it gets `'Z'` is not.
#[test]
fn a_store_in_an_entity_keeps_the_strength_of_its_input() {
    let unit = format!(
        "{HEAD}entity holds is port (clk : in std_logic; a : in std_logic_vector(3 downto 0);
           y : out std_logic_vector(3 downto 0)); end;
         architecture rtl of holds is begin
           process (clk) begin if rising_edge(clk) then y <= a; end if; end process; end;"
    );
    let first = |bus: &str| format!("{bus} u : entity work.holds port map (e2, s, t);");
    check_refused(&driven(&unit, &first(WEAK), "t"), IS_WEAK);
    assert_eq!(merged(&built(&driven(&unit, &first(OFF), "t"))).len(), 1);
}

/// A question for `'Z'` of a bus that can be off has an answer that the hardware cannot give.
#[test]
fn a_question_for_an_element_that_is_off_has_a_note() {
    let asks = |bus: &str| {
        let text = design(
            "",
            SIGNALS,
            &format!(
                "{bus} process (all) begin
                   case s is when \"ZZZZ\" => t <= d0; when others => t <= d1; end case;
                   if is_x(s) then y <= d0; else y <= t; end if; end process;"
            ),
        );
        let found = built(&text);
        let notes = found
            .notes
            .iter()
            .filter(|n| n.message.contains("can be 'Z'"));
        let of = |n: &craft_downto::Note| {
            assert_eq!(n.kind, NoteKind::Comparison);
            (text[n.range.clone()].to_owned(), n.message.clone())
        };
        notes.map(of).collect::<Vec<_>>()
    };
    let all = asks(OFF);
    assert_eq!(all.len(), 2, "{all:#?}");
    assert!(
        all.iter().any(|(at, _)| at.starts_with("case s")),
        "{all:#?}"
    );
    assert!(all.iter().any(|(at, _)| at == "is_x(s)"), "{all:#?}");
    assert_eq!(asks("s <= d2;"), Vec::new());
}

/// `is_x` says where a table has a metavalue, a `'Z'` too, and takes a signal that is off as driven.
#[test]
fn a_question_for_a_table_beside_a_signal_has_a_note_for_the_signal() {
    for (value, want) in [
        ("o(n)", 0),
        ("s & o(n)", 1),
        ("s & k(n)", 1),
        ("s(1 downto 0) & k(n) & s(3 downto 2)", 1),
        ("d1 & o(n)", 0),
        ("t", 1),
        ("t2", 0),
    ] {
        let text = design(
            "",
            SIGNALS,
            &format!(
                "{OFF} n <= to_integer(unsigned(d1(1 downto 0))); process (all)
                   type rom is array (0 to 3) of std_logic_vector(1 downto 0);
                   constant k : rom := (\"1-\", \"00\", \"X1\", \"01\");
                   constant o : rom := (\"1-\", \"Z0\", \"X1\", \"01\");
                   variable t, t2 : std_logic_vector(1 downto 0); begin
                   t := o(n); t2 := o(n);
                   if e0 then t := s(1 downto 0); t2 := d2(1 downto 0); end if;
                   if is_x({value}) then y <= d0; else y <= d1; end if; end process;"
            ),
        );
        let found = built(&text);
        let notes = found.notes.iter();
        let notes: Vec<_> = notes.filter(|n| n.message.contains("`is_x`")).collect();
        assert_eq!(notes.len(), want, "{value} {notes:#?}");
        // The table is worked out.
        let all = ops(&found.ir).join("\n");
        assert!(all.contains("or_r"), "{value}\n{all}");
    }
}

/// An element of a table at a moving index as the data of a driver and in a comparison: a `'-'` is
/// a free value there, a `'Z'` is refused, and a weak one is as that of any other value.
#[test]
fn a_table_is_the_data_of_a_driver() {
    let text = |rows: &str| {
        let compared = "t(0) <= '1' when k(n) = d2(1 downto 0) else '0';";
        let data = "k(n) & d2(1 downto 0)";
        let beside = format!(
            "{SIGNALS} type rom is array (0 to 3) of std_logic_vector(1 downto 0);
             constant k : rom := {rows};"
        );
        design(
            "",
            &beside,
            &format!(
                "n <= to_integer(unsigned(d1(1 downto 0))); {compared}
                 y <= {data} when e0 else \"ZZZZ\"; y <= (others => t(0)) when e1 else \"ZZZZ\";"
            ),
        )
    };
    let found = built(&text("(\"1-\", \"00\", \"X1\", \"01\")"));
    assert_eq!(merged(&found).len(), 1);
    let all = ops(&found.ir).join("\n");
    assert!(all.contains("or_r"), "{all}");
    check_refused(
        &text("(\"1Z\", \"00\", \"11\", \"01\")"),
        "'Z' where no three-state driver is",
    );
    check_refused(&text("(\"1L\", \"00\", \"11\", \"01\")"), IS_WEAK);
}

/// A driver that is off in each branch is never on.
#[test]
fn a_driver_that_is_off_in_each_branch_is_never_on() {
    let all = body(
        "",
        "y <= (others => 'Z') when e0 else (others => 'Z'); y <= d1 when e1 else \"ZZZZ\";",
    );
    assert!(
        all.contains(&"%6 = tristate %1, %4 : i4".to_owned()),
        "{all:#?}"
    );
    // One that is off in some bits of each branch is on in the others.
    let text = design(
        "",
        "",
        "y <= \"ZZ11\" when e0 else \"ZZ00\"; y <= d1 when e1 else \"ZZZZ\";",
    );
    check_refused(&text, IS_ON);
}

/// A conversion of a known number leaves it known, so what it decides is decided.
#[test]
fn a_conversion_of_a_constant_is_one() {
    for data in [
        "to_x01(s)",
        "std_logic_vector(to_unsigned(to_integer(unsigned(s)), 4))",
    ] {
        let all = body(
            "signal s : std_logic_vector(3 downto 0) := \"0110\";",
            &format!("y <= d0 when {data} = \"0110\" else d1;"),
        );
        assert_eq!(all, ["output \"y\" %3"], "{data}");
    }
}
