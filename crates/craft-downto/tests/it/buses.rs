//! Signals with three-state drivers and with several drivers: the form of each, the enables that
//! a module exports, what is merged and what is refused. `drivers.rs` checks the values.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

use craft_downto::{Elaborated, NoteKind};
use craft_word::WordIr;

use crate::word::{HEAD, of_frontend, ops, refused, run};

const PORTS: &str = "e0, e1, e2 : in std_logic; d0, d1, d2 : in std_logic_vector(3 downto 0);
    y : out std_logic_vector(3 downto 0)";

/// An entity that drives while it is enabled, and one around it.
pub(crate) const DRIVER: &str =
    "entity drv is port (en : in std_logic; d : in std_logic_vector(3 downto 0);
      y : out std_logic_vector(3 downto 0)); end;
    architecture rtl of drv is begin y <= d when en else \"ZZZZ\"; end;
    library ieee; use ieee.std_logic_1164.all;
    entity mid is port (en : in std_logic; d : in std_logic_vector(3 downto 0);
      y : out std_logic_vector(3 downto 0)); end;
    architecture rtl of mid is begin u : entity work.drv port map (en, d, y); end;";

pub(crate) fn design(units: &str, declarations: &str, body: &str) -> String {
    format!(
        "{HEAD}{units}\n{HEAD}entity top is port ({PORTS}); end;
         architecture rtl of top is {declarations} begin {body} end;"
    )
}

fn built(units: &str, declarations: &str, body: &str) -> Elaborated {
    run("top", &design(units, declarations, body))
}

/// The ops of the top without those of its inputs, which are `%0` to `%5`.
pub(crate) fn body(declarations: &str, text: &str) -> Vec<String> {
    let all = ops(&built("", declarations, text).ir);
    all[6..].to_vec()
}

/// The notes on merged drivers.
pub(crate) fn merged(found: &Elaborated) -> Vec<&str> {
    let all = found.notes.iter();
    all.filter(|n| n.kind == NoteKind::Merged)
        .map(|n| n.message.as_str())
        .collect()
}

/// The modules and ops without places.
fn lines(text: &str) -> Vec<String> {
    let all = text.lines();
    all.map(|l| l.split(" loc ").next().unwrap().to_owned())
        .collect()
}

fn same(golden: &str, found: &WordIr) {
    let want = of_frontend(&format!("word/built/{golden}.word"));
    assert_eq!(lines(&want), lines(&crate::word::print(found)));
}

/// The same buses in `SystemVerilog`, which the exchange lowers, give these modules.
#[test]
fn a_bus_has_the_form_of_the_other_readers() {
    let text = format!(
        "{HEAD}entity t is port (e0 : in std_logic; d0 : in std_logic_vector(3 downto 0);
           e1 : in std_logic; d1 : in std_logic_vector(3 downto 0);
           e2 : in std_logic; d2 : in std_logic_vector(3 downto 0);
           y : out std_logic_vector(3 downto 0)); end;
         architecture rtl of t is begin
           y <= d0 when e0 else (others => 'Z'); y <= d1 when e1 else \"ZZZZ\";
           process (all) begin
             if e2 then y <= d2; else y <= (others => 'Z'); end if;
           end process;
         end;"
    );
    same("tristate_merge3", &run("t", &text).ir);
    let text = format!(
        "{HEAD}{DRIVER}\n{HEAD}entity top is port (e0 : in std_logic;
           d0 : in std_logic_vector(3 downto 0); e1 : in std_logic;
           d1 : in std_logic_vector(3 downto 0); y : out std_logic_vector(3 downto 0)); end;
         architecture rtl of top is begin
           u0 : entity work.drv port map (e0, d0, y); u1 : entity work.drv port map (e1, d1, y);
         end;"
    );
    same("tristate_instances", &run("top", &text).ir);
}

