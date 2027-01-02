//! Registers, latches and variables from the word stage of `downto`, run step by step: each
//! expected value is that of the process in the source (IEEE 1076-2008), written by hand.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_downto::NoteKind;
use craft_word::WordIr;
use std::fmt::Write as _;

use crate::machine::Machine;
use crate::word::{ops, refused, run, top};

/// One step: the inputs that change and the outputs after it.
type Step<'a> = (&'a [(&'a str, u64)], &'a [(&'a str, u64)]);

/// Runs the architecture with zeros in every store and input at the start.
fn check(ports: &str, declarations: &str, body: &str, steps: &[Step<'_>]) {
    let text = top(ports, declarations, body);
    let found = run("top", &text);
    let mut machine = Machine::new(&found.ir);
    for (at, (inputs, outputs)) in steps.iter().enumerate() {
        for (name, value) in *inputs {
            machine.set(name, *value);
        }
        machine.step();
        for (name, value) in *outputs {
            let got = machine.get(name);
            assert_eq!(
                got,
                *value,
                "`{name}` after step {at}\n{body}\n{:#?}",
                ops(&found.ir)
            );
        }
    }
}

const LOGIC: &str = "c, r, s, e, d : in std_ulogic; q : out std_ulogic";

#[test]
fn a_register_takes_its_data_at_its_edge() {
    let rising = "process (c) begin if rising_edge(c) then q <= d; end if; end process;";
    check(
        LOGIC,
        "",
        rising,
        &[
            (&[("d", 1)], &[("q", 0)]),
            (&[("c", 1)], &[("q", 1)]),
            (&[("d", 0)], &[("q", 1)]),
            (&[("c", 0)], &[("q", 1)]),
            (&[("c", 1)], &[("q", 0)]),
        ],
    );
    for falling in [
        "process (c) begin if falling_edge(c) then q <= d; end if; end process;",
        "process (c) begin if c'event and c = '0' then q <= d; end if; end process;",
        "process begin wait until falling_edge(c); q <= d; end process;",
    ] {
        check(
            LOGIC,
            "",
            falling,
            &[
                (&[("d", 1)], &[("q", 0)]),
                (&[("c", 1)], &[("q", 0)]),
                (&[("c", 0)], &[("q", 1)]),
                (&[("d", 0)], &[("q", 1)]),
                (&[("c", 1)], &[("q", 1)]),
                (&[("c", 0)], &[("q", 0)]),
            ],
        );
    }
}

/// The first branch that holds decides, and each has its own level.
#[test]
fn asynchronous_branches_come_before_the_edge_in_their_order() {
    let body = "process (c, r, s) begin
           if r = '0' then q <= \"0110\";
           elsif s = '1' then q(1 downto 0) <= \"10\";
           elsif rising_edge(c) then q <= d; end if; end process;";
    check(
        "c, r, s : in std_ulogic; d : in std_ulogic_vector(3 downto 0);
         q : out std_ulogic_vector(3 downto 0)",
        "",
        body,
        &[
            (&[("d", 15)], &[("q", 6)]),
            // The reset comes before the edge.
            (&[("c", 1)], &[("q", 6)]),
            (&[("r", 1), ("c", 0)], &[("q", 6)]),
            (&[("c", 1)], &[("q", 15)]),
            // The branch of `s` sets two bits and keeps the others, also at an edge.
            (&[("s", 1)], &[("q", 14)]),
            (&[("c", 0), ("d", 0)], &[("q", 14)]),
            (&[("c", 1)], &[("q", 14)]),
            (&[("s", 0)], &[("q", 14)]),
            (&[("c", 0)], &[("q", 14)]),
            (&[("c", 1)], &[("q", 0)]),
            (&[("r", 0), ("s", 1)], &[("q", 6)]),
        ],
    );
}

/// A branch that keeps the value comes before one that sets it, and the other way round.
#[test]
fn a_branch_that_keeps_the_value_has_its_place_in_the_order() {
    let body = "process (c, r, s) begin
           if s = '1' then null; elsif r = '1' then q <= '1';
           elsif rising_edge(c) then q <= d; end if; end process;";
    check(
        LOGIC,
        "",
        body,
        &[
            (&[("s", 1), ("r", 1)], &[("q", 0)]),
            (&[("s", 0)], &[("q", 1)]),
            (&[("r", 0), ("c", 1)], &[("q", 0)]),
            (&[("s", 1), ("d", 1), ("c", 0)], &[("q", 0)]),
            (&[("c", 1)], &[("q", 0)]),
            (&[("s", 0)], &[("q", 0)]),
            (&[("c", 0)], &[("q", 0)]),
            (&[("c", 1)], &[("q", 1)]),
        ],
    );
    // A target that the reset leaves alone holds under it.
    let other = "process (c, r) begin
           if r = '1' then null; elsif rising_edge(c) then q <= d; end if; end process;";
    check(
        LOGIC,
        "",
        other,
        &[
            (&[("r", 1), ("d", 1)], &[]),
            (&[("c", 1)], &[("q", 0)]),
            (&[("r", 0)], &[("q", 0)]),
            (&[("c", 0)], &[]),
            (&[("c", 1)], &[("q", 1)]),
        ],
    );
}

/// Rows that two branches set and the edge writes at an index that is not static. Each branch keeps
/// the rows that it does not name, also where the other one holds or an edge comes.
#[test]
fn a_branch_sets_some_rows_of_a_memory_and_keeps_the_others() {
    check(
        "c, r, s : in std_ulogic; a : in natural range 0 to 2;
         d : in std_ulogic_vector(1 downto 0); q : out std_ulogic_vector(5 downto 0)",
        "type rows is array (0 to 2) of std_ulogic_vector(1 downto 0);
         signal m : rows := (others => \"00\"); signal one : std_ulogic_vector(1 downto 0);",
        "one <= \"01\";
         process (c, r, s, one) begin if r then m(0) <= \"11\"; elsif s then m(1) <= one;
           elsif rising_edge(c) then m(a) <= d; end if; end process;
         q <= m(2) & m(1) & m(0);",
        &[
            (&[("r", 1), ("s", 1)], &[("q", 0b00_00_11)]),
            (&[("r", 0)], &[("q", 0b00_01_11)]),
            (&[("c", 1)], &[("q", 0b00_01_11)]),
            (
                &[("s", 0), ("c", 0), ("a", 1), ("d", 2)],
                &[("q", 0b00_01_11)],
            ),
            (&[("c", 1)], &[("q", 0b00_10_11)]),
            (
                &[("c", 0), ("a", 0), ("d", 0), ("s", 1)],
                &[("q", 0b00_01_11)],
            ),
            (&[("c", 1)], &[("q", 0b00_01_11)]),
            (
                &[("c", 0), ("a", 1), ("s", 0), ("r", 1)],
                &[("q", 0b00_01_11)],
            ),
            (&[("c", 1)], &[("q", 0b00_01_11)]),
            (&[("c", 0), ("r", 0), ("a", 2), ("d", 1)], &[]),
            (&[("c", 1)], &[("q", 0b01_01_11)]),
        ],
    );
}

/// A branch that sets a part of a row cuts the array inside that row. The value comes through a
/// signal with a constant as its value.
#[test]
fn a_branch_sets_a_part_of_a_row() {
    check(
        "c, r, s : in std_ulogic; a : in natural range 0 to 1;
         d : in std_ulogic_vector(2 downto 0); q : out std_ulogic_vector(5 downto 0)",
        "type rows is array (0 to 1) of std_ulogic_vector(2 downto 0);
         signal m : rows; signal one : std_ulogic_vector(1 downto 0);",
        "one <= \"01\";
         process (c, r, s, one) begin if r then m(0) <= \"110\"; elsif s then m(1)(2 downto 1) <= one(0) & '1';
           elsif rising_edge(c) then m(a) <= d; end if; end process;
         q <= m(1) & m(0);",
        &[
            (&[("r", 1), ("s", 1)], &[("q", 0b000_110)]),
            (&[("r", 0)], &[("q", 0b110_110)]),
            (&[("c", 1), ("a", 1), ("d", 1)], &[("q", 0b110_110)]),
            (&[("c", 0), ("s", 0)], &[("q", 0b110_110)]),
            (&[("c", 1)], &[("q", 0b001_110)]),
            (&[("s", 1)], &[("q", 0b111_110)]),
            (&[("c", 0), ("s", 0), ("a", 0)], &[("q", 0b111_110)]),
            (&[("c", 1)], &[("q", 0b111_001)]),
        ],
    );
}

/// The synchronous reset is in the data and the enable keeps the value of the register.
#[test]
fn an_enable_and_a_synchronous_reset_act_at_the_edge() {
    let body = "process (c) begin if rising_edge(c) then
           if e = '1' then if r = '1' then q <= '0'; else q <= d; end if; end if;
           end if; end process;";
    check(
        LOGIC,
        "",
        body,
        &[
            (&[("d", 1)], &[]),
            (&[("c", 1)], &[("q", 0)]),
            (&[("c", 0), ("e", 1)], &[("q", 0)]),
            (&[("c", 1)], &[("q", 1)]),
            (&[("r", 1)], &[("q", 1)]),
            (&[("c", 0), ("e", 0)], &[("q", 1)]),
            (&[("c", 1)], &[("q", 1)]),
            (&[("c", 0), ("e", 1)], &[("q", 1)]),
            (&[("c", 1)], &[("q", 0)]),
        ],
    );
}

#[test]
fn a_latch_is_open_while_it_is_enabled() {
    check(
        LOGIC,
        "",
        "process (all) begin if e = '0' then q <= d; end if; end process;",
        &[
            (&[("d", 1)], &[("q", 1)]),
            (&[("d", 0)], &[("q", 0)]),
            (&[("d", 1)], &[("q", 1)]),
            (&[("e", 1)], &[("q", 1)]),
            (&[("d", 0)], &[("q", 1)]),
            (&[("e", 0)], &[("q", 0)]),
        ],
    );
}

/// A read before the assignment gives the value of the last run, a read after it the new one.
#[test]
fn a_variable_keeps_its_value_to_the_next_edge() {
    let body = "process (c) variable v : unsigned(3 downto 0) := x\"0\"; begin
           if rising_edge(c) then
             was <= v; v := v + unsigned(d); now <= v;
             v(0) := '0'; last <= v;
           end if; end process;";
    let ports = "c : in std_ulogic; d : in std_ulogic_vector(3 downto 0);
         was, now, last : out unsigned(3 downto 0)";
    check(
        ports,
        "",
        body,
        &[
            (&[("d", 3)], &[]),
            (&[("c", 1)], &[("was", 0), ("now", 3), ("last", 2)]),
            (&[("c", 0)], &[("was", 0), ("now", 3), ("last", 2)]),
            (&[("c", 1)], &[("was", 2), ("now", 5), ("last", 4)]),
            (&[("c", 0), ("d", 4)], &[]),
            (&[("c", 1)], &[("was", 4), ("now", 8), ("last", 8)]),
        ],
    );
    // A signal has its now value only in the next run.
    let signal = "process (c) begin if rising_edge(c) then
           n <= n + unsigned(d); now <= n; end if; end process; was <= n; last <= n;";
    check(
        ports,
        "signal n : unsigned(3 downto 0) := x\"0\";",
        signal,
        &[
            (&[("d", 3)], &[]),
            (&[("c", 1)], &[("was", 3), ("now", 0)]),
            (&[("c", 0)], &[]),
            (&[("c", 1)], &[("was", 6), ("now", 3)]),
        ],
    );
}

const MEMORY: &str = "c, w : in std_ulogic; a, b : in natural range 0 to 7;
    d : in std_ulogic_vector(3 downto 0); q : out std_ulogic_vector(3 downto 0);
    m2, m5 : out std_ulogic_vector(3 downto 0)";

/// The memory has the elements 2 to 5. An index outside is an error (IEEE 1076-2008 8.4), and no
/// element of the hardware changes then, above and below the range.
#[test]
fn an_element_is_written_at_its_index_and_no_other() {
    for range in ["2 to 5", "5 downto 2"] {
        for is_late in [false, true] {
            let declarations = format!(
                "type rows is array (natural range <>) of std_ulogic_vector(3 downto 0);
                 signal m : rows({range}) := (others => x\"0\");"
            );
            let write = if is_late {
                "process (c) variable v : rows(5 downto 2) := (others => x\"0\"); begin
                   if rising_edge(c) then if w then v(a) := d; end if; m <= v; end if;
                 end process;"
            } else {
                "process (c) begin if rising_edge(c) then if w then m(a) <= d; end if; end if;
                 end process;"
            };
            let read = match (is_late, range) {
                (true, "2 to 5") => "q <= m(7 - b); m2 <= m(5); m5 <= m(2);",
                _ => "q <= m(b); m2 <= m(2); m5 <= m(5);",
            };
            check(
                MEMORY,
                &declarations,
                &format!("{write} {read}"),
                &[
                    (&[("a", 2), ("b", 2), ("d", 9), ("w", 1)], &[]),
                    (&[("c", 1)], &[("q", 9), ("m2", 9), ("m5", 0)]),
                    (&[("c", 0), ("a", 5), ("d", 6)], &[("m5", 0)]),
                    (&[("c", 1)], &[("q", 9), ("m2", 9), ("m5", 6)]),
                    (&[("b", 5)], &[("q", 6)]),
                    (&[("c", 0), ("a", 4), ("d", 7), ("b", 4)], &[("q", 0)]),
                    (&[("c", 1)], &[("q", 7), ("m2", 9), ("m5", 6)]),
                    // Outside the array: 6 is the place of 2 in the low bits.
                    (&[("c", 0), ("a", 6), ("d", 15)], &[]),
                    (&[("c", 1)], &[("q", 7), ("m2", 9), ("m5", 6)]),
                    (&[("c", 0), ("a", 1)], &[]),
                    (&[("c", 1)], &[("q", 7), ("m2", 9), ("m5", 6)]),
                    (&[("c", 0), ("a", 0)], &[]),
                    (&[("c", 1)], &[("q", 7), ("m2", 9), ("m5", 6)]),
                    // Without the enable.
                    (&[("c", 0), ("a", 2), ("w", 0)], &[]),
                    (&[("c", 1)], &[("m2", 9)]),
                    (&[("b", 3)], &[("q", 0)]),
                ],
            );
        }
    }
}

/// The index of a signed type, of a range across zero.
#[test]
fn an_index_with_a_sign_is_counted_from_the_bound() {
    check(
        "c : in std_ulogic; a : in integer range -8 to 7; d : in std_ulogic;
         q : out std_ulogic_vector(0 to 3)",
        "type flags is array (integer range <>) of std_ulogic;
         signal m : flags(-2 to 1) := (others => '0');",
        "process (c) begin if rising_edge(c) then m(a) <= d; end if; end process; q <= m(-2) & m(-1) & m(0) & m(1);",
        &[
            // -2 is the left element, the most significant one.
            (&[("a", 14), ("d", 1)], &[]),
            (&[("c", 1)], &[("q", 8)]),
            (&[("c", 0), ("a", 1)], &[]),
            (&[("c", 1)], &[("q", 9)]),
            // 2, 6, -3 and -6 are outside.
            (&[("c", 0), ("a", 2)], &[]),
            (&[("c", 1)], &[("q", 9)]),
            (&[("c", 0), ("a", 6)], &[]),
            (&[("c", 1)], &[("q", 9)]),
            (&[("c", 0), ("a", 13)], &[]),
            (&[("c", 1)], &[("q", 9)]),
            (&[("c", 0), ("a", 10)], &[]),
            (&[("c", 1)], &[("q", 9)]),
            (&[("c", 0), ("a", 15)], &[]),
            (&[("c", 1)], &[("q", 13)]),
            (&[("c", 0), ("a", 14), ("d", 0)], &[]),
            (&[("c", 1)], &[("q", 5)]),
        ],
    );
}

/// The array is larger than the numbers of the index that are not negative, or than all of them.
#[test]
fn an_index_of_few_bits_is_extended_by_its_sign() {
    for (index, range, steps) in [
        (
            "integer range -4 to 3",
            "0 to 7",
            &[(3, 1, 1 << 3), (7, 1, 1 << 3), (4, 1, 1 << 3), (0, 1, 9)][..],
        ),
        (
            "natural range 0 to 3",
            "0 to 7",
            &[(3, 1, 8), (1, 1, 10), (3, 0, 2)],
        ),
        // The element 1 is bit 3.
        (
            "natural range 0 to 3",
            "-2 to 1",
            &[(3, 1, 0), (2, 1, 0), (1, 1, 8), (0, 1, 12)],
        ),
    ] {
        let text = top(
            &format!("c, d : in std_ulogic; a : in {index}; q : out std_ulogic_vector(7 downto 0)"),
            &format!(
                "type flags is array (integer range <>) of std_ulogic; signal m : flags({range});"
            ),
            "process (c) begin if rising_edge(c) then m(a) <= d; end if; end process;
             g : for i in 0 to 7 generate
               h : if i < m'length generate q(i) <= m(m'left + i); else generate q(i) <= '0';
               end generate;
             end generate;",
        );
        let found = run("top", &text);
        let mut machine = Machine::new(&found.ir);
        for &(at, bit, want) in steps {
            for (name, value) in [("a", at), ("d", bit), ("c", 1)] {
                machine.set(name, value);
            }
            machine.step();
            assert_eq!(machine.get("q"), want, "{index}: {at}");
            machine.set("c", 0);
            machine.step();
        }
    }
}

/// An array of two dimensions with both indexes at run time, in a branch of a case.
#[test]
fn a_matrix_is_written_at_two_indexes() {
    check(
        "c : in std_ulogic; a, b : in natural range 0 to 3; k : in std_ulogic_vector(1 downto 0);
         q : out std_ulogic_vector(11 downto 0)",
        "type matrix is array (0 to 1, 3 downto 1) of std_ulogic_vector(1 downto 0);
         signal m : matrix := (others => (others => \"00\"));",
        "process (c) begin if rising_edge(c) then
           case k is when \"00\" => m(a, b) <= \"01\"; when \"01\" => m(b, a) <= \"10\";
           when \"10\" => null; when others => m <= (others => (others => \"11\")); end case;
         end if; end process;
         q <= m(0, 3) & m(0, 2) & m(0, 1) & m(1, 3) & m(1, 2) & m(1, 1);",
        &[
            (&[("a", 1), ("b", 2)], &[]),
            (&[("c", 1)], &[("q", 0b00_00_00_00_01_00)]),
            (&[("c", 0), ("k", 1), ("a", 3), ("b", 0)], &[]),
            (&[("c", 1)], &[("q", 0b10_00_00_00_01_00)]),
            // 0 is outside the second dimension, and 2 outside the first one.
            (&[("c", 0), ("a", 0)], &[]),
            (&[("c", 1)], &[("q", 0b10_00_00_00_01_00)]),
            (&[("c", 0), ("k", 0), ("a", 2), ("b", 1)], &[]),
            (&[("c", 1)], &[("q", 0b10_00_00_00_01_00)]),
            (&[("c", 0), ("k", 2), ("a", 0)], &[]),
            (&[("c", 1)], &[("q", 0b10_00_00_00_01_00)]),
            (&[("c", 0), ("k", 3)], &[]),
            (&[("c", 1)], &[("q", 0xfff)]),
        ],
    );
}

/// A record in an array is read, changed in one element and written; so is a bit of a row.
#[test]
fn a_part_of_an_element_is_written_alone() {
    check(
        "c : in std_ulogic; a : in natural range 0 to 1; i : in natural range 0 to 3;
         k : in natural range 0 to 2;
         d : in std_ulogic; q, p : out std_ulogic_vector(4 downto 0)",
        "type item is record flag : std_ulogic; row : std_ulogic_vector(0 to 3); end record;
         type items is array (1 downto 0) of item;
         signal m : items := (others => ('0', \"0000\"));",
        "process (c) begin if rising_edge(c) then
           case k is when 0 => m(a).flag <= d; when 1 => m(a).row(i) <= d;
           when others => m(a).row(1 to 2)(i) <= d; end case; end if; end process;
         q <= m(0).flag & m(0).row; p <= m(1).flag & m(1).row;",
        &[
            (&[("a", 1), ("d", 1)], &[]),
            (&[("c", 1)], &[("q", 0), ("p", 16)]),
            (&[("c", 0), ("k", 1), ("i", 3)], &[]),
            (&[("c", 1)], &[("q", 0), ("p", 17)]),
            (&[("c", 0), ("a", 0), ("i", 0)], &[]),
            (&[("c", 1)], &[("q", 8), ("p", 17)]),
            (&[("c", 0), ("k", 2), ("i", 2)], &[]),
            (&[("c", 1)], &[("q", 10), ("p", 17)]),
            // Outside the slice, but not outside the row.
            (&[("c", 0), ("i", 0), ("d", 0)], &[]),
            (&[("c", 1)], &[("q", 10), ("p", 17)]),
        ],
    );
}

/// Each process has its own elements of the array.
#[test]
fn two_processes_write_their_own_parts_of_an_array() {
    check(
        "c, e : in std_ulogic; a : in natural range 0 to 1; d : in std_ulogic_vector(1 downto 0);
         q : out std_ulogic_vector(7 downto 0)",
        "type rows is array (0 to 1) of std_ulogic_vector(1 downto 0);
         type banks is array (0 to 1) of rows;
         signal m : banks := (others => (others => \"00\"));",
        "process (c) begin if rising_edge(c) then m(0)(a) <= d; end if; end process;
         process (e) begin if falling_edge(e) then m(1)(1 - a) <= d; end if; end process;
         q <= m(1)(1) & m(1)(0) & m(0)(1) & m(0)(0);",
        &[
            (&[("e", 1), ("d", 1)], &[("q", 0)]),
            (&[("c", 1)], &[("q", 0b0000_0001)]),
            (&[("e", 0)], &[("q", 0b0100_0001)]),
            (&[("c", 0), ("e", 1), ("a", 1), ("d", 2)], &[]),
            (&[("c", 1), ("e", 0)], &[("q", 0b0110_1001)]),
        ],
    );
}

/// A record with a memory in it is one register for each element, and the memory one array.
#[test]
fn a_memory_in_a_record_is_an_array() {
    let text = top(
        "c, r : in std_ulogic; a : in natural range 0 to 3; d : in std_ulogic_vector(1 downto 0);
         q : out std_ulogic_vector(1 downto 0)",
        "type rows is array (0 to 3) of std_ulogic_vector(1 downto 0);
         type all_of is record n : natural range 0 to 3; m : rows; end record;
         signal s : all_of;",
        "process (c, r) begin if r then s <= (0, (others => \"00\"));
           elsif rising_edge(c) then s.m(a) <= d; s.n <= a; end if; end process;
         q <= s.m(s.n);",
    );
    let found = run("top", &text);
    let registers: Vec<String> = ops(&found.ir)
        .into_iter()
        .filter(|op| op.contains(" = reg "))
        .collect();
    assert_eq!(registers.len(), 2, "{registers:?}");
    assert!(registers[0].contains("reg \"s.n[1:0]\""), "{registers:?}");
    assert!(
        registers[1].contains("reg \"s.m[0:3][1:0]\"") && registers[1].ends_with("!array<4 x i2>"),
        "{registers:?}"
    );
}

/// The names of the registers and latches in their order.
fn stores(ir: &WordIr) -> Vec<String> {
    let all = ops(ir).into_iter();
    let all = all.filter(|op| op.contains("reg \"") || op.contains("latch \""));
    all.filter_map(|op| Some(op.split_once('"')?.1.split_once("\" ")?.0.to_owned()))
        .collect()
}

/// A variable that stores has the number of its process before its name.
#[test]
fn a_store_has_the_declared_name_of_its_bits() {
    let text = top(
        "c, r : in std_ulogic; d : in std_ulogic_vector(3 downto 0);
         q, o : out std_ulogic_vector(0 to 3); w : out std_ulogic_vector(3 downto 0)",
        "signal \\A.b\\ : std_ulogic_vector(3 downto 0);",
        "w <= \\A.b\\;
         g : for i in 7 to 7 generate signal n : std_ulogic_vector(2 to 5); begin
           process (c, r, d) variable v : std_ulogic_vector(3 downto 0); begin
             if r then n(3 to 4) <= \"01\"; \\A.b\\ <= d;
             elsif rising_edge(c) then q <= v; v := d; n <= d; end if;
           end process;
           o <= n;
         end generate;",
    );
    let found = run("top", &text);
    let mut names = stores(&found.ir);
    names.sort();
    assert_eq!(
        names,
        [
            r"\\\\A\\.b\\\\[3:0]",
            "g_0$n[2]",
            "g_0$n[3:4]",
            "g_0$n[5]",
            "p0$v[3:0]",
            "q[0:3]",
        ]
    );
}

/// A label can read as the number of a process or of a generated block. The first one in
/// the order of elaboration has the name then, and the others that of a copy that nothing else has.
#[test]
fn two_stores_with_the_same_name_get_names_of_their_own() {
    let process = |target: &str, value: &str| {
        format!(
            "process (c) begin if rising_edge(c) then {target} <= {value}; end if; end process;"
        )
    };
    let variable = "process (c) variable v : std_ulogic; begin
        if rising_edge(c) then q(0) <= v; v := d; end if; end process;";
    let signal = |label: &str, rest: &str, q: u32, value: &str| {
        format!(
            "{label} signal v : std_ulogic; {rest} begin {} q({q}) <= v;",
            process("v", value)
        )
    };
    let generated = signal("g : for i in 3 to 3 generate", "", 0, "d");
    for (body, names) in [
        (
            format!(
                "{variable} {} end block;",
                signal("p0 : block", "", 1, "not d")
            ),
            ["p0$v", "p0$v_1", "q[0]"].as_slice(),
        ),
        (
            format!(
                "{} end block; {variable}",
                signal("p1 : block", "", 1, "not d")
            ),
            &["p0$v", "p1$v", "q[0]"],
        ),
        (
            format!(
                "{generated} end generate; {} end block;",
                signal("g_0 : block", "", 1, "not d")
            ),
            &["g_0$v", "g_0$v_1"],
        ),
        (
            format!(
                "{generated} end generate;
                 {} {} q(2) <= v_1; end block;",
                signal("g_0 : block", "signal v_1 : std_ulogic;", 1, "not d"),
                process("v_1", "d")
            ),
            &["g_0$v", "g_0$v_1", "g_0$v_2"],
        ),
        // One that is no store needs no name.
        (
            format!(
                "{generated} end generate; g_0 : block signal v : std_ulogic; begin v <= d; q(1) <= v; end block;"
            ),
            &["g_0$v"],
        ),
    ] {
        let text = top(
            "c, d : in std_ulogic; q : out std_ulogic_vector(2 downto 0)",
            "",
            &body,
        );
        let found = run("top", &text);
        let mut all = stores(&found.ir);
        all.sort();
        assert_eq!(all, names, "{text}");
        let mut machine = Machine::new(&found.ir);
        machine.set("d", 1);
        machine.step();
        machine.set("c", 1);
        machine.step();
        machine.set("c", 0);
        machine.step();
        machine.set("c", 1);
        machine.step();
        let bits = machine.bits("q");
        assert_eq!(bits[0], Some(true), "{text}");
        let is_inverted = body.contains("not d");
        assert_eq!(bits[1], Some(!is_inverted), "{text}");
    }
}

/// An element of a record port is a port of its own, and an extended identifier keeps its
/// backslashes, so the two never have one name.
#[test]
fn a_port_that_is_named_as_an_element_of_another_has_its_own_name() {
    let text = "package pack is type pair is record a, b : ieee.std_logic_1164.std_ulogic; end record; end;
         library ieee; use ieee.std_logic_1164.all; use work.pack.all;
         entity top is port (r : in pair; \\r.a\\ : in std_ulogic; q : out pair; \\q.a\\ : out std_ulogic); end;
         architecture rtl of top is begin q.a <= \\r.a\\; q.b <= r.b; \\q.a\\ <= r.a; end;";
    let found = run("top", &format!("library ieee;\n{text}"));
    assert_eq!(
        ops(&found.ir),
        [
            r#"%0 = input "r.a" : i1"#,
            r#"%1 = input "r.b" : i1"#,
            r#"%2 = input "\\r.a\\" : i1"#,
            r#"output "q.a" %2"#,
            r#"output "q.b" %1"#,
            r#"output "\\q.a\\" %0"#,
        ]
    );
}

#[test]
fn a_store_without_a_form_is_refused() {
    for (body, want) in [
        (
            "process (c, e) begin if rising_edge(c) then q <= d; elsif rising_edge(e) then q <= s;
             end if; end process;",
            "register with several clocks",
        ),
        (
            "process (c, r, s) begin if r then q <= s; elsif rising_edge(c) then q <= d; end if;
             end process;",
            "asynchronous value that is not constant",
        ),
        // The bits of the register itself, but not each in its place.
        (
            "b : block signal v : std_ulogic_vector(1 downto 0); begin
               process (c, r, v) begin if r then v <= v(0) & v(1);
                 elsif rising_edge(c) then v <= d & e; end if; end process;
               q <= v(1) xor v(0);
             end block;",
            "asynchronous value that is not constant",
        ),
        (
            "process (c, r, s) begin if r then q <= '0'; elsif s then q <= '1';
             elsif rising_edge(c) then q <= d; end if; end process;",
            "asynchronous branches that set and clear the same bit",
        ),
    ] {
        let all = refused(&top(LOGIC, "", body), "top");
        assert!(
            all.len() == 1 && all[0].starts_with(want),
            "{body}\n{all:#?}"
        );
    }
}

/// A latch is open only for the bits that its data writes: one latch for each part that a write has
/// or leaves out as a whole.
#[test]
fn a_latch_keeps_the_bits_that_its_data_does_not_write() {
    let ports =
        "e, f : in std_ulogic; a : in natural range 0 to 3; d : in std_ulogic_vector(2 downto 0);
                 q : out std_ulogic_vector(5 downto 0)";
    check(
        ports,
        "",
        "process (all) begin if e then q(a + 2 downto a) <= d; if f then q(5) <= '1'; end if;
         end if; end process;",
        &[
            (&[("e", 1), ("d", 0b101)], &[("q", 0b00_0101)]),
            (&[("a", 3)], &[("q", 0b10_1101)]),
            (&[("d", 0b010)], &[("q", 0b01_0101)]),
            (&[("e", 0), ("d", 0b111), ("f", 1)], &[("q", 0b01_0101)]),
            (&[("a", 1)], &[("q", 0b01_0101)]),
            (&[("e", 1)], &[("q", 0b11_1111)]),
        ],
    );
    let rows = top(
        "e : in std_ulogic; a, b : in natural range 0 to 3; d : in std_ulogic_vector(7 downto 0);
         q : out std_ulogic_vector(7 downto 0)",
        "type rows is array (0 to 3) of std_ulogic_vector(7 downto 0); signal r : rows;",
        "process (all) begin if e then r(a) <= d; end if; end process; q <= r(b);",
    );
    let found = run("top", &rows);
    let names = [0, 1, 2, 3].map(|i| format!("r[{i}][7:0]"));
    assert_eq!(stores(&found.ir), names);
    let mut machine = Machine::new(&found.ir);
    for (a, d) in [(0, 17), (1, 34), (2, 51), (3, 68), (1, 85)] {
        for (name, value) in [("a", a), ("d", d), ("e", 1)] {
            machine.set(name, value);
        }
        machine.step();
        machine.set("e", 0);
        machine.step();
    }
    for (b, want) in [(0, 17), (1, 85), (2, 51), (3, 68)] {
        machine.set("b", b);
        machine.step();
        assert_eq!(machine.get("q"), want);
    }
}

/// The parts that a write has as a whole are no wider than its steps: an element, the place of a
/// field and the step of a slice.
#[test]
fn a_latch_has_a_part_for_each_step_of_a_write() {
    let types = "type item is record a : std_ulogic_vector(1 downto 0);
           b : std_ulogic_vector(3 downto 0); end record;
         type items is array (0 to 1) of item; signal r : items; signal v : std_ulogic_vector(0 to 7);
         type rows is array (0 to 3) of std_ulogic_vector(0 to 1); signal w : rows;";
    for (target, count, want) in [
        ("v(a to a + 3)", 8, 0b0111_1000),
        ("v(4 * (a mod 2) to 4 * (a mod 2) + 3)", 8, 0b0000_1111),
        ("r(a mod 2).b", 6, 0b0011_1100_0000),
        ("r(a mod 2).a", 6, 0b1100_0000_0000),
        ("w(a to a + 1)", 4, 0b0011_1100),
    ] {
        let (name, _) = target.split_once('(').unwrap();
        let (width, all) = match name {
            "r" => (12, "r(1).a & r(1).b & r(0).a & r(0).b"),
            "v" => (8, "v"),
            _ => (8, "w(0) & w(1) & w(2) & w(3)"),
        };
        let data = match name {
            "w" => "(0 to 1 => \"11\")",
            _ => "(others => '1')",
        };
        let text = top(
            &format!(
                "e : in std_ulogic; a : in natural range 0 to 4;
                 q : out std_ulogic_vector({} downto 0)",
                width - 1
            ),
            types,
            &format!(
                "process (all) begin if e then {target} <= {data}; end if; end process; q <= {all};"
            ),
        );
        let found = run("top", &text);
        assert_eq!(stores(&found.ir).len(), count, "{target}");
        let mut machine = Machine::new(&found.ir);
        machine.set("a", 1);
        machine.set("e", 1);
        machine.step();
        assert_eq!(machine.get("q"), want, "{target}");
    }
}

/// A branch that writes all of the latch keeps nothing, whatever the other ones do.
#[test]
fn a_latch_is_open_as_a_whole_in_a_branch_that_writes_it_all() {
    for body in [
        "if a = 0 then q(n) <= d(0); else q <= d; end if;",
        "if a = 1 then q <= d; else q(n) <= d(0); end if;",
        "case a is when 0 => q(n) <= d(0); when others => q <= d; end case;",
        "case a is when 1 => q <= d; when others => q(n) <= d(0); end case;",
    ] {
        check(
            "e : in std_ulogic; a : in natural range 0 to 1; n : in natural range 0 to 3;
             d : in std_ulogic_vector(3 downto 0); q : out std_ulogic_vector(3 downto 0)",
            "",
            &format!("process (all) begin if e then {body} end if; end process;"),
            &[
                (&[("e", 1), ("a", 1), ("d", 0b1010)], &[("q", 0b1010)]),
                (&[("d", 0b0101)], &[("q", 0b0101)]),
                (&[("a", 0), ("n", 1)], &[("q", 0b0111)]),
                (&[("d", 0b1110), ("n", 2)], &[("q", 0b0011)]),
                (&[("e", 0), ("n", 3), ("d", 0b1111)], &[("q", 0b0011)]),
            ],
        );
    }
}

/// What is next to the array of the slice keeps its value, also where a bound is outside the array,
/// which is an error (IEEE 1076-2008 8.5).
#[test]
fn a_write_to_a_slice_stays_in_its_array() {
    let text = top(
        "c : in std_ulogic; n : in natural range 0 to 7; m : in natural range 0 to 3;
         d : in std_ulogic_vector(2 downto 0); q : out std_ulogic_vector(15 downto 0);
         x, z : out std_ulogic; y : out std_ulogic_vector(3 downto 0)",
        "type rows is array (0 to 3) of std_ulogic_vector(3 downto 0); signal w : rows;
         type item is record a : std_ulogic; b : std_ulogic_vector(3 downto 0); c : std_ulogic;
         end record; signal r : item;",
        "process (c) begin if rising_edge(c) then
           w(m)(n + 2 downto n) <= d; r.b(n + 2 downto n) <= d; end if; end process;
         q <= w(3) & w(2) & w(1) & w(0); x <= r.a; y <= r.b; z <= r.c;",
    );
    let found = run("top", &text);
    let mut machine = Machine::new(&found.ir);
    machine.set("d", 7);
    for n in 0..8 {
        for (name, value) in [("m", 1), ("n", n), ("c", 1)] {
            machine.set(name, value);
        }
        machine.step();
        assert_eq!(machine.get("q") & 0xff0f, 0, "{n}");
        machine.set("c", 0);
        machine.step();
    }
    assert_eq!(machine.get("q"), 0x00f0);
    assert_eq!(machine.get("y"), 0xf);
}

#[test]
fn what_a_store_does_not_keep_is_noted() {
    let text = top(
        LOGIC,
        "signal a : std_ulogic := '1';",
        "process (c, r) variable v : std_ulogic := '1'; begin
           if r then a <= '-' after 1 ns; elsif rising_edge(c) then a <= v after 1 ns; v := d; end if;
         end process; q <= a;",
    );
    let found = run("top", &text);
    let notes: Vec<(NoteKind, &str, &str)> = found
        .notes
        .iter()
        .map(|n| (n.kind, n.message.as_str(), &text[n.range.clone()]))
        .collect();
    let text =
        |start: &str| start.to_owned() + " has no effect: a register or latch starts unknown";
    let (a, v) = (
        text("the initial value of `a`"),
        text("the initial value of `v`"),
    );
    assert_eq!(
        notes,
        [
            (
                NoteKind::Ignored,
                "the delay of an assignment has no effect on the logic",
                "a <= '-' after 1 ns;"
            ),
            (NoteKind::Ignored, &a, "a <= '-' after 1 ns;"),
            (
                NoteKind::Metavalue,
                "a bit whose asynchronous value is a metavalue becomes 0",
                "a <= '-' after 1 ns;"
            ),
            (NoteKind::Ignored, &v, "v := d;"),
        ]
    );
}

/// An assignment that never runs makes a store that keeps its initial value.
#[test]
fn a_store_that_nothing_changes_has_its_initial_value() {
    let text = top(
        "d : in std_ulogic; q, p : out std_ulogic_vector(1 downto 0)",
        "constant on_it : boolean := false; signal s, t : std_ulogic_vector(1 downto 0);
         signal i : std_ulogic_vector(1 downto 0) := \"01\";",
        "process (d) begin if on_it then i <= (others => d); t <= \"11\"; end if; end process;
         q <= i; p <= t;",
    );
    let found = run("top", &text);
    assert_eq!(
        ops(&found.ir)[1..],
        [
            "%1 = undef : i2",
            "%2 = const 0x1 : i2",
            "output \"q\" %2",
            "output \"p\" %1"
        ]
    );
    let notes: Vec<_> = found.notes.iter().map(|n| (n.kind, &*n.message)).collect();
    assert_eq!(
        notes,
        [(NoteKind::Undriven, "`t` has bits that nothing changes")]
    );
}

/// Simulation orders a clock that the design makes after the clock that it is made from. The logic
/// has no such order, so there is a note.
#[test]
fn a_clock_that_the_design_drives_is_noted() {
    let text = top(
        LOGIC,
        "signal g : std_ulogic;",
        "g <= c and e; process (g) begin if rising_edge(g) then q <= d; end if; end process;",
    );
    let found = run("top", &text);
    let notes: Vec<_> = (found.notes.iter())
        .map(|n| (n.kind, &*n.message, &text[n.range.clone()]))
        .collect();
    let message = "the delta cycles between a clock and the signal that it is made from have no \
                   effect on the logic";
    assert_eq!(notes, [(NoteKind::Ignored, message, "rising_edge(g)")]);
}

/// The next state of a record comes from another process, and its memory is read and written as
/// one array all the way.
#[test]
fn a_memory_in_a_record_of_two_processes_stays_an_array() {
    let text = top(
        "c, e : in std_ulogic; a, b : in natural range 0 to 3; d : in std_ulogic_vector(1 downto 0);
         q : out std_ulogic_vector(1 downto 0)",
        "type rows is array (0 to 3) of std_ulogic_vector(1 downto 0);
         type all_of is record n : natural range 0 to 3; m : rows; end record;
         signal s, n : all_of;",
        "process (all) variable v : all_of; begin
           v := s; v.n := b; if e then v.m(a) := d; end if; n <= v; end process;
         process (c) begin if rising_edge(c) then s <= n; end if; end process; q <= s.m(s.n);",
    );
    assert_eq!(
        ops(&run("top", &text).ir),
        [
            "%0 = input \"c\" : i1",
            "%1 = input \"e\" : i1",
            "%2 = input \"a\" : i2",
            "%3 = input \"b\" : i2",
            "%4 = input \"d\" : i2",
            "%5 = array_inject %9, %2, %4 : !array<4 x i2>",
            "%6 = mux %1, %5, %9 : !array<4 x i2>",
            "%7 = array_get %9, %8 : i2",
            "%8 = reg \"s.n[1:0]\" %0, %3 : i2",
            "%9 = reg \"s.m[0:3][1:0]\" %0, %6 : !array<4 x i2>",
            "output \"q\" %7",
        ]
    );
}

/// A record with an array in it has a register for each element, and each keeps its own value.
#[test]
fn each_element_of_a_record_with_a_memory_keeps_its_own_value() {
    check(
        "c, e : in std_ulogic; a : in natural range 0 to 3; d : in std_ulogic_vector(1 downto 0);
         k : in std_ulogic_vector(2 downto 0); n, z : out std_ulogic_vector(2 downto 0);
         m0, m1, m2, m3 : out std_ulogic_vector(1 downto 0)",
        "type rows is array (0 to 3) of std_ulogic_vector(1 downto 0);
         type all_of is record
           n : std_ulogic_vector(2 downto 0); m : rows; z : std_ulogic_vector(2 downto 0);
         end record;
         signal s : all_of;",
        "process (c) variable v : all_of; begin if rising_edge(c) then
           v := s;
           if e then v.n := k; v.m(a) := d; v.z := not k; end if;
           s <= v; end if; end process;
         n <= s.n; z <= s.z; m0 <= s.m(0); m1 <= s.m(1); m2 <= s.m(2); m3 <= s.m(3);",
        &[
            (
                &[("c", 1), ("e", 1), ("a", 1), ("d", 2), ("k", 1)],
                &[
                    ("n", 1),
                    ("z", 6),
                    ("m0", 0),
                    ("m1", 2),
                    ("m2", 0),
                    ("m3", 0),
                ],
            ),
            (&[("c", 0), ("e", 0), ("a", 3), ("d", 3), ("k", 5)], &[]),
            (
                &[("c", 1)],
                &[
                    ("n", 1),
                    ("z", 6),
                    ("m0", 0),
                    ("m1", 2),
                    ("m2", 0),
                    ("m3", 0),
                ],
            ),
            (&[("c", 0), ("e", 1)], &[]),
            (
                &[("c", 1)],
                &[
                    ("n", 5),
                    ("z", 2),
                    ("m0", 0),
                    ("m1", 2),
                    ("m2", 0),
                    ("m3", 3),
                ],
            ),
        ],
    );
    // The assignment of the whole record keeps all of it at once.
    let ports = "c, e, r : in std_ulogic; k : in std_ulogic_vector(2 downto 0);
         n, z : out std_ulogic_vector(2 downto 0); m0, m1 : out std_ulogic_vector(1 downto 0)";
    let declarations = "type rows is array (0 to 1) of std_ulogic_vector(1 downto 0);
         type all_of is record
           n : std_ulogic_vector(2 downto 0); m : rows; z : std_ulogic_vector(2 downto 0);
         end record;
         signal s, t : all_of;";
    for process in [
        "process (c, r) begin
           if r then s <= (n => \"011\", m => (\"01\", \"10\"), z => \"100\");
           elsif rising_edge(c) then if e then s <= t; end if; end if; end process;",
        "process (c, r) variable v : all_of; begin
           if r then v := (n => \"011\", m => (\"01\", \"10\"), z => \"100\"); s <= v;
           elsif rising_edge(c) then
             if e then v := t; end if;
             s <= v;
           end if; end process;",
    ] {
        check(
            ports,
            declarations,
            &format!(
                "t <= (n => k, m => (k(1 downto 0), k(2 downto 1)), z => not k); {process}
                 n <= s.n; z <= s.z; m0 <= s.m(0); m1 <= s.m(1);"
            ),
            &[
                (&[("r", 1)], &[("n", 3), ("z", 4), ("m0", 1), ("m1", 2)]),
                (
                    &[("r", 0), ("c", 1), ("k", 6)],
                    &[("n", 3), ("z", 4), ("m0", 1), ("m1", 2)],
                ),
                (&[("c", 0), ("e", 1)], &[]),
                (&[("c", 1)], &[("n", 6), ("z", 1), ("m0", 2), ("m1", 3)]),
            ],
        );
    }
}

/// Each of these is long or wide enough that work on a square of it would not end.
#[test]
fn many_stores_and_wide_ones_take_linear_work() {
    const COUNT: usize = 4000;
    let ports = "c, e : in std_ulogic; a : in std_ulogic_vector(15 downto 0);
                 d : in std_ulogic_vector(31 downto 0); q : out std_ulogic_vector(31 downto 0)";
    let count = |declarations: &str, body: &str| {
        let text = top(ports, declarations, body);
        ops(&run("top", &text).ir).len()
    };
    let pipe = count(
        &format!("signal s : std_ulogic_vector({COUNT} downto 0);"),
        &format!(
            "s(0) <= e; q <= (others => s({COUNT}));
             g : for i in 1 to {COUNT} generate
               process (c) begin if rising_edge(c) then s(i) <= s(i - 1); end if; end process;
             end generate;"
        ),
    );
    assert_eq!(pipe, COUNT + 6);
    let mut tests = String::new();
    for i in 0..COUNT {
        let bit = i % 32;
        let _ = writeln!(tests, "if a = x\"{i:04x}\" then v(3) := d({bit}); end if;");
    }
    let chain = count(
        "",
        &format!(
            "process (c) variable v : std_ulogic_vector(31 downto 0); begin
               if rising_edge(c) then {tests} q <= v; end if; end process;"
        ),
    );
    assert_eq!(chain, 4 * COUNT + 42);
    let memory = count(
        "type rows is array (0 to 65535) of std_ulogic_vector(31 downto 0); signal m : rows;",
        "process (c, e) begin if e then m <= (others => (others => '0'));
           elsif rising_edge(c) then m(to_integer(unsigned(a))) <= d; end if; end process;
         q <= m(to_integer(unsigned(a)));",
    );
    assert_eq!(memory, 9);
}

#[test]
fn the_wait_before_the_first_run_of_an_asynchronous_branch_is_noted() {
    for (body, count) in [
        ("wait until rising_edge(c); q <= d;", 0),
        (
            "wait until r = '1' or rising_edge(c);
             if r = '1' then q <= '0'; elsif rising_edge(c) then q <= d; end if;",
            1,
        ),
    ] {
        let text = top(LOGIC, "", &format!("process begin {body} end process;"));
        let notes = run("top", &text).notes;
        assert_eq!(notes.len(), count, "{body}\n{notes:#?}");
        let text = "the wait before the first run of a process has no effect on the logic";
        assert!(notes.iter().all(|n| n.message == text), "{notes:#?}");
    }
}

/// The array stays one also where only the last choice has a part of it replaced.
#[test]
fn a_memory_that_is_cleared_is_an_array() {
    let text = top(
        "c, r : in std_ulogic; a : in natural range 0 to 3; d : in std_ulogic_vector(1 downto 0);
         q : out std_ulogic_vector(1 downto 0)",
        "type rows is array (0 to 3) of std_ulogic_vector(1 downto 0); signal m : rows;",
        "process (c) begin if rising_edge(c) then
           if r then m <= (others => \"10\"); else m(a) <= d; end if; end if; end process;
         q <= m(a);",
    );
    assert_eq!(
        ops(&run("top", &text).ir),
        [
            "%0 = input \"c\" : i1",
            "%1 = input \"r\" : i1",
            "%2 = input \"a\" : i2",
            "%3 = input \"d\" : i2",
            "%4 = const 0xaa : i8",
            "%5 = array_get %9, %2 : i2",
            "%6 = array_inject %9, %2, %3 : !array<4 x i2>",
            "%7 = bitcast %4 : !array<4 x i2>",
            "%8 = mux %1, %7, %6 : !array<4 x i2>",
            "%9 = reg \"m[0:3][1:0]\" %0, %8 : !array<4 x i2>",
            "output \"q\" %5",
        ]
    );
}

/// A case with an array of several rows is a choice of arrays, so the memory is never one word.
#[test]
fn a_write_in_a_case_keeps_the_memory_an_array() {
    let text = top(
        "c : in std_ulogic; a : in natural range 0 to 3; k, d : in std_ulogic_vector(1 downto 0);
         q : out std_ulogic_vector(1 downto 0)",
        "type rows is array (0 to 3) of std_ulogic_vector(1 downto 0); signal m : rows;",
        "process (c) begin if rising_edge(c) then
           case k is when \"00\" => m(a) <= d; when \"01\" => m(a) <= not d;
           when \"10\" => m(3) <= d; when others => null; end case; end if; end process;
         q <= m(a);",
    );
    let found = ops(&run("top", &text).ir);
    assert!(
        !found.iter().any(|op| op.contains("onehot_mux")),
        "{found:#?}"
    );
}
