//! Instances and blocks with ports: what their port maps connect, the modules and their names,
//! and what is refused. A design is compared with one of the same meaning without them.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_downto::{Elaborated, Failure, Options, Source, word};
use sc_word::{Bits, OpKind, StrId, WordIr};

use crate::generated::Gen;
use crate::machine::{Machine, to_text};
use crate::word::{
    HEAD, PORTS, check_refused, golden, notes, of_frontend, print, refused, run, same, top,
};

/// A pattern for inputs of these widths: all zeros, all ones, or random bits.
pub(crate) fn pattern(round: u64, widths: &[u32]) -> Vec<Bits> {
    let mut gen_bits = Gen { state: round };
    let mut word = |_: u32| match round {
        0 => 0,
        1 => u32::MAX,
        _ => u32::try_from(gen_bits.below(1 << 32)).unwrap(),
    };
    let of = |width: &u32| {
        let mut words: Vec<u32> = (0..width.div_ceil(32)).map(&mut word).collect();
        if let (Some(last), rest @ 1..) = (words.last_mut(), width % 32) {
            *last &= (1 << rest) - 1;
        }
        Bits::from_words(*width, &words).unwrap()
    };
    widths.iter().map(of).collect()
}

/// Checks that the last modules of the two have the same ports, and the same outputs for 64
/// patterns.
fn check_equal(found: &WordIr, want: &WordIr) {
    let (mut x, mut y) = (Machine::new(found), Machine::new(want));
    assert_eq!(x.inputs(), y.inputs());
    assert_eq!(x.outputs(), y.outputs());
    let widths: Vec<u32> = x.inputs().iter().map(|i| i.1).collect();
    for round in 0..64 {
        let inputs = pattern(round, &widths);
        let texts = |bits: Vec<Bits>| bits.iter().map(to_text).collect::<Vec<_>>();
        let (got, want) = (texts(x.run(&inputs)), texts(y.run(&inputs)));
        assert_eq!(got, want, "{:?}\n{}", texts(inputs), print(found));
    }
}

/// Checks that `top` with each body beside `units` has the outputs of the body without an
/// instance or a block.
fn check(units: &str, ports: &str, all: &[(&str, &str, &str)]) {
    for (declarations, body, plain) in all {
        let text = format!("{units}\n{}", top(ports, declarations, body));
        let want = format!("{units}\n{}", top(ports, declarations, plain));
        check_equal(&run("top", &text).ir, &run("top", &want).ir);
    }
}

/// The modules by name with the instances in each: the name and the module.
pub(crate) fn tree(ir: &WordIr) -> Vec<String> {
    let of = |m: sc_word::WModuleId| {
        let name = |op: sc_word::OpId, at: usize| ir.str(StrId::new(ir.op_attr(op)[at])).to_owned();
        let ops = ir.ops_of(m).into_iter();
        let all: Vec<String> = ops
            .filter(|op| ir.op_kind(*op) == OpKind::Inst)
            .map(|op| {
                let callee = sc_word::WModuleId::new(ir.op_attr(op)[0]);
                format!("{}: {}", name(op, 1), ir.module_name(callee))
            })
            .collect();
        format!("{} [{}]", ir.module_name(m), all.join(", "))
    };
    ir.modules().into_iter().map(of).collect()
}

#[test]
fn the_recorded_hierarchy_has_the_same_outputs() {
    let found = run("hierarchy", &of_frontend("vhdl/hierarchy.vhd"));
    same(&golden("hierarchy"), &found.ir);
    assert_eq!(
        tree(&found.ir),
        [
            "adder_leaf []",
            "hierarchy [u0: adder_leaf, u1: adder_leaf]"
        ]
    );
    assert_eq!(found.parameter_sets, []);
}

/// Each output is of another input, so that two that are swapped give other values.
const LEAF: &str = "library ieee; use ieee.std_logic_1164.all;
    entity leaf is port (a : in std_ulogic_vector(2 downto 0); b : in std_ulogic_vector(0 to 2);
      c : in std_ulogic := '1'; y : out std_ulogic_vector(0 to 2); z : out std_ulogic); end;
    architecture rtl of leaf is begin y <= (a(2) and c, b(0), a(0)); z <= b(2) xor a(1); end;";

const LEAF_PORTS: &str = "x : in std_ulogic_vector(0 to 2); w : in std_ulogic_vector(5 downto 3);
    e : in std_ulogic; q : out std_ulogic_vector(2 downto 0); r : out std_ulogic";

/// IEEE 1076-2008 6.5.7.1: elements match from the left, whatever the index ranges are.
#[test]
fn a_port_has_the_elements_of_its_actual_from_the_left() {
    let plain = "q <= (x(0) and e) & w(5) & x(2); r <= w(3) xor x(1);";
    check(
        LEAF,
        LEAF_PORTS,
        &[
            ("", "u : entity work.leaf port map (x, w, e, q, r);", plain),
            (
                "",
                "u : entity work.leaf port map (z => r, y => q, c => e, b => w, a => x);",
                plain,
            ),
            (
                "component leaf is port (z : out std_ulogic; c : in std_ulogic := '1';
                   b : in std_ulogic_vector(0 to 2); y : out std_ulogic_vector(0 to 2);
                   a : in std_ulogic_vector(2 downto 0)); end component;",
                "u : leaf port map (r, e, w, q, x);",
                plain,
            ),
            (
                "signal s : std_ulogic_vector(7 downto 0);",
                "u : entity work.leaf port map (s(7 downto 5), s(2 downto 0), e, q, r);
                 s <= x & '0' & e & w;",
                plain,
            ),
        ],
    );
}