#[test]
fn each_way_to_write_a_driver_is_one_tristate() {
    let want = ["%6 = tristate %0, %3 : i4", "output \"y\" %6"];
    for (declarations, text) in [
        ("", "y <= d0 when e0 else \"ZZZZ\";"),
        ("", "y <= d0 when e0 else (others => 'Z'); y <= \"ZZZZ\";"),
        (
            "",
            "process (all) begin y <= \"ZZZZ\"; if e0 then y <= d0; end if; end process;",
        ),
        (
            "signal s, t : std_logic_vector(3 downto 0);",
            "s <= d0 when e0 else \"ZZZZ\"; t <= s; t <= \"ZZZZ\"; y <= t;",
        ),
        (
            "signal s : std_logic_vector(1 to 4);",
            "b : block port (o : out std_logic_vector(1 to 4)); port map (o => s);
             begin o <= d0 when e0 else \"ZZZZ\"; end block; y <= s;",
        ),
    ] {
        assert_eq!(body(declarations, text), want, "{text}");
    }
    // A signal of kind `bus` is off where no guard holds.
    let found = body(
        "signal s : std_logic_vector(3 downto 0) bus;",
        "b : block (e0 = '1') begin s <= guarded d0; end block; y <= s;",
    );
    assert!(
        found.iter().any(|l| l.contains("= tristate %7, %3 : i4")),
        "{found:#?}"
    );
}

/// Each part with an enable of its own is one `tristate`.
#[test]
fn the_parts_of_a_bus_have_their_own_drivers() {
    assert_eq!(
        body(
            "",
            "y <= d0(3 downto 2) & \"ZZ\" when e0 else \"ZZ\" & d1(1 downto 0);"
        ),
        [
            "%6 = const 0x0 : i1",
            "%7 = const 0x1 : i1",
            "%8 = mux %0, %6, %7 : i1",
            "%9 = extract %3, 2 : i2",
            "%10 = tristate %0, %9 : i2",
            "%11 = extract %4, 0 : i2",
            "%12 = tristate %8, %11 : i2",
            "%13 = concat %10, %12 : i4",
            "output \"y\" %13",
        ]
    );
    // Only the bits that two drivers can drive are merged.
    let found = built(
        "",
        "",
        "y(3 downto 1) <= d0(3 downto 1) when e0 else \"ZZZ\";
         y(2 downto 0) <= d1(2 downto 0) when e1 else \"ZZZ\";",
    );
    let notes = merged(&found);
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].starts_with("bits [2:1] of `y` have 2 tri-state drivers; the enabled drivers"),
        "{notes:?}"
    );
    let all = ops(&found.ir);
    assert_eq!(all.iter().filter(|l| l.contains("= tristate")).count(), 3);
    // A bit that is never driven by both has no driver to merge, always on or not.
    assert_eq!(
        body(
            "",
            "y <= d0(3) & \"ZZ\" & d0(0); y <= 'Z' & d1(2 downto 1) & 'Z';"
        ),
        [
            "%6 = extract %3, 3 : i1",
            "%7 = extract %3, 0 : i1",
            "%8 = extract %4, 1 : i2",
            "%9 = concat %6, %8, %7 : i4",
            "output \"y\" %9",
        ]
    );
}

/// An element that is off by itself has its enable: of `v(2)` it is `e0 and not d1(0)`.
#[test]
fn a_part_that_is_off_in_a_branch_has_its_own_enable() {
    let found = body(
        "",
        "process (all) variable v : std_logic_vector(3 downto 0); begin
           v := \"ZZZZ\"; if e0 then v := d0; if d1(0) then v(2) := 'Z'; end if; end if; y <= v;
         end process;",
    );
    let count = |what: &str| found.iter().filter(|l| l.contains(what)).count();
    assert_eq!(
        (count("= tristate %0,"), count("= tristate")),
        (2, 3),
        "{found:#?}"
    );
}

/// A static `'Z'` is a buffer that is disabled (IEEE 1076-2008, 16.8.2.4.10), and a read of the
/// bus has no value.
#[test]
fn a_bus_that_nothing_drives_is_off() {
    let off = [
        "%6 = const 0x0 : i1",
        "%7 = const 0x0 : i4",
        "%8 = tristate %6, %7 : i4",
        "output \"y\" %8",
    ];
    assert_eq!(body("", "y <= \"ZZZZ\";"), off);
    assert_eq!(body("", "y <= \"ZZZZ\"; y <= (others => 'Z');"), off);
    assert_eq!(
        body(
            "signal s : std_logic_vector(3 downto 0);",
            "s <= \"ZZZZ\"; y <= not s;"
        ),
        [
            "%6 = not %9 : i4",
            "%7 = const 0x0 : i1",
            "%8 = const 0x0 : i4",
            "%9 = tristate %7, %8 : i4",
            "output \"y\" %6",
        ]
    );
}

