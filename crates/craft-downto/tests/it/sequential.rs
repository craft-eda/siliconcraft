//! Registers and instances together. A design is run step by step beside one of the same meaning
//! without instances.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_downto::{Options, Source, word};
use craft_word::{OpKind, StrId, WordIr};

use crate::generated::Gen;
use crate::instances::tree;
use crate::machine::Machine;
use crate::word::{notes, print, refused, run, top};

/// Whether the word IR has no error, such as a cycle of logic.
fn is_sound(ir: &WordIr) -> bool {
    let regions = craft_db::Design::new().dp_regions.clone();
    craft_word::verify(ir, &regions, &craft_word::VerifyOptions::structural(0)).is_ok()
}

const PORTS: &str = "c, r, e : in std_ulogic; d : in std_ulogic_vector(3 downto 0);
    i : in natural range 0 to 3; q : out std_ulogic_vector(3 downto 0); y : out std_ulogic";

/// Runs `top` with each body beside `units`, and with the body without an instance.
fn check(units: &str, all: &[(&str, &str, &str)]) {
    for (declarations, body, plain) in all {
        let text = format!("{units}\n{}", top(PORTS, declarations, body));
        let want = top(PORTS, declarations, plain);
        let (found, want) = (run("top", &text).ir, run("top", &want).ir);
        assert!(is_sound(&found), "{text}\n{}", print(&found));
        let mut machines = [Machine::new(&found), Machine::new(&want)];
        let mut random = Gen { state: 1 };
        for step in 0..200 {
            // The first step is a reset. The clock does not move with the others.
            let is_clock = random.below(2) == 0;
            let [r, e, d, i] = [
                u64::from(step == 0 || random.below(16) == 0),
                random.below(2),
                random.below(16),
                random.below(4),
            ];
            let values = machines.each_mut().map(|machine| {
                if is_clock {
                    machine.set("c", step / 2 % 2);
                } else {
                    machine.set("r", r);
                    machine.set("e", e);
                    machine.set("d", d);
                    machine.set("i", i);
                }
                machine.step();
                (machine.bits("q"), machine.bits("y"))
            });
            assert_eq!(values[0], values[1], "{step}: {text}\n{}", print(&found));
        }
    }
}

