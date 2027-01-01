//! Slices whose bounds depend on values: each against the elements that its index values name
//! (IEEE 1076-2008 8.5) and against an execution of the same function by `downto`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::fmt::Write as _;

use crate::generated::Gen;
use crate::machine::Machine;
use crate::word::{ops, refused, run, top};

/// An array and a slice of it that moves with an input.
struct Slice {
    /// The type of the array, and the bits of an element.
    ty: &'static str,
    row: usize,
    /// The index range of the array.
    left: i64,
    right: i64,
    is_up: bool,
    /// The slice has `len` elements from the lowest index `times * x + from` up, where `x` is the
    /// input as a number, with a sign if `is_signed`.
    len: i64,
    times: i64,
    from: i64,
    is_signed: bool,
    /// How the source writes the lowest and the highest index.
    low: String,
    high: String,
}

const TYPES: &str = "
    type bits is array (integer range <>) of std_ulogic;
    type rows is array (integer range <>) of std_ulogic_vector(2 downto 0);
    type pair is record u : std_ulogic; v : std_ulogic_vector(1 to 4); end record;
    type pairs is array (integer range <>) of pair;";

impl Slice {
    fn new(gen_: &mut Gen) -> Self {
        let (ty, row) = [("bits", 1), ("bits", 1), ("rows", 3), ("pairs", 5)][index(gen_, 4)];
        let count = [4, 5, 6, 8, 12, 13, 16, 24][index(gen_, 8)];
        let low = number(gen_, 12) - 6;
        let (high, is_up) = (low + count - 1, (gen_.below(2) == 0));
        let (left, right) = if is_up { (low, high) } else { (high, low) };
        let len = 1 + number(gen_, count);
        let times = [1, 1, 2, 3, len, len, 4, -1, -2, -len][index(gen_, 10)];
        let is_signed = gen_.below(4) == 0;
        // Some value of the input is inside the array.
        let x = number(gen_, 16) - if is_signed { 8 } else { 0 };
        let from = low + number(gen_, count - len + 1) - times * x;
        let (last, start) = (len - 1, from);
        let x = if is_signed { "s" } else { "x" };
        let (low, high) = match gen_.below(6) {
            0 => (
                format!("{x} * ({times}) + ({start})"),
                format!("{x} * ({times}) + ({start}) + {last}"),
            ),
            1 => (
                format!("({x} + 1) * ({times}) + ({})", start - times),
                format!("({start}) + ({times}) * {x} + {len} - 1"),
            ),
            2 => (
                format!("({start}) - (-{x}) * ({times})"),
                format!("({}) + ({times}) * {x}", start + last),
            ),
            3 => (
                format!("integer(j) + ({start})"),
                format!("j - ({}) + {last}", -start),
            ),
            // The same sum in another order, from two parts of the input.
            4 if !is_signed => (
                format!("(h * 4 + l) * ({times}) + ({start})"),
                format!("l * ({times}) + ({}) + h * ({})", start + last, times * 4),
            ),
            _ => (
                format!("j + ({start})"),
                format!("natural'(2) + j + ({})", start + last - 2),
            ),
        };
        let (low, high) = (
            low.replace('j', &format!("({x} * ({times}))")),
            high.replace('j', &format!("({x} * ({times}))")),
        );
        Self {
            ty,
            row,
            left,
            right,
            is_up,
            len,
            times,
            from,
            is_signed,
            low,
            high,
        }
    }

    fn count(&self) -> i64 {
        (self.left - self.right).abs() + 1
    }

    /// The bits of the array and of the slice.
    fn widths(&self) -> (usize, usize) {
        let bits = |count: i64| usize::try_from(count).unwrap() * self.row;
        (bits(self.count()), bits(self.len))
    }

    /// The elements of the slice for the input `k`, the leftmost first, each as its distance from
    /// the left bound of the array; `None` if one is outside.
    fn places(&self, k: i64) -> Option<Vec<usize>> {
        let x = if self.is_signed && k > 7 { k - 16 } else { k };
        let low = self.times * x + self.from;
        let all = (0..self.len).map(|i| {
            if self.is_up {
                low + i
            } else {
                low + self.len - 1 - i
            }
        });
        all.map(|i| {
            let place = if self.is_up {
                i - self.left
            } else {
                self.left - i
            };
            let place = usize::try_from(place).ok()?;
            (i64::try_from(place).unwrap() < self.count()).then_some(place)
        })
        .collect()
    }