#[test]
fn equal_drivers_that_are_always_on_are_one() {
    for (text, want) in [
        ("y <= d0; y <= d0; y <= \"ZZZZ\";", "output \"y\" %3"),
        ("y <= \"1010\"; y <= x\"A\";", "output \"y\" %6"),
    ] {
        let found = built("", "", text);
        assert_eq!(
            merged(&found),
            ["bits [3:0] of signal `y` have 2 drivers with the same value"]
        );
        assert_eq!(ops(&found.ir).last().unwrap(), want);
    }
}

/// The enable of an output is an output of the module, through each level and for each part of a
/// record, and an output that is always on has none.
#[test]
fn an_output_that_can_be_off_gives_its_enable() {
    let units = format!(
        "{DRIVER}\n{HEAD}entity two is port (en : in std_logic; d : in std_logic_vector(3 downto 0);
           r : out work.p.pair; q : out std_logic); end;
         architecture rtl of two is begin
           r <= (d(3), d(2 downto 0)) when en else ('Z', \"ZZZ\"); q <= d(0);
         end;"
    );
    let units = format!(
        "package p is type pair is record a : std_logic; b : std_logic_vector(2 downto 0);
           end record; end;\n{HEAD}{units}"
    );
    let found = built(
        &units,
        "signal s : work.p.pair;",
        "u0 : entity work.mid port map (e0, d0, y); y <= d1 when e1 else \"ZZZZ\";
         u1 : entity work.two port map (e0, d0, s, open); y <= s.a & s.b;",
    );
    let text = crate::word::print(&found.ir);
    let all = lines(&text);
    let outputs: Vec<&str> = (all.iter().map(|l| l.trim()))
        .filter(|l| l.starts_with("output") || l.contains("= inst"))
        .collect();
    assert_eq!(
        outputs,
        [
            "output \"y\" %2",
            "output \"y#en\" %0",
            "%2, %3 = inst \"drv\" \"u\" (%0, %1) : i4, i1",
            "output \"y\" %2",
            "output \"y#en\" %3",
            "output \"r.a\" %5",
            "output \"r.b\" %6",
            "output \"q\" %4",
            "output \"r.a#en\" %0",
            "output \"r.b#en\" %0",
            "%6, %7 = inst \"mid\" \"u0\" (%0, %3) : i4, i1",
            "%8, %9, %10, %11, %12 = inst \"two\" \"u1\" (%0, %3) : i1, i3, i1, i1, i1",
            "output \"y\" %42",
        ]
    );
}