#[test]
fn a_port_can_have_an_actual_for_each_part() {
    check(
        LEAF,
        LEAF_PORTS,
        &[
            (
                "",
                "u : entity work.leaf port map (
                   a(0) => w(3), a(2 downto 1) => x(1 to 2), b(1 to 2) => w(5 downto 4),
                   b(0) => x(0), c => e, y(1) => q(2), y(2) => q(0), y(0) => q(1), z => r);",
                "q(1) <= x(1) and e; q(2) <= x(0); q(0) <= w(3); r <= w(4) xor x(2);",
            ),
            (
                "signal s : std_ulogic_vector(3 downto 0);",
                "u : entity work.leaf port map (a => x, b => w, c => e, y(0 to 1) => s(2 downto 1),
                   y(2) => s(3), z => s(0));
                 q <= s(3 downto 1); r <= s(0);",
                "q <= x(2) & (x(0) and e) & w(5); r <= w(3) xor x(1);",
            ),
        ],
    );
    let types = "library ieee; use ieee.std_logic_1164.all;
        package p is
          type pair is record f : std_ulogic_vector(1 downto 0); g : std_ulogic; end record;
          type pairs is array (natural range <>) of pair;
        end;
        library ieee; use ieee.std_logic_1164.all; use work.p.all;
        entity leaf is port (a : in pairs(1 downto 0); y : out pairs(0 to 1)); end;
        architecture rtl of leaf is begin
          y <= (0 => (f => a(1).f, g => a(0).g), 1 => (f => a(0).f(0) & a(0).f(1), g => a(1).g));
        end;";
    check(
        types,
        LEAF_PORTS,
        &[
            (
                "use work.p.all; signal s, t : pairs(3 downto 2);",
                "s <= (3 => (x(0 to 1), e), 2 => (w(5 downto 4), x(2)));
                 u : entity work.leaf port map (s, t);
                 q <= t(3).f & t(3).g; r <= t(2).f(1) xor t(2).g;",
                "q <= x(0 to 1) & x(2); r <= w(4) xor e;",
            ),
            (
                "use work.p.all; signal t : pair;",
                "u : entity work.leaf port map (a(1).f => x(0 to 1), a(1).g => e,
                   a(0).f(0) => w(5), a(0).f(1) => w(4), a(0).g => x(2),
                   y(0).f => q(2 downto 1), y(0).g => q(0), y(1) => t);
                 r <= t.f(1) xor t.g;",
                "q <= x(0 to 1) & x(2); r <= w(5) xor e;",
            ),
        ],
    );
}

#[test]
fn an_open_port_has_its_default() {
    check(
        LEAF,
        LEAF_PORTS,
        &[
            (
                "",
                "u : entity work.leaf port map (a => x, b => w, c => open, y => q, z => r);",
                "q <= x(0) & w(5) & x(2); r <= w(3) xor x(1);",
            ),
            (
                "signal s : std_ulogic_vector(0 to 2);",
                "u : entity work.leaf port map (a => x, b => w, y => s, z => open);
                 q <= s; r <= e;",
                "q <= x(0) & w(5) & x(2); r <= e;",
            ),
            // The default of the component is before that of the entity.
            (
                "component leaf is port (a : in std_ulogic_vector(2 downto 0) := \"101\";
                   b : in std_ulogic_vector(0 to 2); c : in std_ulogic := '0';
                   y : out std_ulogic_vector(0 to 2); z : out std_ulogic); end component;",
                "u : leaf port map (b => w, y => q, z => r);",
                "q <= '0' & w(5) & '1'; r <= w(3);",
            ),
        ],
    );
}

/// The port map of the binding and that of the instance are one (IEEE 1076-2008 7.3.2.1).
#[test]
fn a_binding_can_map_the_ports_of_the_component_to_others() {
    check(
        LEAF,
        LEAF_PORTS,
        &[(
            "",
            "b : block component c is port (m, n : in std_ulogic_vector(0 to 2); k : in std_ulogic;
               o : out std_ulogic; p : out std_ulogic_vector(3 downto 1)); end component;
             for u : c use entity work.leaf port map (a => n, b => m, c => k, y => p, z => o);
             begin u : c port map (n => w, m => x, k => e, p(3) => r, p(2 downto 1) => q(1 downto 0), o => q(2)); end block;",
            "r <= w(5) and e; q <= (x(2) xor w(4)) & x(0) & w(3);",
        )],
    );
}

/// The expression is the value of a signal without a name (IEEE 1076-2008 6.5.6.3).
#[test]
fn an_actual_can_be_an_expression() {
    check(
        LEAF,
        LEAF_PORTS,
        &[
            (
                "",
                "u : entity work.leaf port map (a => not x, b => w and \"011\", c => e xor x(0),
                   y => q, z => r);",
                "q <= (not x(0) and (e xor x(0))) & '0' & not x(2); r <= w(3) xor not x(1);",
            ),
            (
                "function turned (v : std_ulogic_vector(2 downto 0)) return std_ulogic_vector is
                   variable t : std_ulogic_vector(0 to 2);
                 begin for i in 0 to 2 loop t(i) := v(i); end loop; return t; end;",
                "u : entity work.leaf port map (a => turned(w or \"000\"), b(0) => x(0) and e,
                   b(1 to 2) => std_ulogic_vector'(x(1) & w(4)), y => q, z => r);",
                "q <= w(3) & (x(0) and e) & w(5); r <= w(4) xor w(4);",
            ),
            (
                "",
                "u : entity work.leaf port map (a => \"100\", b => \"001\", y => q, z => r);",
                "q <= \"100\"; r <= '1';",
            ),
        ],
    );
}

