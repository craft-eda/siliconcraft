//! Ports, types, constants and concurrent assignments: the values of the outputs against models
//! written by hand.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_downto::{NoteKind, Options, Source, word};

use crate::machine::Machine;
use crate::word::{HEAD, notes, ops, print, run, top};

/// Lets the design run with each of `inputs` after the one before it, and compares every output
/// with what `model` gives, in the order of the ports.
#[track_caller]
fn check<const I: usize, const O: usize>(
    text: &str,
    inputs: impl IntoIterator<Item = [u64; I]>,
    mut model: impl FnMut([u64; I]) -> [u64; O],
) {
    let found = run("top", text);
    let mut machine = Machine::new(&found.ir);
    let names = machine.inputs().into_iter();
    let names: Vec<String> = names.map(|(name, _)| name.to_owned()).collect();
    assert_eq!(names.len(), I, "{names:?}");
    for values in inputs {
        for (name, value) in names.iter().zip(values) {
            machine.set(name, value);
        }
        machine.step();
        let got: Vec<u64> = (machine.outputs().into_iter())
            .map(|name| machine.get(name))
            .collect();
        assert_eq!(got, model(values), "{names:?} = {values:?}\n{text}");
    }
}

/// Numbers below the limits, each pattern with other ones (a multiplicative hash).
fn patterns<const I: usize>(limits: [u64; I]) -> impl Iterator<Item = [u64; I]> {
    (0..400u64).map(move |round| {
        let mut at = round * 64;
        limits.map(|limit| {
            at += 1;
            (at.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) % limit
        })
    })
}

const TYPES: &str = "package p is
       type pair is record x : std_ulogic; n : unsigned(3 downto 0); end record;
       type pairs is array (1 downto 0) of pair;
       type rows is array (1 to 3) of std_ulogic_vector(0 to 2);
       type colour is (red, green, blue);
     end;";

fn with_types(ports: &str, body: &str) -> String {
    format!(
        "{HEAD}{TYPES} {HEAD}use work.p.all; entity top is port ({ports}); end;
         architecture rtl of top is begin {body} end;"
    )
}

/// An element of an array is matched by its position, and one of a record by its place.
#[test]
fn an_element_of_a_composite_value_goes_to_its_part() {
    let text = with_types(
        "a : in pairs; r : in rows; one : in std_ulogic_vector(5 to 5); q : out pairs;
         s : out rows; o : buffer std_ulogic_vector(5 to 5)",
        "q <= (a(0), a(1)); s <= (r(3), r(1), others => \"010\"); o <= not one;",
    );
    check(
        &text,
        patterns([2, 16, 2, 16, 8, 8, 8, 2]),
        |[x1, n1, x0, n0, r1, _, r3, one]| [x0, n0, x1, n1, r3, r1, 2, 1 - one],
    );
}

#[test]
fn an_aggregate_has_its_elements_by_place_by_name_and_by_others() {
    let text = top(
        "a, b : in std_ulogic; k : in integer range 2 to 3;
         o : out std_ulogic_vector(1 downto 0); v : out std_ulogic_vector(2 downto 0);
         g1, g2 : out std_ulogic",
        "type word is record valid : std_ulogic; data : signed(1 downto 0); end record;
         type mem is array (1 downto 0) of word;
         type grid is array (0 to 1, 2 to 3) of std_ulogic;
         signal m : mem; signal g : grid;",
        "m(1) <= (data => (others => b), valid => a); m(0) <= (b, (a, '1'));
         g(0, 2) <= a; g(0, 3) <= b; g(1, 2) <= not a; g(1, 3) <= m(1).data(0);
         o <= std_ulogic_vector(m(0).data); v <= m(1).valid & std_ulogic_vector(m(1).data);
         g1 <= g(0, k); g2 <= g(1, k);",
    );
    let inputs = patterns([2, 2, 2]).map(|[a, b, k]| [a, b, 2 + k]);
    check(&text, inputs, |[a, b, k]| {
        let (g1, g2) = if k == 2 { (a, 1 - a) } else { (b, b) };
        [a << 1 | 1, (a << 2) | (b * 3), g1, g2]
    });
}