    /// A function that gives the bits of the slice of the array with the bits `a`.
    fn function(&self) -> String {
        let Self {
            ty,
            row,
            left,
            right,
            is_up,
            len,
            low,
            high,
            ..
        } = self;
        let range = if *is_up {
            format!("{low} to {high}")
        } else {
            format!("{high} downto {low}")
        };
        let (way, sign) = if *is_up { ("to", "+") } else { ("downto", "-") };
        let (all, some) = self.widths();
        let place = format!("{left} {sign} i");
        let (load, store) = match *row {
            1 => (format!("p({place}) := a(i);"), "r(i) := y(i);".to_owned()),
            3 => (
                format!("p({place}) := a(3 * i to 3 * i + 2);"),
                "r(3 * i to 3 * i + 2) := y(i);".to_owned(),
            ),
            _ => (
                format!("p({place}).u := a(5 * i); p({place}).v := a(5 * i + 1 to 5 * i + 4);"),
                "r(5 * i) := y(i).u; r(5 * i + 1 to 5 * i + 4) := y(i).v;".to_owned(),
            ),
        };
        format!(
            "{TYPES}
             function f(a : std_ulogic_vector(0 to {}); k : std_ulogic_vector(3 downto 0))
               return std_ulogic_vector is
               variable p : {ty}({left} {way} {right}); variable y : {ty}(0 to {});
               variable x, h, l, s : integer; variable r : std_ulogic_vector(0 to {});
             begin
               x := to_integer(unsigned(k)); s := to_integer(signed(k));
               h := to_integer(unsigned(k(3 downto 2))); l := to_integer(unsigned(k(1 downto 0)));
               for i in 0 to {} loop {load} end loop;
               y := p({range});
               for i in 0 to {} loop {store} end loop;
               return r;
             end;",
            all - 1,
            len - 1,
            some - 1,
            self.count() - 1,
            len - 1,
        )
    }
}

fn index(gen_: &mut Gen, count: u64) -> usize {
    usize::try_from(gen_.below(count)).unwrap()
}

fn number(gen_: &mut Gen, count: i64) -> i64 {
    gen_.below(count.try_into().unwrap()).try_into().unwrap()
}

/// Checks the slice of `seed` for every value of its input.
fn check(seed: u64) {
    let mut gen_ = Gen { state: seed };
    let slice = Slice::new(&mut gen_);
    let (all, some) = slice.widths();
    let function = slice.function();
    let text = top(
        &format!(
            "a : in std_ulogic_vector(0 to {}); k : in std_ulogic_vector(3 downto 0);
             q : out std_ulogic_vector(0 to {})",
            all - 1,
            some - 1
        ),
        &function,
        "q <= f(a, k);",
    );
    let found = run("top", &text);
    let mut machine = Machine::new(&found.ir);
    let value: Vec<bool> = (0..all).map(|_| gen_.below(2) == 0).collect();
    machine.set_bits("a", &value.iter().rev().copied().collect::<Vec<bool>>());

    let digits: String = value.iter().map(|b| if *b { '1' } else { '0' }).collect();
    let (mut executed, mut wanted) = (String::new(), Vec::new());
    for k in 0..16 {
        machine.set("k", k);
        machine.step();
        let mut got = machine.bits("q");
        got.reverse();
        let Some(places) = slice.places(k.try_into().unwrap()) else {
            continue;
        };
        let bits = |place: usize| &value[place * slice.row..(place + 1) * slice.row];
        let want: Vec<Option<bool>> = (places.into_iter().flat_map(bits))
            .map(|b| Some(*b))
            .collect();
        assert_eq!(got, want, "seed {seed}, {k}\n{text}\n{:#?}", ops(&found.ir));
        let _ = write!(executed, " & f(\"{digits}\", \"{k:04b}\")");
        wanted.extend(want);
    }
    assert!(!wanted.is_empty(), "seed {seed}\n{text}");
    let execution = top(
        &format!("q : out std_ulogic_vector(0 to {})", wanted.len() - 1),
        &format!(
            "{function} constant all_of : std_ulogic_vector(0 to {}) := {};",
            wanted.len() - 1,
            executed.trim_start_matches(" & ")
        ),
        "q <= all_of;",
    );
    let found = run("top", &execution);
    let mut got = Machine::new(&found.ir).bits("q");
    got.reverse();
    assert_eq!(got, wanted, "seed {seed}\n{execution}");
}

#[test]
fn a_generated_slice_has_the_elements_that_its_bounds_name() {
    for seed in 0..120 {
        check(seed);
    }
}