/// A slice whose bounds depend on values is an expression too, as its name is not static (IEEE
/// 1076-2008 6.5.6.3, 8.1).
#[test]
fn an_actual_can_be_a_slice_that_moves() {
    let units = "library ieee; use ieee.std_logic_1164.all;
        package p is type r is record b : std_ulogic; v : std_ulogic_vector(3 downto 0); end record;
          type rows is array (natural range <>) of std_ulogic_vector(3 downto 0); end;
        library ieee; use ieee.std_logic_1164.all; use work.p.all;
        entity part is port (a : in std_ulogic_vector(3 downto 0); m : in rows(0 to 1); c : in std_ulogic;
          y : out std_ulogic_vector(3 downto 0); z : out std_ulogic_vector(0 to 3)); end;
        architecture rtl of part is begin y <= a xor (c & c & c & c); z <= m(0) and not m(1); end;";
    let ports = "a : in std_ulogic_vector(15 downto 0); up : in std_ulogic_vector(0 to 7);
        i : in natural range 0 to 3; n : in std_ulogic_vector(1 downto 0);
        y : out std_ulogic_vector(3 downto 0); z : out std_ulogic_vector(0 to 3)";
    let uses = "signal m : work.p.rows(0 to 3); signal s : work.p.r; signal t, t0, t1 : std_ulogic_vector(3 downto 0); signal t2 : std_ulogic;";
    let rows =
        "m <= (a(3 downto 0), up(0 to 3), a(7 downto 4), a(11 downto 8)); s <= (a(i), up(4 to 7));";
    let plain = |t: &str, c: &str, t0: &str, t1: &str| {
        format!(
            "{rows} t <= {t}; t0 <= {t0}; t1 <= {t1}; t2 <= {c}; y <= t xor (t2 & t2 & t2 & t2); z <= t0 and not t1;"
        )
    };
    let number = "to_integer(unsigned(n))";
    let at = |of: &str, step: u32, text: &dyn Fn(u32) -> String| {
        let all = (0..3).map(|k| format!("{} when {of} = {k} else ", text(k * step)));
        all.collect::<String>() + &text(3 * step)
    };
    let down = |low: u32| format!("a({} downto {low})", low + 3);
    let to = |left: u32| format!("up({left} to {})", left + 3);
    let row = |k: u32| format!("m({})", k.min(2));
    let after = |k: u32| format!("m({})", k.min(2) + 1);
    let all = [
        (
            "u : entity work.part port map (a => a(4 * i + 3 downto 4 * i), m => m(1 to 2), c => up(i), y => y, z => z);".to_owned(),
            plain(&at("i", 4, &down), &at("i", 1, &|k| format!("up({k})")), "m(1)", "m(2)"),
        ),
        // The same as part of an expression, in a conversion and with a formal part.
        (
            format!("u : entity work.part port map (a => not a({number} + 3 downto {number}), m(0) => up(i to i + 3),
               m(1) => std_ulogic_vector(unsigned(a(3 * i + 4 downto 3 * i + 1))), c => s.v(i), y => y, z => z);"),
            plain(
                &at(number, 1, &|k| format!("not {}", down(k))),
                &at("i", 1, &|k| format!("up({})", 7 - k)),
                &at("i", 1, &to),
                &at("i", 3, &|k| down(k + 1)),
            ),
        ),
        // A slice of rows, into a block.
        (
            "b : block port (a : in std_ulogic_vector(0 to 3); m : in work.p.rows(1 downto 0));
               port map (a => a(i + 3 downto i), m => m(minimum(i, 2) to minimum(i, 2) + 1)); begin
               y <= a; z <= m(1) and not m(0); end block;".to_owned(),
            plain(&at("i", 1, &down), "'0'", &at("i", 1, &row), &at("i", 1, &after)),
        ),
    ];
    for (body, plain) in all {
        check(units, ports, &[(uses, &format!("{rows} {body}"), &plain)]);
    }
    // The name of an output has to be static, so a slice that moves is an error of the source.
    let text = format!(
        "{units}\n{}",
        top(
            ports,
            uses,
            "u : entity work.part port map (a => t, m => m(0 to 1), c => '0', y => t(i downto i), z => z);"
        )
    );
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let Failure::Sources(all) = failed(word(&[source], "work", "top", Options::default())) else {
        panic!("{text}");
    };
    assert!(all[0].diagnostic.message.contains("static"), "{all:?}");
}