/// The packed parts of a record are merged each for itself, so that each has its enable.
#[test]
fn the_parts_of_a_record_are_merged_apart() {
    let units = format!(
        "package p is type pair is record a : std_logic; b : std_logic_vector(2 downto 0);
           end record; end;
         {HEAD}entity two is port (e, f : in std_logic; c, d : in work.p.pair;
           r : out work.p.pair); end;
         architecture rtl of two is begin
           r <= c when e else ('Z', \"ZZZ\"); r <= d when f else ('Z', \"ZZZ\");
         end;"
    );
    let found = built(
        &units,
        "signal s, t, u : work.p.pair;",
        "s <= (d0(3), d0(2 downto 0)); t <= (d1(3), d1(2 downto 0)); y <= u.a & u.b;
         x : entity work.two port map (e0, e1, s, t, u);
         u.b(2 downto 1) <= d2(1 downto 0) when e2 else \"ZZ\";",
    );
    let notes: Vec<&str> = (merged(&found).iter())
        .map(|n| n.split(';').next().unwrap())
        .collect();
    assert_eq!(
        notes,
        [
            "bits [0:0] of `r.a` have 2 tri-state drivers",
            "bits [2:0] of `r.b` have 2 tri-state drivers",
            "bits [2:1] of `u.b` have 2 tri-state drivers",
        ]
    );
    let all = ops(&found.ir);
    for name in ["r.a#en", "r.b#en"] {
        let is_it = |l: &&String| l.starts_with(&format!("output \"{name}\""));
        assert_eq!(all.iter().filter(is_it).count(), 1, "{all:#?}");
    }
}

/// The bits of an array of vectors are in one run, and each vector is a port.
#[test]
fn the_vectors_of_an_array_are_merged_apart() {
    let units = format!(
        "library ieee; use ieee.std_logic_1164.all;
         package p is type rows is array (0 to 1) of std_logic_vector(1 downto 0); end;
         {HEAD}entity two is port (e, f : in std_logic; c, d : in std_logic_vector(3 downto 0);
           r : out work.p.rows); end;
         architecture rtl of two is begin
           r <= (c(1 downto 0), c(3 downto 2)) when e else (\"ZZ\", \"ZZ\");
           r <= (d(1 downto 0), d(3 downto 2)) when f else (\"ZZ\", \"ZZ\");
         end;"
    );
    let found = built(
        &units,
        "signal r : work.p.rows;",
        "x : entity work.two port map (e0, e1, d0, d1, r); y <= r(1) & r(0);",
    );
    let notes: Vec<&str> = (merged(&found).iter())
        .map(|n| n.split(';').next().unwrap())
        .collect();
    assert_eq!(
        notes,
        [
            "bits [1:0] of `r[0]` have 2 tri-state drivers",
            "bits [1:0] of `r[1]` have 2 tri-state drivers",
        ]
    );
}

/// An input that is only in the logic of an output does not make the output a bus that can be
/// off while the driver is on.
#[test]
fn a_bus_can_be_in_the_logic_of_a_driver() {
    let units = format!(
        "{HEAD}entity gate is port (en : in std_logic; c, d : in std_logic_vector(3 downto 0);
           y : out std_logic_vector(3 downto 0)); end;
         architecture rtl of gate is begin y <= c xor d when en else \"ZZZZ\"; end;
         {HEAD}entity both is port (en : in std_logic; c, d : in std_logic_vector(3 downto 0);
           y : out std_logic_vector(3 downto 0)); end;
         architecture rtl of both is begin y <= c when en and d(0) else \"ZZZZ\"; end;"
    );
    for unit in ["gate", "both"] {
        let found = built(
            &units,
            "signal s : std_logic_vector(3 downto 0);",
            &format!(
                "s <= d2 when e2 else \"ZZZZ\"; u : entity work.{unit} port map (e0, d0, s, y);
                 y <= d1 when e1 else \"ZZZZ\";"
            ),
        );
        assert_eq!(merged(&found).len(), 1);
    }
}

/// A bus that is a register under an enable has the register in the data.
#[test]
fn a_register_can_be_on_a_bus() {
    let text = format!(
        "{HEAD}entity top is port (clk, e0, e1 : in std_logic;
           d0, d1 : in std_logic_vector(3 downto 0); y : out std_logic_vector(3 downto 0)); end;
         architecture rtl of top is signal r : std_logic_vector(3 downto 0); begin
           process (clk) begin if rising_edge(clk) then r <= d0; end if; end process;
           y <= r when e0 else \"ZZZZ\"; y <= d1 when e1 else \"ZZZZ\";
         end;"
    );
    let all = ops(&run("top", &text).ir);
    assert!(
        all.iter().any(|l| l == "%5 = reg \"r[3:0]\" %0, %3 : i4"),
        "{all:#?}"
    );
    assert!(
        all.iter().any(|l| l == "%6 = mux %1, %5, %4 : i4"),
        "{all:#?}"
    );
}

/// A weak value has the bit 0 or 1 where no other driver is.
#[test]
fn a_weak_value_of_the_one_driver_is_its_bit() {
    let all = body("", "y <= \"0000\" when e0 else \"HHLH\";");
    assert!(all.contains(&"%7 = const 0xd : i4".to_owned()), "{all:#?}");
    assert!(all.iter().all(|l| !l.contains("tristate")));
}

/// Units whose outputs have drivers that no one enable describes.
fn formless() -> String {
    let sub = "entity halves is port (e, f : in std_logic; d : in std_logic_vector(3 downto 0);
          y : out std_logic_vector(3 downto 0)); end;
        architecture rtl of halves is begin
          y(3 downto 2) <= d(3 downto 2) when e else \"ZZ\";
          y(1 downto 0) <= d(1 downto 0) when f else \"ZZ\";
        end;
        library ieee; use ieee.std_logic_1164.all;
        entity merge is port (e, f : in std_logic; c, d : in std_logic_vector(3 downto 0);
          y : out std_logic_vector(3 downto 0)); end;
        architecture rtl of merge is begin y <= c when e else \"ZZZZ\"; y <= d when f else \"ZZZZ\"; end;
        library ieee; use ieee.std_logic_1164.all;";
    // The data of their outputs is a bus of their own that can be off.
    let fed = |name: &str, body: &str| {
        format!(
            "entity {name} is port (e, f : in std_logic; d : in std_logic_vector(3 downto 0);
               y : out std_logic_vector(3 downto 0)); end;
             architecture rtl of {name} is signal s : std_logic_vector(3 downto 0); begin
               s <= d when f else \"ZZZZ\"; {body} end;
             library ieee; use ieee.std_logic_1164.all;"
        )
    };
    format!(
        "{sub} {DRIVER}\n{HEAD}{}{}",
        fed("fed", "y <= s when e else \"ZZZZ\";"),
        fed("below", "u : entity work.drv port map (e, s, y);")
    )
}