const UNITS: &str = "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
    entity add is port (a : in std_ulogic_vector(3 downto 0); s : in std_ulogic_vector(3 downto 0);
      y : out std_ulogic_vector(3 downto 0); z : out std_ulogic); end;
    architecture rtl of add is begin
      y <= std_ulogic_vector(unsigned(a) + unsigned(s)); z <= a(3) xor s(0); end;
    library ieee; use ieee.std_logic_1164.all;
    entity gate is port (a, b : in std_ulogic; y : out std_ulogic); end;
    architecture rtl of gate is begin y <= a and b; end;
    library ieee; use ieee.std_logic_1164.all;
    entity reg is generic (w : positive := 4; rv : std_ulogic_vector := \"0110\"; level : natural := 0);
      port (c, r : in std_ulogic; e : in std_ulogic := '1'; d : in std_ulogic_vector(w - 1 downto 0);
        q : out std_ulogic_vector(w - 1 downto 0) := (others => '1')); end;
    architecture rtl of reg is begin
      deep : if level > 0 generate
        u : entity work.reg generic map (w, rv, level - 1) port map (c, r, e, d, q);
      else generate
        process (c, r) begin if r = '1' then q <= rv;
          elsif rising_edge(c) then if e = '1' then q <= d; end if; end if; end process;
      end generate; end;";

const PLAIN: &str = "process (c, r) begin if r = '1' then s <= \"0110\";
    elsif rising_edge(c) then if e = '1' then s <= t; end if; end if; end process;";

#[test]
fn a_register_reads_what_an_instance_makes_of_it() {
    let signals = "signal s, t : std_ulogic_vector(3 downto 0);";
    check(
        UNITS,
        &[
            // The register is outside or inside an instance: both break the cycle.
            (
                signals,
                &format!("u : entity work.add port map (s, d, t, y); q <= s; {PLAIN}"),
                &format!(
                    "t <= std_ulogic_vector(unsigned(s) + unsigned(d)); y <= s(3) xor d(0); q <= s; {PLAIN}"
                ),
            ),
            (
                signals,
                "u : entity work.add port map (s, d, t, y); q <= s;
                 f : entity work.reg port map (c, r, e, t, s);",
                &format!(
                    "t <= std_ulogic_vector(unsigned(s) + unsigned(d)); y <= s(3) xor d(0); q <= s; {PLAIN}"
                ),
            ),
            (
                signals,
                "f : entity work.reg port map (c => c, r => r, e => e, d => not s, q => s); q <= s; y <= s(1);",
                &format!("t <= not s; q <= s; y <= s(1); {PLAIN}"),
            ),
        ],
    );
}

/// A slice of a register whose bounds depend on values is an actual, and one of a signal is what
/// a register in an instance takes.
#[test]
fn a_slice_that_moves_goes_from_a_register_to_an_instance() {
    let signals =
        "signal s, t, n : std_ulogic_vector(3 downto 0); signal w : std_ulogic_vector(0 to 9);
        type rows is array (0 to 3) of std_ulogic_vector(3 downto 0); signal m : rows;";
    let wide = "process (c, r) begin if r = '1' then w <= \"1001110101\";
        elsif rising_edge(c) then w <= w(4 to 9) & d; end if; end process;
        process (c) begin if rising_edge(c) then m(i) <= d; end if; end process;";
    let taken = "t <= w(0 to 3) when i = 0 else w(2 to 5) when i = 1 else w(4 to 7) when i = 2 else w(6 to 9);";
    check(
        UNITS,
        &[
            (
                signals,
                &format!("{wide} u : entity work.add port map (w(2 * i to 2 * i + 3), d, q, y);"),
                &format!(
                    "{wide} {taken} q <= std_ulogic_vector(unsigned(t) + unsigned(d)); y <= t(3) xor d(0);"
                ),
            ),
            // The data and the enable of a register in an instance.
            (
                signals,
                &format!(
                    "{wide} f : entity work.reg port map (c, r, w(i), not w(i + i to i + i + 3), s);
                     q <= s; y <= '0';"
                ),
                &format!(
                    "{wide} {taken} n <= not t; q <= s; y <= '0';
                     process (c, r) begin if r = '1' then s <= \"0110\"; elsif rising_edge(c) then
                       if w(i) = '1' then s <= n; end if; end if; end process;"
                ),
            ),
            // A row of an array in a register, and a slice of one.
            (
                signals,
                &format!(
                    "{wide} u : entity work.add port map (a => m(i), s(3 downto 2) => m(1)(i mod 2 + 1 downto i mod 2),
                       s(1 downto 0) => \"01\", y => q, z => y);"
                ),
                &format!(
                    "{wide} t <= m(0) when i = 0 else m(1) when i = 1 else m(2) when i = 2 else m(3);
                     n <= m(1)(1 downto 0) & \"01\" when i = 0 or i = 2 else m(1)(2 downto 1) & \"01\";
                     q <= std_ulogic_vector(unsigned(t) + unsigned(n)); y <= t(3) xor n(0);"
                ),
            ),
        ],
    );
}

/// A cycle that no register breaks stays one, for the check of the Word IR.
#[test]
fn a_cycle_of_logic_through_an_instance_is_found() {
    let text = format!(
        "{UNITS}\n{}",
        top(
            PORTS,
            "signal s : std_ulogic;",
            "u : entity work.gate port map (s, e, s); y <= s; q <= d;"
        )
    );
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let found = word(&[source], "work", "top", Options::default()).unwrap();
    assert!(!is_sound(&found.ir));
}

#[test]
fn an_output_of_an_instance_is_a_clock_a_reset_or_an_enable() {
    let signals = "signal s, t : std_ulogic_vector(3 downto 0); signal g : std_ulogic;";
    let of = |clock: &str, reset: &str, enable: &str| {
        format!(
            "q <= s; y <= g; process (all) begin if {reset} then s <= \"1001\";
             elsif rising_edge({clock}) then if {enable} then s <= d; end if; end if; end process;"
        )
    };
    let gate = "u : entity work.gate port map (c, e, g);";
    let reset = "u : entity work.gate port map (r, e, g);";
    let of_d = "u : entity work.gate port map (d(0), e, g);";
    let (level, high) = ("r = '1'", "true");
    check(
        UNITS,
        &[
            (
                signals,
                &format!("{gate} {}", of("g", level, high)),
                &format!("g <= c and e; {}", of("g", level, high)),
            ),
            (
                signals,
                &format!("{reset} {}", of("c", "g = '1'", high)),
                &format!("g <= r and e; {}", of("c", "g = '1'", high)),
            ),
            (
                signals,
                &format!("{of_d} {}", of("c", level, "g = '1'")),
                &format!("g <= d(0) and e; {}", of("c", level, "g = '1'")),
            ),
            // All three of them, into an instance.
            (
                "signal s : std_ulogic_vector(3 downto 0); signal g, h, k : std_ulogic;",
                "u : entity work.gate port map (c, '1', g); v : entity work.gate port map (r, r, h);
                 w : entity work.gate port map (e, d(1), k);
                 f : entity work.reg port map (g, h, k, d, s); q <= s; y <= '0';",
                "q <= s; y <= '0'; process (c, r) begin if r = '1' then s <= \"0110\"; elsif rising_edge(c) then
                   if (e and d(1)) = '1' then s <= d; end if; end if; end process;",
            ),
        ],
    );
}

/// The generics give the width, the value of the reset and how deep the register is.
#[test]
fn a_register_below_several_levels_has_the_values_of_its_generics() {
    let text = "f : entity work.reg generic map (3, \"101\", 3) port map (c, r, e, d(2 downto 0), q(3 downto 1));
        h : entity work.reg generic map (w => 1, rv => \"1\", level => 1)
          port map (c => not c, r => r, d(0) => d(3), q(0) => q(0)); y <= '1';";
    let signals = "signal s : std_ulogic_vector(3 downto 0);";
    check(
        UNITS,
        &[(
            signals,
            text,
            "q <= s; y <= '1';
             process (c, r) begin if r = '1' then s(3 downto 1) <= \"101\"; elsif rising_edge(c) then
               if e = '1' then s(3 downto 1) <= d(2 downto 0); end if; end if; end process;
             process (c, r) begin if r = '1' then s(0) <= '1'; elsif falling_edge(c) then
               s(0) <= d(3); end if; end process;",
        )],
    );
}

#[test]
fn an_array_in_a_register_is_connected_in_parts() {
    let signals = "type rows is array (0 to 3) of std_ulogic_vector(3 downto 0); signal m : rows;
        signal t : std_ulogic_vector(3 downto 0);";
    let write =
        "process (c, r) begin if r = '1' then m <= (others => \"0011\"); elsif rising_edge(c) then
        m(i) <= t; end if; end process;";
    let plain = "t <= std_ulogic_vector(unsigned(m(1)) + unsigned(d)); y <= m(1)(3) xor d(0);";
    check(
        UNITS,
        &[
            (
                signals,
                &format!("{write} u : entity work.add port map (m(1), d, t, y); q <= m(i);"),
                &format!("{write} {plain} q <= m(i);"),
            ),
            (
                signals,
                &format!(
                    "{write} t <= d xor m(3); u : entity work.add port map (a(3) => m(2)(0), a(2) => m(0)(3),
                       a(1 downto 0) => m(3)(2 downto 1), s => m(i), y => q, z => y);"
                ),
                &format!(
                    "{write} t <= d xor m(3);
                     q <= std_ulogic_vector(unsigned'(m(2)(0) & m(0)(3) & unsigned(m(3)(2 downto 1))) + unsigned(m(i)));
                     y <= m(2)(0) xor m(i)(0);"
                ),
            ),
            // Each row is the register of an instance.
            (
                "type rows is array (0 to 3) of std_ulogic_vector(3 downto 0); signal m : rows;",
                "g : for k in rows'range generate signal w : std_ulogic; begin w <= '1' when i = k else '0';
                   u : entity work.reg generic map (rv => \"0011\") port map (c, r, w, d, m(k)); end generate;
                 q <= m(i); y <= m(2)(1);",
                "process (c, r) begin if r = '1' then m <= (others => \"0011\"); elsif rising_edge(c) then
                   m(i) <= d; end if; end process; q <= m(i); y <= m(2)(1);",
            ),
        ],
    );
}

/// A port of a block with a constant is one in an asynchronous branch, as its signal is.
#[test]
fn a_constant_port_of_a_block_is_an_asynchronous_value() {
    let register = |value: &str| {
        format!(
            "process (all) begin if r = '1' then s <= {value}; elsif rising_edge(c) then s <= d; end if; end process;"
        )
    };
    let signals = "signal s : std_ulogic_vector(3 downto 0);";
    let plain = format!("q <= s; y <= '0'; {}", register("\"0101\""));
    let block = |ports: &str, map: &str| {
        format!(
            "q <= s; y <= '0'; b : block port ({ports}); port map ({map}); begin {} end block;",
            register("v")
        )
    };
    let port = "v : in std_ulogic_vector(3 downto 0)";
    check(
        UNITS,
        &[
            (signals, &block(port, "\"0101\""), &plain),
            (
                signals,
                &block(&format!("{port} := \"0101\""), "open"),
                &plain,
            ),
            (
                signals,
                &block(port, "v(3 downto 2) => \"01\", v(1) => '0', v(0) => '1'"),
                &plain,
            ),
        ],
    );
    // An input of an instance has a value of its own in each instance.
    let text = format!(
        "library ieee; use ieee.std_logic_1164.all;
         entity leaf is port (c, r, v, d : in std_ulogic; s : out std_ulogic); end;
         architecture rtl of leaf is begin {} end;\n{}",
        register("v"),
        top(
            PORTS,
            "",
            "u : entity work.leaf port map (c, r, '1', e, y);"
        )
    );
    assert_eq!(
        refused(&text, "top"),
        ["asynchronous value that is not constant @ s <= v;"]
    );
}

/// The value in the declaration of a port: a default for an input, and nothing for an output
/// that a register drives. An output that nothing drives keeps it.
#[test]
fn the_initial_value_of_a_port_of_an_instance_has_its_effect() {
    let leaf = "library ieee; use ieee.std_logic_1164.all;
        entity leaf is port (c : in std_ulogic; d : in std_ulogic := '0'; n : in std_ulogic_vector(1 downto 0) := \"10\";
          q : out std_ulogic := '1'; k : out std_ulogic_vector(2 downto 0) := \"110\"); end;
        architecture rtl of leaf is begin process (c) begin
          if rising_edge(c) then q <= d xor n(1) xor n(0); end if; end process; end;";
    let signals = "signal s : std_ulogic;";
    let plain = |data: &str| {
        format!(
            "q <= s & \"110\"; y <= '0'; process (c) begin if rising_edge(c) then s <= {data}; end if; end process;"
        )
    };
    check(
        leaf,
        &[
            (
                signals,
                "u : entity work.leaf port map (c => c, q => q(3), k => q(2 downto 0)); y <= '0';",
                &plain("'1'"),
            ),
            (
                signals,
                "u : entity work.leaf port map (c => c, d => e, n => open, q => q(3), k => q(2 downto 0)); y <= '0';",
                &plain("not e"),
            ),
            (
                signals,
                "u : entity work.leaf port map (c, e, d(1 downto 0), q(3), q(2 downto 0)); y <= '0';",
                &plain("e xor d(1) xor d(0)"),
            ),
        ],
    );
    let text = format!(
        "{leaf}\n{}",
        top(
            PORTS,
            "",
            "u : entity work.leaf port map (c => c, q => y); q <= d;"
        )
    );
    assert_eq!(
        notes(&text, &run("top", &text).notes),
        [
            "Ignored: the initial value of `q` has no effect: a register or latch starts unknown @ q <= d xor n(1) xor n(0);"
        ]
    );
}

/// The names of the instances and the stores of the last module.
fn names(ir: &WordIr) -> Vec<String> {
    let ops = ir.ops_of(*ir.modules().last().unwrap()).into_iter();
    let name = |op| match ir.op_kind(op) {
        OpKind::Inst | OpKind::Reg | OpKind::Latch => {
            Some(ir.str(StrId::new(ir.op_attr(op)[1])).to_owned())
        }
        _ => None,
    };
    let mut all: Vec<String> = ops.filter_map(name).collect();
    all.sort();
    all
}

/// A label can read as another block or as the number of a process. The registers have their names
/// first, then the instances, each in the order of elaboration.
#[test]
fn an_instance_and_a_register_do_not_share_a_name() {
    let process = "process (c) variable v : std_ulogic; begin
        if rising_edge(c) then y <= v; v := e; end if; end process;";
    let instance = |label: &str, at: u32| {
        format!("{label} : entity work.gate port map (d({at}), e, q({at}));")
    };
    let (v, u) = (instance("v", 0), instance("u", 0));
    for (body, want) in [
        (
            format!("{process} p0 : block begin {v} end block;"),
            ["p0$v", "p0$v_1", "y"].as_slice(),
        ),
        (
            format!(
                "{process} p0 : block begin {v} {} end block;",
                instance("v_1", 1)
            ),
            &["p0$v", "p0$v_1", "p0$v_2", "y"],
        ),
        (
            format!(
                "g : for k in 2 to 2 generate {u} end generate; g_0 : block begin {} end block;",
                instance("u", 1)
            ),
            &["g_0$u", "g_0$u_1"],
        ),
        // An extended identifier keeps its backslashes and its case.
        (
            format!("{process} p0 : block begin {v} end block; {}", instance("\\p0$v\\", 1)),
            &["\\p0$v\\", "p0$v", "p0$v_1", "y"],
        ),
        (
            format!("{u} {}", instance("\\u\\", 1)),
            &["\\u\\", "u"],
        ),
        (
            format!(
                "{u} b : block signal u : std_ulogic; begin process (c) begin if rising_edge(c) then u <= e; end if;
                 end process; y <= u; end block;"
            ),
            &["b$u", "u"],
        ),
    ] {
        let text = format!("{UNITS}\n{}", top(PORTS, "", &body));
        let found = run("top", &text).ir;
        assert_eq!(names(&found), want, "{body}");
        assert!(is_sound(&found));
    }
}

/// The registers and latches of the last module, each with whether it has the flag `keep`.
fn kept(ir: &WordIr) -> Vec<(String, bool)> {
    let ops = ir.ops_of(*ir.modules().last().unwrap()).into_iter();
    let stores = ops.filter(|&op| matches!(ir.op_kind(op), OpKind::Reg | OpKind::Latch));
    let name = |op| ir.str(StrId::new(ir.op_attr(op)[1])).to_owned();
    let mut all: Vec<_> = stores.map(|op| (name(op), ir.op_keep(op))).collect();
    all.sort();
    all
}

/// Every register and latch that holds a bit of a signal or variable with the attribute has the
/// flag, and no other one.
#[test]
fn each_store_of_a_kept_object_has_the_flag() {
    let vector = "signal s, t : std_ulogic_vector(3 downto 0);";
    let rows = "type rows is array (0 to 3) of std_ulogic_vector(3 downto 0);
        type all_of is record n : std_ulogic; m : rows; end record; signal m : rows; signal s : all_of;";
    for (declarations, kept_one, body, want) in [
        (
            vector,
            "s : signal",
            "process (c) begin if rising_edge(c) then s <= d; t <= s; end if; end process; q <= t;",
            [("s[3:0]", true), ("t[3:0]", false)].as_slice(),
        ),
        // The branch sets two bits, and each half is a register.
        (
            vector,
            "s : signal",
            "process (c, r) begin if r = '1' then s(1 downto 0) <= \"01\"; elsif rising_edge(c) then
               s <= d; end if; end process; q <= s;",
            &[("s[1:0]", true), ("s[3:2]", true)],
        ),
        // Two processes drive it.
        (
            vector,
            "s : signal",
            "process (c) begin if rising_edge(c) then s(0) <= d(0); end if; end process;
             process (all) begin if e then s(3 downto 1) <= d(3 downto 1); end if; end process; q <= s;",
            &[("s[0]", true), ("s[3:1]", true)],
        ),
        (
            rows,
            "m : signal",
            "process (c) begin if rising_edge(c) then m(i) <= d; end if; end process; q <= m(1);",
            &[("m[0:3][3:0]", true)],
        ),
        // The array in a record is a register of its own.
        (
            rows,
            "s : signal",
            "process (c) begin if rising_edge(c) then s.n <= e; s.m(i) <= d; end if; end process;
             q <= s.m(1); y <= s.n;",
            &[("s.m[0:3][3:0]", true), ("s.n", true)],
        ),
        // A port is a signal.
        (
            "",
            "y : signal",
            "process (c) begin if rising_edge(c) then y <= e; q <= d; end if; end process;",
            &[("q[3:0]", false), ("y", true)],
        ),
    ] {
        let declarations = format!(
            "{declarations} attribute keep : boolean; attribute keep of {kept_one} is true;"
        );
        check_kept(&declarations, body, want);
        // Without the attribute no register has the flag.
        let plain: Vec<_> = want.iter().map(|(name, _)| (*name, false)).collect();
        check_kept(&declarations.replace("is true", "is false"), body, &plain);
    }
    // Nothing reads the register, so only the flag holds it.
    for (value, want) in [("true", [("s[3:0]", true)].as_slice()), ("false", &[])] {
        check_kept(
            &format!("{vector} attribute keep : boolean; attribute keep of s : signal is {value};"),
            "process (c) begin if rising_edge(c) then s <= d; end if; end process; q <= d;",
            want,
        );
    }
    let process = |name: &str| {
        format!(
            "process (c) variable v, w : std_ulogic; attribute keep : string;
             attribute keep of {name} : variable is \"true\"; begin
             if rising_edge(c) then y <= v xor w; v := e; w := not e; end if; end process;"
        )
    };
    check_kept(
        "",
        &process("v"),
        &[("p0$v", true), ("p0$w", false), ("y", false)],
    );
    check_kept(
        "",
        &process("w"),
        &[("p0$v", false), ("p0$w", true), ("y", false)],
    );
}

fn check_kept(declarations: &str, body: &str, want: &[(&str, bool)]) {
    let text = top(PORTS, declarations, body);
    let found = run("top", &text);
    let want: Vec<_> = (want.iter().map(|(name, keep)| ((*name).to_owned(), *keep))).collect();
    assert_eq!(kept(&found.ir), want, "{text}");
    let of_keep = found.notes.iter().filter(|n| n.message.contains("`keep`"));
    assert_eq!(of_keep.count(), 0, "{text}");
}

/// The flag is on registers and latches only, so an attribute that gives none has a note.
#[test]
fn what_keep_does_not_hold_is_noted() {
    let none = |name| {
        format!(
            "Ignored: no register or latch holds `{name}`, so its attribute `keep` has no effect @ keep"
        )
    };
    let part = "Ignored: a register or latch holds only a part of `s`, so its attribute `keep` has \
                no effect on the rest @ keep";
    for (body, want) in [
        ("s <= d;", none("s")),
        // An instance has the register.
        ("u : entity work.reg port map (c, r, e, d, s);", none("s")),
        (
            "process (c) begin if rising_edge(c) then s(0) <= e; end if; end process; s(3 downto 1) <= d(3 downto 1);",
            part.to_owned(),
        ),
        // A latch that never opens is a constant.
        (
            "process (all) begin if false then s <= d; end if; end process;",
            none("s"),
        ),
    ] {
        let declarations = "signal s : std_ulogic_vector(3 downto 0) := \"0000\";
            attribute keep : boolean; attribute keep of s : signal is true;";
        let body = format!("q <= s; y <= e; {body}");
        let text = format!("{UNITS}\n{}", top(PORTS, declarations, &body));
        let all = notes(&text, &run("top", &text).notes);
        let of_keep: Vec<_> = all.iter().filter(|n| n.contains("`keep`")).collect();
        assert_eq!(of_keep, [&want], "{body}");
    }
    let text = top(
        PORTS,
        "",
        "process (c) variable v : std_ulogic; attribute keep : boolean; attribute keep of v : variable is true;
         begin if rising_edge(c) then v := e; y <= v; end if; end process;",
    );
    let all = notes(&text, &run("top", &text).notes);
    assert!(all.contains(&none("v")), "{all:?}");
}

/// A package and a subprogram have no register, so `keep` of what they declare has one note for
/// each name, however often a unit uses it.
#[test]
fn keep_in_a_package_or_a_subprogram_is_noted_once() {
    let package = |value: &str| {
        format!(
            "library ieee; use ieee.std_logic_1164.all;
             package p is signal s, t : std_ulogic; attribute keep : string;
               attribute keep of s, t : signal is {value};
               function f (x : std_ulogic) return std_ulogic; end;
             package body p is function f (x : std_ulogic) return std_ulogic is
               variable v : std_ulogic; attribute keep of v : variable is {value};
               begin v := not x; return v; end; end;\n"
        )
    };
    let leaf = "library ieee; use ieee.std_logic_1164.all;
        entity leaf is port (a : in std_ulogic; y : out std_ulogic); end;
        architecture rtl of leaf is
          function g (x : std_ulogic) return std_ulogic is
            variable u, w : std_ulogic; attribute keep : boolean;
            attribute keep of all : variable is true;
          begin u := x; w := u; return w; end;
          component other is port (a : in std_ulogic); end component;
          attribute hint : string; attribute hint of other : component is \"keep\";
        begin y <= work.p.f(g(a)) xor g(work.p.f(a)); end;
        architecture old of leaf is
          function g (x : std_ulogic) return std_ulogic is
            variable v : std_ulogic; attribute keep : boolean; attribute keep of v : variable is true;
          begin v := x; return v; end;
        begin y <= g(a); end;
        architecture last of leaf is begin y <= work.p.f(a); end;\n";
    let body =
        "u : entity work.leaf(rtl) port map (e, y); v : entity work.leaf(last) port map (r, q(0));
        q(3 downto 1) <= d(3 downto 1); w <= work.p.f(work.p.f(c));";
    let ports = format!("{PORTS}; w : out std_ulogic");
    let of_keep = |value: &str| -> Vec<String> {
        let text = format!("{}{leaf}{}", package(value), top(&ports, "", body));
        let all = notes(&text, &run("top", &text).notes);
        all.into_iter().filter(|n| n.contains("`keep`")).collect()
    };
    let note = |what: &str, place: &str| {
        format!(
            "Ignored: the attribute `keep` of {what} in a {place} has no effect on the logic @ keep"
        )
    };
    let in_leaf = note("every variable", "subprogram");
    assert_eq!(
        of_keep("\"true\""),
        [
            note("`s`", "package"),
            note("`t`", "package"),
            note("`v`", "subprogram"),
            in_leaf.clone(),
        ]
    );
    for value in ["\"false\"", "\"NO\"", "\"0\""] {
        assert_eq!(of_keep(value), std::slice::from_ref(&in_leaf), "{value}");
    }
    // A package in an architecture, and an instance of a generic one, have signals of the unit.
    let of = "signal s : std_ulogic; attribute keep : boolean; attribute keep of s : signal is true; end;";
    let generic = format!(
        "library ieee; use ieee.std_logic_1164.all; package g is generic (n : natural); {of}\n"
    );
    for (before, package) in [
        ("", format!("package p is {of}")),
        (
            &generic,
            "package p is new work.g generic map (1);".to_owned(),
        ),
    ] {
        let text = format!("{before}{}", top(PORTS, &package, "q <= d; y <= e;"));
        let all = notes(&text, &run("top", &text).notes);
        let of_keep: Vec<_> = all.iter().filter(|n| n.contains("`keep`")).collect();
        let want =
            "Ignored: no register or latch holds `s`, so its attribute `keep` has no effect @ keep";
        assert_eq!(of_keep, [want], "{text}");
    }
    let counter = "type t is protected procedure p; end protected;
        type t is protected body variable v : natural; attribute keep : string;
          attribute keep of v : variable is \"true\"; procedure p is begin end; end protected body;";
    let text = top(PORTS, counter, "q <= d; y <= e;");
    assert_eq!(
        notes(&text, &run("top", &text).notes),
        [note("`v`", "protected type")]
    );
}

/// Two modules of one entity beside entities with the names of its copies. An extended identifier
/// is another name.
#[test]
fn a_copy_of_a_module_does_not_have_the_name_of_an_entity() {
    let leaf = |name: &str, value: &str| {
        format!(
            "library ieee; use ieee.std_logic_1164.all;
             entity {name} is generic (n : natural := 0); port (c : in std_ulogic; y : out std_ulogic); end;
             architecture rtl of {name} is begin process (c) begin
             if rising_edge(c) then y <= {value}; end if; end process; end;\n"
        )
    };
    let text = [
        leaf("leaf", "'0' when n = 0 else '1'"),
        leaf("leaf_1", "not y"),
        leaf("\\leaf_2\\", "y"),
        leaf("\\leaf\\", "y xor '1'"),
        top(
            PORTS,
            "",
            "a : entity work.leaf generic map (0) port map (c, q(0));
             b : entity work.leaf generic map (1) port map (c, q(1));
             d0 : entity work.leaf_1 port map (c, q(2));
             e0 : entity work.\\leaf_2\\ port map (c, q(3));
             f : entity work.\\leaf\\ port map (c, y);",
        ),
    ]
    .concat();
    let ir = run("top", &text).ir;
    assert_eq!(
        tree(&ir).last().unwrap(),
        "top [a: leaf, b: leaf_2, d0: leaf_1, e0: \\leaf_2\\, f: \\leaf\\]"
    );
}