#[test]
fn a_conversion_is_between_the_port_and_the_actual() {
    let leaf = "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
        entity leaf is port (a : in unsigned(2 downto 0); b : in bit_vector(0 to 2);
          n : in integer range -4 to 7; y : out signed(0 to 2); z : out bit; k : out natural range 0 to 9);
        end;
        architecture rtl of leaf is begin
          y <= signed(a + 1); z <= b(0); k <= n when n > 0 else 0;
        end;";
    check(
        leaf,
        LEAF_PORTS,
        &[
            (
                "signal k : integer;",
                "u : entity work.leaf port map (a => unsigned(x), b => to_bitvector(w),
                   n => to_integer(unsigned(w)), std_ulogic_vector(y) => q,
                   to_stdulogic(z) => r, k => k);",
                "q <= std_ulogic_vector(unsigned(x) + 1); r <= w(5);",
            ),
            (
                "signal n : integer range -4 to 3; signal k : integer range -100 to 100; signal b : bit_vector(2 downto 0);
                 signal z : bit;",
                "n <= to_integer(signed(x)); b <= to_bitvector(w);
                 u : entity work.leaf port map (a => unsigned(w), b => b, n => n,
                   y => open, z => z, k => k);
                 q <= std_ulogic_vector(to_unsigned(k, 3)); r <= to_stdulogic(z);",
                "q <= x when x(0) = '0' else \"000\"; r <= w(5);",
            ),
        ],
    );
}

#[test]
fn instances_drive_the_parts_of_a_signal_and_read_others() {
    let buf = "library ieee; use ieee.std_logic_1164.all;
        entity inv is port (a : in std_ulogic; y : out std_ulogic); end;
        architecture rtl of inv is begin y <= not a; end;";
    check(
        buf,
        LEAF_PORTS,
        &[
            (
                "signal s : std_ulogic_vector(0 to 3);",
                "s(0) <= e; q <= s(1 to 3); r <= s(3) and w(4);
                 g : for i in 2 downto 0 generate
                   u : entity work.inv port map (a => s(i), y => s(i + 1)); end generate;",
                "q <= not e & e & not e; r <= not e and w(4);",
            ),
            (
                "type rows is array (0 to 1) of std_ulogic_vector(1 downto 0); signal s : rows;",
                "u : entity work.inv port map (a => x(0), y => s(1)(0));
                 v : entity work.inv port map (a => s(1)(0), y => s(0)(1));
                 s(0)(0) <= w(3); s(1)(1) <= w(4); q <= s(0) & s(1)(1); r <= s(1)(0);",
                "q <= x(0) & w(3) & w(4); r <= not x(0);",
            ),
        ],
    );
}

/// An output that the unit reads too, and one that goes through an instance into an output.
#[test]
fn an_output_can_be_read_inside() {
    let leaf = "library ieee; use ieee.std_logic_1164.all;
        entity leaf is port (a : in std_ulogic_vector(2 downto 0); y : out std_ulogic_vector(2 downto 0);
          z : buffer std_ulogic); end;
        architecture rtl of leaf is begin z <= a(0) xor a(2); y(2) <= a(2); y(1) <= z; y(0) <= y(2); end;";
    check(
        leaf,
        LEAF_PORTS,
        &[(
            "",
            "u : entity work.leaf port map (a => x, y => q, z => r);",
            "q <= x(0) & (x(0) xor x(2)) & x(0); r <= x(2) xor x(0);",
        )],
    );
}

#[test]
fn a_block_has_its_ports_from_its_port_map() {
    check(
        "",
        LEAF_PORTS,
        &[
            (
                "",
                "b : block
                   generic (n : natural := 1); generic map (n => 2);
                   port (a : in std_ulogic_vector(n downto 0); c, d : in std_ulogic := '1';
                     y : out std_ulogic_vector(0 to 2); z : out std_ulogic);
                   port map (a => x, c => e and w(3), y(0) => q(0), y(1 to 2) => q(2 downto 1), z => r);
                 begin y <= (a(2) and c, a(1), a(0)); z <= y(1) and d; end block;",
                "q <= x(1) & x(2) & (x(0) and e and w(3)); r <= x(1);",
            ),
            (
                "",
                "g : for i in 0 to 2 generate
                   b : block port (a : in std_ulogic; y : out std_ulogic);
                     port map (a => x(i) xor w(3 + i), y => q(i));
                   begin
                     c : block port (a : in std_ulogic; y : out std_ulogic); port map (a => a, y => y);
                     begin y <= not a; end block;
                   end block;
                 end generate; r <= e;",
                "q <= (not x(2) xor w(5)) & (not x(1) xor w(4)) & (not x(0) xor w(3)); r <= e;",
            ),
        ],
    );
}

/// IEEE 1076-2008 5.3.2.2: an array with a null range has no element, so its port has no bits.
#[test]
fn a_null_array_has_no_bits() {
    let leaf = "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
        entity leaf is generic (w, n : natural := 0);
          port (a : in std_ulogic_vector(w - 1 downto 0); m : in unsigned(n - 1 downto 0) := (others => '1');
            b : in std_ulogic; y : out std_ulogic_vector(w - 1 downto 0); z : out std_ulogic);
        end;
        architecture rtl of leaf is
          type rows is array (1 to n) of std_ulogic_vector(w - 1 downto 0); signal r : rows;
        begin
          r <= (others => a); y <= not a; z <= b when a = a and not (m = m) else '0';
        end;";
    let none = "signal s : std_ulogic_vector(3 to 2);";
    check(
        leaf,
        LEAF_PORTS,
        &[
            (
                "",
                "u : entity work.leaf port map (a => \"\", b => e, y => open, z => r); q <= x;",
                "q <= x; r <= e;",
            ),
            (
                none,
                "u : entity work.leaf port map (a => x(0 to -1), b => e, y => s, z => r);
                 q <= s & x & s;",
                "q <= x; r <= e;",
            ),
            (
                none,
                "u : entity work.leaf generic map (w => 3) port map (a => s & x, b => e, y => q, z => r);",
                "q <= not x; r <= e;",
            ),
            (
                "type pair is record v : std_ulogic_vector(3 to 2); end record; signal p : pair;
                 signal s : std_ulogic_vector(3 to 2);",
                "u : entity work.leaf port map (a => s(3 to 2), b => e, y => p.v, z => r); q <= x & p.v;",
                "q <= x; r <= e;",
            ),
            (
                none,
                "q <= x when s = \"\" else w; r <= e when s & x = x & s else '0';",
                "q <= x; r <= e;",
            ),
        ],
    );
    let text = format!(
        "{leaf}\n{}",
        top(
            LEAF_PORTS,
            none,
            "u : entity work.leaf port map (a => s, b => e, y => s, z => r); q <= x;"
        )
    );
    let ir = run("top", &text).ir;
    let names = |kind: OpKind| -> Vec<&str> {
        let ops = ir.ops_of(ir.modules()[0]).into_iter();
        ops.filter(|op| ir.op_kind(*op) == kind)
            .map(|op| ir.str(StrId::new(ir.op_attr(op)[0])))
            .collect()
    };
    assert_eq!(names(OpKind::Input), ["b"]);
    assert_eq!(names(OpKind::Output), ["z"]);
}