/// A three-state driver whose enable is the constant 1 drives all the time.
#[test]
fn a_driver_that_is_never_off_is_its_data() {
    let all = body(
        "constant always : std_logic := '1';",
        "y <= d0 when always else \"ZZZZ\";",
    );
    assert!(all.contains(&"output \"y\" %3".to_owned()), "{all:#?}");
    assert!(all.iter().all(|l| !l.contains("tristate")), "{all:#?}");
}

#[test]
fn drivers_without_a_form_are_refused_at_their_place() {
    const WEAK: &str = "with several drivers, of which this one can be 'L' or 'H': the Word IR has \
                        no strength";
    const PLACE: &str = "; the weak value is at top.vhd:*";
    let sub = formless();
    let s = "signal s : std_logic_vector(3 downto 0);";
    for (declarations, text, want) in [
        // Of two drivers that are on, the value of no one is taken.
        (
            "",
            "y <= \"1010\"; y <= \"1011\";",
            "signal `y` with several drivers, of which one is always on: * @ y".to_owned(),
        ),
        (
            "",
            "y <= d0 when e0 else \"ZZZZ\"; y <= d1;",
            "signal `y` with several drivers, of which one is always on: * @ y".to_owned(),
        ),
        (
            s,
            "s <= d0; y <= s; y <= d1 when e1 else \"ZZZZ\";",
            "signal `y` with several drivers, of which one is always on: * @ y".to_owned(),
        ),
        // A pull.
        (
            "signal s : std_logic;",
            "s <= '0' when e0 else 'Z'; s <= 'H'; y <= (others => s);",
            format!("signal `s` {WEAK} @ s <= 'H';"),
        ),
        (
            "signal s : std_logic;",
            "s <= '0' when e0 else 'Z'; s <= 'L' when e1 else 'Z'; y <= (others => s);",
            format!("signal `s` {WEAK} @ s <= 'L' when e1 else 'Z';"),
        ),
        (
            "signal s, t : std_logic;",
            "t <= '1' when e2 else 'H'; s <= '0' when e0 else 'Z'; s <= t when e1 else 'Z';
             y <= (others => s);",
            format!("signal `s` {WEAK}{PLACE} @ s <= t when e1 else 'Z';"),
        ),
        // The data is a bus that can be off.
        (
            s,
            "s <= d2 when e2 else \"ZZZZ\"; y <= s when e0 else \"ZZZZ\";
             y <= d1 when e1 else \"ZZZZ\";",
            "bits [3:0] of `y` have more than one tri-state driver: *; the data of this one can be \
             'Z' @ y <= s when e0 else \"ZZZZ\";"
                .to_owned(),
        ),
        (
            s,
            "s <= d2 when e2 else \"ZZZZ\"; u : entity work.drv port map (e0, s, y);
             y <= d1 when e1 else \"ZZZZ\";",
            "bits [3:0] of `y` have more than one tri-state driver: *; the data of this one can be \
             'Z' @ y"
                .to_owned(),
        ),
        (
            s,
            "s <= d2 when e2 else \"ZZZZ\"; u : entity work.merge port map (e0, e1, s, d1, y);",
            "input of instance `u` with a value that can be 'Z', where the instance has it in one \
             of several drivers of a signal @ u"
                .to_owned(),
        ),
        (
            "",
            "u : entity work.halves port map (e0, e1, d0, y); y <= d2 when e2 else \"ZZZZ\";",
            "bits [3:0] of `y` have more than one tri-state driver: *; this one has no single \
             enable @ y"
                .to_owned(),
        ),
        (
            "",
            "u : entity work.fed port map (e0, e1, d0, y); y <= d2 when e2 else \"ZZZZ\";",
            "bits [3:0] of `y` have more than one tri-state driver: *; this one has no single \
             enable @ y"
                .to_owned(),
        ),
        (
            "",
            "u : entity work.below port map (e0, e1, d0, y); y <= d2 when e2 else \"ZZZZ\";",
            "bits [3:0] of `y` have more than one tri-state driver: *; this one has no single \
             enable @ y"
                .to_owned(),
        ),
        (
            "signal s, t : std_logic;",
            "s <= t; s <= d0(0) when e0 else 'Z'; t <= s; t <= d1(0) when e1 else 'Z';
             y <= (others => s);",
            "signal that is driven by nothing but itself @ t".to_owned(),
        ),
        (
            "signal s : std_logic_vector(3 downto 0) register;",
            "b : block (e0 = '1') begin s <= guarded d0; end block; y <= s;",
            "guarded signal `s` of kind register @ s".to_owned(),
        ),
    ] {
        let all = refused(&design(&sub, declarations, text), "top");
        // `*` stands for the two places, which the text of the design has.
        let fits = |found: &String| match want.split_once('*') {
            None => *found == want,
            Some((head, tail)) => found.starts_with(head) && found.ends_with(tail),
        };
        assert!(all.len() == 1 && fits(&all[0]), "{text}\n{want}\n{all:#?}");
    }
}