/// The start is a number with a sign and all the bits of an integer, which never wraps
/// (IEEE 1076-2008 5.2.3.1).
#[test]
fn a_slice_starts_at_any_integer() {
    let text = top(
        "a : in std_ulogic_vector(7 downto 0); i : in integer; q : out std_ulogic_vector(3 downto 0)",
        "",
        "q <= a(i + 3 downto i);",
    );
    let found = run("top", &text);
    assert_eq!(
        ops(&found.ir),
        [
            "%0 = input \"a\" : i8",
            "%1 = input \"i\" : i32",
            "%2 = shiftx %0, %1 : i4",
            "output \"q\" %2",
        ]
    );
    let mut machine = Machine::new(&found.ir);
    machine.set("a", 0b1101_0010);
    for (i, want) in [(0, 0b0010), (1, 0b1001), (3, 0b1010), (4, 0b1101)] {
        machine.set("i", i);
        machine.step();
        assert_eq!(machine.get("q"), want);
    }
    for i in [8, 1 << 31, 0xffff_ffff, 0xffff_fff8, 0x7fff_ffff] {
        machine.set("i", i);
        machine.step();
        assert_eq!(machine.bits("q"), [None; 4], "{i}");
    }
}

/// A slice that always starts at a multiple of its length is an element of an array of such slices.
/// For any other one the synthesis looks at the start itself.
#[test]
fn a_slice_that_starts_at_a_multiple_of_its_length_is_a_row() {
    let ports = "a : in std_ulogic_vector(31 downto 0); b : in std_ulogic_vector(4 to 35);
        k : in unsigned(1 downto 0); q : out std_ulogic_vector(7 downto 0)";
    let reads = |slice: &str| {
        let text = top(ports, "", &format!("q <= {slice};"));
        let all = ops(&run("top", &text).ir).into_iter();
        let all = all.filter(|op| op.contains("array_get") || op.contains("shiftx"));
        all.map(|op| op.split(' ').nth(2).unwrap().to_owned())
            .collect::<Vec<String>>()
    };
    let row = "a(to_integer(k) * 8 + 7 downto to_integer(k) * 8)";
    assert_eq!(reads(row), ["array_get"]);
    assert_eq!(
        reads("a((4 - to_integer(k)) * 8 - 1 downto 24 - to_integer(k) * 8)"),
        ["array_get"]
    );
    assert_eq!(
        reads("b(to_integer(k) * 8 + 4 to to_integer(k) * 8 + 11)"),
        ["array_get"]
    );
    // The array starts at 4.
    assert_eq!(
        reads("b(to_integer(k) * 8 + 8 to to_integer(k) * 8 + 15)"),
        ["shiftx"]
    );
    assert_eq!(
        reads("a(to_integer(k) * 4 + 7 downto to_integer(k) * 4)"),
        ["shiftx"]
    );
}

#[test]
fn a_slice_without_a_form_is_refused() {
    let ports = "a : in std_ulogic_vector(7 downto 0); b : in std_ulogic_vector(0 to 7);
        i, n : in natural range 0 to 7; q : out std_ulogic_vector(3 downto 0); o : out std_ulogic";
    for (body, want) in [
        (
            "q <= a(i + n downto i);",
            "slice whose width depends on values @ a(i + n downto i)",
        ),
        (
            "q <= a(2 * i + 3 downto i);",
            "slice whose width depends on values @ a(2 * i + 3 downto i)",
        ),
        (
            "q <= a(i + 8 downto i)(3 downto 0);",
            "slice that is longer than the array @ a(i + 8 downto i)(3 downto 0)",
        ),
        (
            "o <= a(i + 1 downto i)(1);",
            "part of a value whose index range depends on values @ a(i + 1 downto i)(1)",
        ),
        (
            "q(1 downto 0) <= a(i + 3 downto i)(n + 1 downto n);",
            "part of a value whose index range depends on values \
             @ a(i + 3 downto i)(n + 1 downto n)",
        ),
        (
            "q <= a(shift_right(signed(b), i)'range);",
            "an index into a value with an index range that is not known is not lowered by this \
             version of the stage (DT0700) @ a(shift_right(signed(b), i)'range)",
        ),
    ] {
        let body = format!("process (a, b, i, n) begin {body} end process;");
        assert_eq!(refused(&top(ports, "", &body), "top"), [want]);
    }
    // `downto` has no form for the other side.
    let write = top(
        ports,
        "",
        "process (all) variable v : std_ulogic_vector(7 downto 0); begin
           v := a; v(i + 3 downto i) := b(0 to 3); q <= v(3 downto 0); end process;",
    );
    let all = refused(&write, "top");
    assert!(
        all.len() == 1 && all[0].starts_with("a target of this form") && all[0].contains("DT0700"),
        "{all:#?}"
    );
}