/// What `downto` computes for constants is the reference.
#[test]
fn an_operation_on_a_null_array_has_the_result_of_the_package() {
    let declare = |class: &str, [none, some]: [&str; 2]| {
        format!(
            "{class} nu : unsigned(-1 downto 0){none}; {class} ns : signed(0 to -1){none};
             {class} nv : std_ulogic_vector(3 to 2){none}; {class} nb : bit_vector(0 downto 1){none};
             {class} u : unsigned(2 downto 0){some}; {class} s : signed(0 to 2){some};
             {class} v : std_ulogic_vector(2 downto 0){some};"
        )
    };
    let values = "u <= \"101\"; s <= \"101\"; v <= \"101\";";
    for (ty, expressions) in [
        (
            "boolean",
            &[
                "nu = nu",
                "nu /= nu",
                "nu < u",
                "u >= nu",
                "ns = s",
                "ns /= 1",
                "3 > ns",
                "1 = nu",
                "nv = nv",
                "nv /= nv",
                "nv = v",
                "v /= nv",
                "nv < v",
                "v < nv",
                "nv <= nv",
                "nv > nv",
                "nb = nb",
                "nb < nb",
                "(nv & v) = v",
                "is_x(nv)",
                "std_match(nu, nu)",
                "to_integer(nu) = 0",
                "to_integer(ns) = 0",
            ][..],
        ),
        (
            "natural",
            &[
                "to_integer(resize(nu, 3))",
                "to_integer(resize(u & nu, 2))",
                "to_integer(unsigned'(nu & u))",
            ],
        ),
        (
            "std_ulogic_vector(2 downto 0)",
            &[
                "v & nv",
                "nv & v & nv",
                "std_ulogic_vector(nu + u) & v",
                "std_ulogic_vector(u - nu) & v",
                "std_ulogic_vector(ns * s) & v",
                "std_ulogic_vector(u / nu) & v",
                "std_ulogic_vector(nu / u) & v",
                "std_ulogic_vector(ns rem s) & v",
                "std_ulogic_vector(s mod ns) & v",
                "std_ulogic_vector(nu + 1) & v",
                "std_ulogic_vector(3 - ns) & v",
                "std_ulogic_vector(-ns) & v",
                "std_ulogic_vector(abs ns) & v",
                "std_ulogic_vector(maximum(nu, u)) & v",
                "std_ulogic_vector(minimum(s, ns)) & v",
                "(not nv) & v",
                "(nv xor nv) & v",
                "(nv nand nv) & v",
                "(nv sll 1) & v",
                "(nv srl 2) & v",
                "std_ulogic_vector(shift_left(nu, 2)) & v",
                "std_ulogic_vector(shift_right(ns, 2)) & v",
                "std_ulogic_vector(rotate_left(nu, 2)) & v",
                "to_stdulogicvector(nb) & v",
                "to_x01(nv) & v",
                "std_ulogic_vector(to_unsigned(0, 0)) & v",
                "std_ulogic_vector(resize(s, 0)) & v",
                "std_ulogic_vector(to_01(nu)) & v",
            ],
        ),
        (
            "std_ulogic",
            &[
                "and nv", "or nv", "xor nv", "nand nv", "nor nv", "xnor nv", "xor nu",
            ],
        ),
    ] {
        for e in expressions {
            let port = format!("y : out {ty}");
            let of = |d: String, body: String| run("top", &top(&port, &d, &body)).ir;
            let found = of(declare("signal", ["", ""]), format!("{values} y <= {e};"));
            let constant = format!(
                "{} constant y0 : {ty} := {e};",
                declare("constant", [" := \"\"", " := \"101\""])
            );
            check_equal(&found, &of(constant, "y <= y0;".to_owned()));
        }
    }
}