/// A bus that can be off or be weak is followed through each form that moves its elements.
#[test]
fn a_value_that_can_be_off_is_found_behind_what_moves_it() {
    const ROWS: &str = "type rows is array (0 to 3) of std_logic_vector(3 downto 0);
        signal r : rows;";
    let at = "to_integer(unsigned(d1(1 downto 0)))";
    for (declarations, text, data) in [
        ("", String::new(), "(3 downto 0 => s(2))".to_owned()),
        ("", String::new(), format!("(3 downto 0 => s({at}))")),
        ("", String::new(), "s(2 downto 0) & d0(0)".to_owned()),
        (
            "",
            String::new(),
            format!("d0(1 downto 0) & s({at} + 1 downto {at})"),
        ),
        (
            "",
            String::new(),
            "std_logic_vector(resize(signed(s(1 downto 0)), 4))".to_owned(),
        ),
        (
            "",
            String::new(),
            "std_logic_vector(resize(unsigned(s(1 downto 0)), 4))".to_owned(),
        ),
        (
            "signal t : std_logic_vector(3 downto 0);",
            "t <= d0 when d1(0) else s;".to_owned(),
            "t".to_owned(),
        ),
        (
            "signal t : std_logic_vector(3 downto 0);",
            "t <= s when d1(0) else d0;".to_owned(),
            "t".to_owned(),
        ),
        (
            "signal t : std_logic_vector(3 downto 0);",
            "with d1 select t <= d0 when x\"0\", s when x\"1\", d1 when x\"2\", d2 when others;"
                .to_owned(),
            "t".to_owned(),
        ),
        (ROWS, "r <= (d0, s, d1, d2);".to_owned(), format!("r({at})")),
        (
            ROWS,
            format!("process (all) begin r <= (d0, d1, d2, d0); r({at}) <= s; end process;"),
            "r(1)".to_owned(),
        ),
        (
            ROWS,
            format!("process (all) begin r <= (d0, d1, s, d0); r({at}) <= d2; end process;"),
            "r(2)".to_owned(),
        ),
    ] {
        for (first, want) in [
            (
                "s <= d2 when e2 else \"ZZZZ\";",
                "the data of this one can be 'Z'",
            ),
            ("s <= d2 when e2 else \"HHHH\";", "can be 'L' or 'H'"),
        ] {
            let declarations = format!("signal s : std_logic_vector(3 downto 0); {declarations}");
            let body = format!(
                "{first} {text} y <= {data} when e0 else \"ZZZZ\"; y <= d1 when e1 else \"ZZZZ\";"
            );
            let all = refused(&design("", &declarations, &body), "top");
            assert!(all.len() == 1 && all[0].contains(want), "{body}\n{all:#?}");
        }
    }
}