/// An index with few bits: the first bit of a row has a larger number than the row. The third
/// slice starts at a multiple of a length that is no power of two.
#[test]
fn a_slice_of_rows_starts_at_the_bit_of_its_first_row() {
    for (count, row, len, times, last) in [
        (5, 3, 2, 1, 3),
        (8, 7, 3, 1, 5),
        (12, 3, 3, 3, 3),
        (8, 5, 3, 1, 5),
    ] {
        let (all, some) = (count * row, len * row);
        // A product has the bits of any integer.
        let from = match times {
            1 => "i".to_owned(),
            _ => format!("{times} * i"),
        };
        let text = top(
            &format!(
                "a : in std_ulogic_vector(0 to {}); i : in natural range 0 to {last};
                 q : out std_ulogic_vector(0 to {})",
                all - 1,
                some - 1
            ),
            &format!(
                "type rows is array (natural range <>) of std_ulogic_vector({} downto 0);
                 signal r : rows(0 to {}); signal p : rows(0 to {});",
                row - 1,
                count - 1,
                len - 1
            ),
            &format!(
                "g : for k in r'range generate r(k) <= a({row} * k to {row} * k + {row} - 1);
                 end generate;
                 p <= r({from} to {from} + {len} - 1);
                 h : for k in p'range generate q({row} * k to {row} * k + {row} - 1) <= p(k);
                 end generate;"
            ),
        );
        let found = run("top", &text);
        let mut machine = Machine::new(&found.ir);
        let mut gen_ = Gen { state: 7 };
        let bits: Vec<bool> = (0..all).map(|_| gen_.below(2) == 0).collect();
        machine.set_bits("a", &bits);
        for i in 0..=last {
            machine.set("i", i.try_into().unwrap());
            machine.step();
            let high = all - times * i * row;
            let want: Vec<Option<bool>> =
                bits[high - some..high].iter().map(|b| Some(*b)).collect();
            assert_eq!(machine.bits("q"), want, "{i}\n{text}");
        }
    }
}

/// A signal that nothing drives has its initial value (IEEE 1076-2008 14.7.3.4), here in both
/// bounds.
#[test]
fn a_slice_with_bounds_that_become_numbers_is_static() {
    let text = top(
        "a : in std_ulogic_vector(7 downto 0); q : out std_ulogic_vector(3 downto 0)",
        "signal n : natural range 0 to 7 := 2;",
        "q <= a(n + 3 downto n);",
    );
    let found = run("top", &text);
    assert_eq!(
        ops(&found.ir),
        [
            "%0 = input \"a\" : i8",
            "%1 = extract %0, 2 : i4",
            "output \"q\" %1"
        ]
    );
}

/// The bits of a constant array can be `'Z'`, which a pin drives and logic has no value for.
#[test]
fn a_slice_of_a_constant_with_a_z_is_refused() {
    let text = top(
        "i : in natural range 0 to 7; q : out std_logic_vector(3 downto 0)",
        "constant c : std_logic_vector(7 downto 0) := \"01Z10110\";",
        "q <= c(i + 3 downto i);",
    );
    assert_eq!(
        refused(&text, "top"),
        ["'Z' where no three-state driver is @ c(i + 3 downto i)"]
    );
}

/// A slice of all elements and one of none do not look at their start.
#[test]
fn a_slice_of_all_or_no_elements_has_no_index() {
    let text = top(
        "a : in std_ulogic_vector(7 downto 0); i : in natural range 0 to 7;
         q : out std_ulogic_vector(7 downto 0)",
        "",
        "q <= a(i - 1 downto i) & a(i + 7 downto i);",
    );
    let found = run("top", &text);
    assert_eq!(
        ops(&found.ir),
        [
            "%0 = input \"a\" : i8",
            "%1 = input \"i\" : i3",
            "output \"q\" %0"
        ]
    );
}

/// Bounds of many terms cost one walk, and past the limit the slice is refused.
#[test]
fn bounds_of_many_terms_are_compared_once() {
    let text = |terms: usize| {
        let sum = vec!["i"; terms].join(" + ");
        top(
            "a : in std_ulogic_vector(7 downto 0); i : in natural range 0 to 7;
             q : out std_ulogic_vector(3 downto 0)",
            "",
            &format!("q <= a({sum} + 3 downto {sum});"),
        )
    };
    run("top", &text(20));
    let all = refused(&text(4000), "top");
    assert!(
        all[0].starts_with("slice whose width depends on values"),
        "{all:?}"
    );
}