const GENERIC: &str = "library ieee; use ieee.std_logic_1164.all;
    entity leaf is generic (w : positive := 3; k : std_ulogic_vector(0 to 1) := \"10\");
      port (a : in std_ulogic_vector(w - 1 downto 0); y : out std_ulogic_vector(w - 1 downto 0)); end;
    architecture rtl of leaf is begin
      g : for i in a'range generate y(i) <= a(i) xor k(i mod 2); end generate;
    end;
    library ieee; use ieee.std_logic_1164.all;
    entity plain is port (a : in std_ulogic_vector(2 downto 0); y : out std_ulogic_vector(2 downto 0)); end;
    architecture other of plain is begin y <= a; end;
    architecture rtl of plain is begin y <= not a; end;";

/// Two instances have one module only when the generics and the architecture are the same.
#[test]
fn an_entity_has_a_module_for_each_set_of_its_generics() {
    let body = "u0 : entity work.leaf port map (x, q);
        u1 : entity work.leaf generic map (k => \"01\") port map (x, s);
        u2 : entity work.leaf generic map (w => 2, k => \"10\") port map (x(0 to 1), s(2 downto 1));
        u3 : entity work.leaf generic map (3, \"10\") port map (w, s);
        u4 : entity work.plain(other) port map (w, s);
        u5 : entity work.plain(rtl) port map (w, s);";
    let text = format!(
        "{GENERIC}\n{}",
        top(
            LEAF_PORTS,
            "signal s1, s3, s4, s5 : std_ulogic_vector(2 downto 0); signal s2 : std_ulogic_vector(1 downto 0);",
            &body
                .replace("(x, s)", "(x, s1)")
                .replace("s(2 downto 1)", "s2")
                .replace("\"10\") port map (w, s)", "\"10\") port map (w, s3)")
                .replace("(other) port map (w, s);", "(other) port map (w, s4);")
                .replace("(w, s);", "(w, s5);")
        )
    );
    let found = run("top", &text);
    let tree = tree(&found.ir);
    let [.., last] = tree.as_slice() else {
        panic!("{tree:?}");
    };
    let of = |name: &str| {
        let at = last.find(&format!("{name}: ")).unwrap() + name.len() + 2;
        last[at..].split([',', ']']).next().unwrap().to_owned()
    };
    let all: Vec<String> = ["u0", "u1", "u2", "u3", "u4", "u5"].map(of).to_vec();
    assert_eq!(all[0], all[3]);
    let mut others = all.clone();
    others.sort();
    others.dedup();
    assert_eq!(others, ["leaf", "leaf_1", "leaf_2", "plain", "plain_1"]);
    assert_eq!(tree.len(), 6);
    let sets = [("leaf_1", "leaf"), ("leaf_2", "leaf"), ("plain_1", "plain")];
    let sets = sets.map(|(n, of)| (n.to_owned(), of.to_owned()));
    assert_eq!(found.parameter_sets, sets);
    check(
        GENERIC,
        LEAF_PORTS,
        &[(
            "signal s, t : std_ulogic_vector(2 downto 0); signal v : std_ulogic_vector(0 to 1);",
            "u0 : entity work.leaf port map (x, q);
             u1 : entity work.leaf generic map (k => \"01\") port map (w, s);
             u2 : entity work.leaf generic map (2, \"01\") port map (x(1 to 2), v);
             u3 : entity work.plain(other) port map (w, t);
             r <= s(2) xor s(1) xor v(0) xor t(0);",
            "q <= x xor \"101\"; r <= w(5) xor not w(4) xor not x(1) xor w(3);",
        )],
    );
}

/// Neither an entity nor another copy has the name of a copy, and an entity of another library is
/// no copy of one.
#[test]
fn a_copy_has_a_name_of_its_own() {
    let leaf = |name: &str, value: &str| {
        format!(
            "{HEAD}entity {name} is generic (k : std_ulogic := '{value}');
             port (y : out std_ulogic); end;
             architecture rtl of {name} is begin y <= k; end;"
        )
    };
    let top = format!(
        "library other; {}",
        top(
            "q : out std_ulogic_vector(3 downto 0)",
            "",
            "u0 : entity work.leaf port map (q(0));
             u1 : entity work.leaf_1 port map (q(1));
             u2 : entity work.leaf generic map ('1') port map (q(2));
             u3 : entity other.leaf port map (q(3));"
        )
    );
    let (leaf, other) = (
        format!("{}{}", leaf("leaf", "0"), leaf("leaf_1", "1")),
        leaf("leaf", "1"),
    );
    let source = |library, path, text| Source {
        library,
        path,
        text,
    };
    let sources = [
        source("work", "leaf.vhd", leaf.as_str()),
        source("other", "other.vhd", other.as_str()),
        source("work", "top.vhd", top.as_str()),
    ];
    let found = word(&sources, "work", "top", Options::default()).unwrap();
    let mut names: Vec<_> = found
        .ir
        .modules()
        .iter()
        .map(|m| found.ir.module_name(*m))
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["leaf", "leaf_1", "leaf_2", "leaf_3", "top"]);
    assert_eq!(found.parameter_sets.len(), 1);
    let outputs = Machine::new(&found.ir).run(&[]);
    assert_eq!(outputs.iter().map(to_text).collect::<Vec<_>>(), ["1110"]);
}

/// The names are those of the path through the exchange.
#[test]
fn an_instance_has_the_names_of_the_blocks_around_it() {
    let text = format!(
        "{GENERIC}\n{}",
        top(
            "x : in std_ulogic_vector(8 downto 0); y : out std_ulogic_vector(8 downto 0)",
            "",
            "g : for i in 5 to 6 generate
               h : if i = 6 generate u : entity work.leaf port map (x(2 downto 0), y(2 downto 0));
               else generate b : block begin
                 u : entity work.leaf port map (x(5 downto 3), y(5 downto 3));
               end block; end generate;
             end generate;
             \\U V\\ : entity work.leaf port map (x(8 downto 6), y(8 downto 6));"
        )
    );
    let found = run("top", &text).ir;
    assert_eq!(
        tree(&found)[1],
        "top [g_0$h$b$u: leaf, g_1$h$u: leaf, \\U V\\: leaf]"
    );
}

/// A signal is undriven where the instance that reads it says so, and an instance is never left
/// out, whether or not something reads its outputs.
#[test]
fn an_instance_without_a_reader_stays() {
    let text = format!(
        "{LEAF}\n{}",
        top(
            "q : out std_ulogic",
            "signal s : std_ulogic_vector(2 downto 0);",
            "u : entity work.leaf port map (a => s, b => \"000\", y => open, z => open); q <= '0';"
        )
    );
    let found = run("top", &text);
    assert_eq!(tree(&found.ir), ["leaf []", "top [u: leaf]"]);
    assert_eq!(
        notes(&text, &found.notes),
        ["Undriven: signal `s` is read and has bits that nothing drives @ s"]
    );
}

#[test]
fn the_initial_value_of_a_signal_that_an_instance_drives_has_no_effect() {
    let text = format!(
        "{LEAF}\n{}",
        top(
            LEAF_PORTS,
            "signal s : std_ulogic_vector(2 downto 0) := \"111\";",
            "u : entity work.leaf port map (a => x, b => w, y => s, z => r); q <= s;"
        )
    );
    assert_eq!(
        notes(&text, &run("top", &text).notes),
        ["Ignored: the initial value of signal `s` has no effect where the signal is driven @ s"]
    );
}

#[test]
fn keep_has_no_effect_on_a_signal_without_a_store() {
    for (ty, value, is_noted) in [
        ("boolean", "true", true),
        ("string", "\"true\"", true),
        ("integer", "1", true),
        ("string", "\"yes\"", true),
        ("boolean", "false", false),
        ("string", "\"FALSE\"", false),
        ("integer", "0", false),
    ] {
        let text = top(
            "a : in std_ulogic; q : out std_ulogic",
            &format!(
                "attribute keep : {ty}; signal s : std_ulogic; attribute keep of s : signal is {value};"
            ),
            "s <= a; q <= s;",
        );
        let want =
            "Ignored: no register or latch holds `s`, so its attribute `keep` has no effect @ keep";
        let found = notes(&text, &run("top", &text).notes);
        assert_eq!(found, if is_noted { vec![want] } else { vec![] }, "{value}");
    }
}

/// The ops of a chain of instances in one unit, and of a unit that instantiates itself.
#[test]
fn a_deep_or_wide_hierarchy_has_linear_ops() {
    let leaf = "library ieee; use ieee.std_logic_1164.all;
        entity leaf is port (a : in std_ulogic; y : out std_ulogic); end;
        architecture rtl of leaf is begin y <= not a; end;
        library ieee; use ieee.std_logic_1164.all;
        entity deep is generic (n : natural); port (a : in std_ulogic; y : out std_ulogic); end;
        architecture rtl of deep is signal s : std_ulogic; begin
          last : if n = 0 generate y <= a; else generate
            u : entity work.deep generic map (n - 1) port map (not a, s); y <= s; end generate; end;";
    let size = |n: usize| {
        let wide = format!("signal s : std_ulogic_vector(0 to {n});");
        let body = format!(
            "s(0) <= a; g : for i in 1 to {n} generate u : entity work.leaf port map (s(i - 1), s(i));
             end generate; d : entity work.deep generic map ({}) port map (s({n}), y);",
            n / 8
        );
        let text = format!(
            "{leaf}\n{}",
            top("a : in std_ulogic; y : out std_ulogic", &wide, &body)
        );
        let ir = run("top", &text).ir;
        ir.modules()
            .iter()
            .map(|m| ir.ops_of(*m).len())
            .sum::<usize>()
    };
    let (small, large) = (size(160), size(320));
    assert!(large <= 2 * small, "{small} {large}");
}

#[test]
fn a_cycle_of_instances_through_other_bits_is_no_cycle() {
    let leaf = "library ieee; use ieee.std_logic_1164.all;
        entity leaf is port (a : in std_ulogic_vector(1 downto 0); y : out std_ulogic_vector(1 downto 0)); end;
        architecture rtl of leaf is begin y(0) <= a(0); y(1) <= a(1); end;";
    check(
        leaf,
        LEAF_PORTS,
        &[(
            "signal s, t : std_ulogic_vector(1 downto 0);",
            "u : entity work.leaf port map (a(0) => e, a(1) => s(0), y => s);
             q <= s & s(1); r <= s(0);",
            "q <= e & e & e; r <= e;",
        )],
    );
    // One item drives both bits, and an instance makes one of the other: it reads that one alone.
    let bit = "library ieee; use ieee.std_logic_1164.all;
        entity leaf is port (a : in std_ulogic; y : out std_ulogic); end;
        architecture rtl of leaf is begin y <= not a; end;";
    let signals = "signal s : std_ulogic_vector(1 downto 0); signal z : std_ulogic;";
    let body = "s <= z & e; u : entity work.leaf port map (a => not s(0), y => z); q <= s & s(1); r <= s(0);";
    check(
        bit,
        LEAF_PORTS,
        &[(signals, body, "q <= e & e & e; r <= e;")],
    );
    let ir = run("top", &format!("{bit}\n{}", top(LEAF_PORTS, signals, body))).ir;
    let ops = ir.ops_of(*ir.modules().last().unwrap());
    let instance = ops.into_iter().find(|op| ir.op_kind(*op) == OpKind::Inst);
    let inverter = ir.value_op(ir.op_args(instance.unwrap())[0]);
    let maker = ir.value_op(ir.op_args(inverter)[0]);
    assert_eq!(ir.op_kind(maker), OpKind::Input, "{}", print(&ir));
}

fn refused_with(units: &str, all: &[(&str, &str, &str)]) {
    for (declarations, body, want) in all {
        let text = format!("{units}\n{}", top(PORTS, declarations, body));
        assert_eq!(refused(&text, "top"), [*want], "{body}");
    }
}

#[test]
fn a_port_map_without_a_form_is_refused_at_its_place() {
    let leaf = "library ieee; use ieee.std_logic_1164.all;
        entity leaf is port (a : in std_ulogic; y : out std_ulogic); end;
        architecture rtl of leaf is begin y <= a; end;
        library ieee; use ieee.std_logic_1164.all;
        entity wide is port (a : in std_ulogic_vector(2 downto 0);
          y : out std_ulogic_vector(2 downto 0)); end;
        architecture rtl of wide is begin y <= a; end;
        library ieee; use ieee.std_logic_1164.all;
        entity pad is port (p : inout std_logic); end; architecture rtl of pad is begin end;";
    let function = "function f (x : std_ulogic) return std_ulogic is begin return not x; end;";
    refused_with(
        leaf,
        &[
            (
                function,
                "l : entity work.leaf port map (a => clk, f(y) => q);",
                "call of a user subprogram @ q",
            ),
            (
                function,
                "l : entity work.leaf port map (a => f(clk), y => q);",
                "call of a user subprogram @ f(clk)",
            ),
            (
                "signal s : std_logic;",
                "l : entity work.leaf port map (a => clk, y => s); s <= a(0); q <= s;",
                "signal `s` with several drivers @ s",
            ),
            (
                "",
                "l : entity work.wide port map (a => a, y => v(2 downto 0)); v(3) <= clk;",
                "array of length 4 where 3 is needed @ a",
            ),
            (
                "",
                "l : entity work.leaf port map (a => 'Z', y => q);",
                "'Z' where no three-state driver is @ 'Z'",
            ),
            (
                "",
                "l : entity work.wide port map (a(0) => clk, a(2 downto 1) => \"Z0\", y => open);",
                "'Z' where no three-state driver is @ \"Z0\"",
            ),
            (
                "attribute keep : boolean; attribute keep of b : label is true;",
                "b : block begin end block;",
                "attribute `keep` @ keep",
            ),
            (
                "signal s : std_logic;",
                "l : entity work.pad port map (s);",
                "port of mode inout @ p",
            ),
            (
                "",
                "b : block port (p : inout std_ulogic); port map (p => q); begin end block;",
                "port of mode inout @ p",
            ),
            (
                "",
                "b : block port (p : linkage std_ulogic); port map (p => q); begin end block;",
                "port of mode linkage @ p",
            ),
        ],
    );
    check_refused(&[(
        "attribute foreign : string; attribute foreign of rtl : architecture is \"x\";",
        "",
        "attribute `foreign` @ foreign",
    )]);
}

/// The fault of a unit is reported once, and what is around its instances too.
#[test]
fn every_unit_of_one_run_is_reported() {
    let leaf = "library ieee; use ieee.std_logic_1164.all;
        entity leaf is port (a : in std_ulogic; y : out std_ulogic); end;
        architecture rtl of leaf is begin y <= a when a = '1' else 'Z'; end;
        library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
        entity power is port (a : in unsigned(3 downto 0); y : out std_ulogic); end;
        architecture rtl of power is begin y <= '1' when 5 ** to_integer(a) = 5 else '0'; end;";
    let text = format!(
        "{leaf}\n{}",
        top(
            PORTS,
            "function f (x : std_ulogic) return std_ulogic is begin return not x; end;",
            "l : entity work.leaf port map (a => clk, f(y) => q);
             v1 : entity work.leaf port map (a => clk, y => v(0));
             p : entity work.power port map (a => u, f(y) => v(1));
             k <= 3 ** to_integer(u);"
        )
    );
    assert_eq!(
        refused(&text, "top"),
        [
            "three-state driver @ y <= a when a = '1' else 'Z';",
            "exponentiation that is not static @ 5 ** to_integer(a)",
            "call of a user subprogram @ q",
            "call of a user subprogram @ v(1)",
            "exponentiation that is not static @ 3 ** to_integer(u)",
        ]
    );
}

fn failed(result: Result<Elaborated, Failure>) -> Failure {
    match result {
        Ok(found) => panic!("{}", print(&found.ir)),
        Err(failure) => failure,
    }
}

/// Without a library set there is no cell to bind to.
#[test]
fn a_component_without_an_entity_needs_a_cell() {
    let text = top(
        PORTS,
        "component c is port (x : in std_ulogic); end component;",
        "l : c port map (x => clk);",
    );
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let Failure::Cells(all) = failed(word(&[source], "work", "top", Options::default())) else {
        panic!("another failure");
    };
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].code().as_str(), "RTL0267");
    assert_eq!(
        all[0].message,
        "black box `c` as cell `c`: no library set is loaded"
    );
}