/// A weak value without a three-state driver: the initial value of a signal that nothing drives,
/// and one that a choice gives where the bits of both branches are equal.
#[test]
fn a_weak_value_is_found_where_its_bits_do_not_say_it() {
    for (declarations, text, data) in [
        (
            "signal s : std_logic_vector(3 downto 0) := \"HHHH\";",
            "",
            "s",
        ),
        (
            "signal s : std_logic_vector(3 downto 0) := \"1H11\";",
            "",
            "d0(3) & s(2 downto 0)",
        ),
        (
            "signal s : std_logic_vector(3 downto 0);",
            "s <= \"HHHH\" when e2 else \"1111\";",
            "s",
        ),
        (
            "signal s : std_logic_vector(3 downto 0);
             constant h : std_logic_vector(3 downto 0) := \"HHHH\";",
            "s <= h when e2 else h;",
            "s",
        ),
        (
            "signal s : std_logic_vector(3 downto 0);",
            "s <= \"1H11\" when e2 else \"1111\";",
            "d0(3 downto 1) & s(2)",
        ),
        (
            "constant s : std_logic_vector(3 downto 0) := \"HHHH\";",
            "",
            "(3 downto 0 => s(to_integer(unsigned(d1(1 downto 0)))))",
        ),
        (
            "constant s : std_logic_vector(3 downto 0) := \"1H11\";",
            "",
            "d0(1 downto 0) & s(to_integer(unsigned(d1(0 downto 0))) + 1 downto
               to_integer(unsigned(d1(0 downto 0))))",
        ),
        (
            "signal s : std_logic_vector(3 downto 0);",
            "process (all) variable v : std_logic_vector(3 downto 0); begin v := \"1H11\";
               if e2 then v := \"1111\"; end if; s <= d0(3 downto 1) & v(2); end process;",
            "s",
        ),
    ] {
        let body =
            format!("{text} y <= {data} when e0 else \"ZZZZ\"; y <= d1 when e1 else \"ZZZZ\";");
        let all = refused(&design("", declarations, &body), "top");
        assert!(
            all.len() == 1 && all[0].contains("can be 'L' or 'H'"),
            "{body}\n{all:#?}"
        );
    }
}

/// Many drivers of one bus, many buses, and a chain of signals that each have two drivers.
#[test]
fn many_drivers_take_a_linear_number_of_ops() {
    const LARGE: usize = 1000;
    let of_bus = |n: usize| {
        let mut text = String::new();
        for i in 0..n {
            let _ = write!(text, "y <= d0 when k({i}) else \"ZZZZ\";");
        }
        (n, String::new(), text)
    };
    let of_bits = |n: usize| {
        let text = "g : for i in k'range generate w(i) <= d0(i mod 4) when k(i) else 'Z';
            w(i) <= d1(i mod 4) when e1 else 'Z'; end generate; y <= w(3 downto 0);";
        let signal = format!("signal w : std_logic_vector({} downto 0);", n - 1);
        (n, signal, text.to_owned())
    };
    let of_chain = |n: usize| {
        let text = format!(
            "w(0) <= d0(0) when e0 else 'Z'; y <= (others => w({0}));
             g : for i in 1 to {0} generate w(i) <= w(i - 1); w(i) <= d1(1) when k(i) else 'Z';
             end generate;",
            n - 1
        );
        let signal = format!("signal w : std_logic_vector({} downto 0);", n - 1);
        (n, signal, text)
    };
    let of_copies = |n: usize| {
        let text = format!(
            "w(0) <= d0(0) when e0 else 'Z'; y <= (others => w({0}));
             g : for i in 1 to {0} generate w(i) <= w(i - 1); w(i) <= w(i - 1); end generate;",
            n - 1
        );
        let signal = format!("signal w : std_logic_vector({} downto 0);", n - 1);
        (n, signal, text)
    };
    let all: [&dyn Fn(usize) -> (usize, String, String); 4] =
        [&of_bus, &of_bits, &of_chain, &of_copies];
    for (i, make) in all.into_iter().enumerate() {
        let size = |n: usize| {
            let (n, declarations, body) = make(n);
            let text = format!(
                "{HEAD}entity top is port ({PORTS}; k : in std_logic_vector({} downto 0)); end;
                 architecture rtl of top is {declarations} begin {body} end;",
                n - 1
            );
            ops(&run("top", &text).ir).len()
        };
        let (one, two, large) = (size(100), size(200), size(LARGE));
        assert_eq!(large - two, 8 * (two - one), "{i}: {one}, {two}, {large}");
    }
}