/// The elements of an aggregate without choices are from the left, those of a slice included
/// (IEEE 1076-2008 9.3.3.3).
#[test]
fn an_aggregate_of_slices_has_their_elements_from_the_left() {
    let text = top(
        "a : in std_ulogic_vector(3 downto 0); q : out std_ulogic_vector(3 downto 0);
         r : out std_ulogic_vector(0 to 4)",
        "",
        "q <= (a(1 downto 0), a(3 downto 2)); r <= (a(2 downto 1), a(0), a(3 downto 2));",
    );
    check(&text, patterns([16]), |[a]| {
        [
            a << 2 & 0b1100 | a >> 2,
            (a >> 1 & 3) << 3 | (a & 1) << 2 | a >> 2,
        ]
    });
}

/// The last index of an array of several dimensions changes first in the value of a constant.
#[test]
fn a_constant_of_several_dimensions_has_its_elements_by_their_indexes() {
    let text = top(
        "i : in natural range 0 to 1; j : in natural range 1 to 3; k : in natural range 0 to 1;
         q : out std_ulogic; v : out std_ulogic_vector(2 downto 0); n : out natural range 0 to 15",
        "type grid is array (0 to 1, 3 downto 1) of std_ulogic;
         type rows is array (1 downto 0, 1 to 3) of std_ulogic_vector(2 downto 0);
         type cube is array (0 to 1, 1 to 3, 0 to 1) of natural range 0 to 15;
         constant g : grid := (\"001\", \"011\");
         constant r : rows := ((\"000\", \"001\", \"010\"), (\"011\", \"100\", \"101\"));
         constant c : cube := (((0, 1), (2, 3), (4, 5)), ((6, 7), (8, 9), (10, 11)));",
        "q <= g(i, j); v <= r(i, j); n <= c(i, j, k);",
    );
    let inputs = patterns([2, 3, 2]).map(|[i, j, k]| [i, j + 1, k]);
    check(&text, inputs, |[i, j, k]| {
        let q = u64::from(if i == 0 { j == 1 } else { j < 3 });
        [q, (1 - i) * 3 + j - 1, i * 6 + (j - 1) * 2 + k]
    });
}

#[test]
fn records_and_enumerations_are_compared_and_chosen() {
    let text = with_types(
        "a, b : in pair; i : in natural range 1 to 3; r : in rows; e : in colour;
         q : out boolean; v : out std_ulogic_vector(0 to 2); w : out std_ulogic; c : out colour",
        "q <= a = b or e > red; v <= r(i); w <= r(2)(i - 1);
         c <= blue when e = red else green when i = 2 else e;",
    );
    let inputs = patterns([2, 4, 2, 4, 3, 8, 8, 8, 3]).map(|mut all| {
        all[4] += 1;
        all
    });
    check(&text, inputs, |[ax, an, bx, bn, i, r1, r2, r3, e]| {
        let row = [r1, r2, r3][usize::try_from(i - 1).unwrap()];
        let c = match (e, i) {
            (0, _) => 2,
            (_, 2) => 1,
            _ => e,
        };
        let is_true = (ax, an) == (bx, bn) || e > 0;
        [is_true.into(), row, r2 >> (3 - i) & 1, c]
    });
}

/// The width of a number is that of its subtype, and a negative one has a sign bit.
#[test]
fn a_number_has_the_bits_of_its_range() {
    let text = with_types(
        "n : in integer range -5 to 4; u : in unsigned(2 downto 0); k : out integer range -9 to 9;
         m : out natural; b : out bit_vector(0 to 3)",
        "k <= n * 2 when u(0) else abs n; m <= to_integer(u) mod 3 + 4;
         b <= \"0011\" when u > 5 else \"0110\";",
    );
    // `-5 * 2` is not in the range of `k`.
    let inputs = patterns([9, 8]).map(|[n, u]| [(n + 12) % 16, u]);
    check(&text, inputs, |[n, u]| {
        let number = i64::try_from(n).unwrap() - if n > 7 { 16 } else { 0 };
        let k = if u % 2 == 1 { number * 2 } else { number.abs() };
        let k = u64::from_ne_bytes(k.to_ne_bytes()) & 31;
        [k, u % 3 + 4, if u > 5 { 3 } else { 6 }]
    });
}

#[test]
fn a_port_has_the_direction_of_its_mode_and_the_width_of_its_type() {
    let text = format!(
        "{HEAD}package p is type st is (idle, run, wait_for, done, lost); end package;
         {HEAD}use work.p.all;
         entity top is port (n : in natural; i : in integer; r : in integer range -5 to 3;
           s : in st; t : in st range idle to run; b : in boolean; a : in std_ulogic := '1';
           io : inout std_logic; o : out bit_vector(0 to 2) := \"100\"; d : out bit;
           u : buffer std_ulogic_vector(3 downto 0) := \"01LH\"); end;
         architecture rtl of top is begin end;"
    );
    let found = run("top", &text);
    // An output that nothing drives keeps its default (IEEE 1076-2008 14.7.3.2).
    assert_eq!(
        ops(&found.ir),
        [
            "%0 = input \"n\" : i31",
            "%1 = input \"i\" : i32",
            "%2 = input \"r\" : i4",
            "%3 = input \"s\" : i3",
            "%4 = input \"t\" : i1",
            "%5 = input \"b\" : i1",
            "%6 = input \"a\" : i1",
            "%7 = const 0x4 : i3",
            "output \"o\" %7",
            "%8 = const 0x0 : i1",
            "output \"d\" %8",
            "%9 = const 0x5 : i4",
            "output \"u\" %9",
            "inout \"io\" : i1",
            "attach \"io\" port \"io\" 0..1",
        ]
    );
    assert_eq!(
        notes(&text, &found.notes),
        ["Encoding: enumeration type `st` uses binary encoding (3 bits, 5 literals) @ st"]
    );
}

/// A choice with a metavalue never occurs (IEEE 1076-2008 16.8.2.4.5), and in a matching
/// assignment a `'-'` matches any value (10.9).
#[test]
fn a_selected_assignment_gives_the_value_of_its_choice() {
    let text = top(
        "s : in std_ulogic_vector(1 downto 0); n : in natural range 0 to 9;
         c : in std_ulogic_vector(0 to 1); q, r, t, u : out std_ulogic",
        "type colour is (red, green, blue); signal k : colour;",
        "with s select q <= '1' when \"00\" | \"X1\", '0' when \"10\", c(0) when others;
         with s select? r <= '1' when \"1-\", '0' when others;
         with n select t <= '1' when 0 to 3 | 9, '0' when others;
         with c select k <= red when \"00\", green when \"01\", blue when others;
         with k select u <= '1' when red | green, '0' when blue;",
    );
    check(&text, patterns([4, 10, 4]), |[s, n, c]| {
        let q = match s {
            0 => 1,
            2 => 0,
            _ => c >> 1,
        };
        [q, s >> 1, u64::from(n <= 3 || n == 9), u64::from(c < 2)]
    });
}

/// IEEE 1076-2008 6.6.2, 10.5.2.1: an alias has its own index range, and an aggregate as a target
/// takes the elements from the left.
#[test]
fn a_target_is_a_part_an_alias_or_an_aggregate() {
    let text = top(
        "a : in std_ulogic_vector(3 downto 0); n : in natural range 0 to 3;
         q : out std_ulogic_vector(3 downto 0); c, d, e : out std_ulogic;
         f : out std_ulogic_vector(0 to 3)",
        "alias r : std_ulogic_vector(0 to 3) is q;
         type rows is array (0 to 1) of std_ulogic_vector(1 downto 0); signal x, y : rows;",
        "q(3 downto 2) <= a(1 downto 0); r(2) <= a(n); q(0) <= a(3); (c, d) <= a(3 downto 2);
         e <= r(0); (x(1), x(0)) <= rows'(a(3 downto 2), a(1 downto 0)); y <= x;
         f <= y(0) & y(1);",
    );
    check(&text, patterns([16, 4]), |[a, n]| {
        let q = a << 2 & 0b1100 | (a >> n & 1) << 1 | a >> 3;
        // `x(1)` has the element on the left, which is the one at index 0.
        [q, a >> 3, a >> 2 & 1, a >> 1 & 1, a << 2 & 0b1100 | a >> 2]
    });
}

/// A concurrent call is a process that calls the procedure when one of its inputs changes
/// (IEEE 1076-2008 11.4).
#[test]
fn a_concurrent_call_drives_the_actuals_of_its_outputs() {
    let text = top(
        "a, b : in std_ulogic_vector(3 downto 0); q, r : out std_ulogic_vector(3 downto 0)",
        "procedure split (signal x, y : in std_ulogic_vector; signal p, n : out std_ulogic_vector) is
         begin p <= x and y; n <= x and not y; end;",
        "split(a, b, q, r);",
    );
    check(&text, patterns([16, 16]), |[a, b]| [a & b, a & !b]);
}

#[test]
fn a_constant_or_a_generic_has_its_value_where_it_is_read() {
    let text = format!(
        "package p is type rom is array (0 to 1) of bit_vector(3 downto 0);
           constant k : rom := (x\"a\", x\"5\"); end package;
         {HEAD}use work.p.all;
         entity top is generic (g : bit_vector(1 downto 0) := \"01\"; s : string := \"ab\"; r : rom := k);
           port (a : in unsigned(0 downto 0); q, t, u : out std_ulogic_vector(3 downto 0)); end;
         architecture rtl of top is begin
           q <= to_stdulogicvector(k(to_integer(a)));
           t <= to_stdulogicvector(g) & to_stdulogicvector(k(1)(3 downto 2));
           u <= std_ulogic_vector(to_unsigned(s'length, 2)) & to_stdulogicvector(r(0)(2 downto 1));
         end;"
    );
    check(&text, [[0], [1]], |[a]| {
        [[10, 5][usize::from(a == 1)], 5, 9]
    });
}

/// A concurrent assignment that leaves the signal as it is on a path is the process with an `if`
/// statement without that branch (IEEE 1076-2008 11.6), so the signal keeps its value.
#[test]
fn an_assignment_that_can_leave_the_signal_is_a_latch() {
    let text = top(
        "a, b : in std_ulogic; q, r : out std_ulogic",
        "",
        "q <= a when b = '1' else '0' when a else unaffected; r <= '0' when a and b;",
    );
    let found = run("top", &text);
    let latches = ops(&found.ir).into_iter();
    let latches = latches.filter(|op| op.contains("= latch ")).count();
    assert_eq!(latches, 2);
    let mut last = 0;
    check(&text, patterns([2, 2]), |[a, b]| {
        last = match (a, b) {
            (_, 1) => a,
            (1, _) => 0,
            _ => last,
        };
        [last, 0]
    });
}

/// The file of a place is the one of the sources that has the construct.
#[test]
fn a_place_has_the_path_of_its_file() {
    let package = "package p is type st is (on_a, off_b); function f(a : bit) return bit; end;
                   package body p is function f(a : bit) return bit is
                   begin return not a; end; end;";
    let top = "entity top is port (s : in work.p.st; a : in bit; q : out bit); end;
               architecture rtl of top is begin q <= work.p.f(a); end;";
    let source = |path, text| Source {
        library: "work",
        path,
        text,
    };
    let sources = [source("top.vhd", top), source("p.vhd", package)];
    let found = word(&sources, "work", "top", Options::default()).unwrap();
    let [note] = &*found.notes else {
        panic!("{:?}", found.notes);
    };
    assert_eq!((note.kind, &*note.path), (NoteKind::Encoding, "p.vhd"));
    assert_eq!(&package[note.range.clone()], "st");
    let text = print(&found.ir);
    for (op, path, source, place) in [
        ("= not", "p.vhd", package, "not a"),
        ("output \"q\"", "top.vhd", top, "q : out"),
    ] {
        let start = source.find(place).unwrap();
        let line = text.lines().find(|l| l.contains(op)).unwrap();
        assert!(
            line.contains(&format!(" loc \"{path}\" {start}..")),
            "{line}"
        );
    }
}
