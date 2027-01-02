//! An element of an array picked or written by an index: an op on the array of rows, where the
//! place is a product that keeps all its bits, and a shift by the place otherwise.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_word::{Bits, Evaluator, OpId, OpKind, StrId, ValueId, WModuleId, WordIr};

use crate::elaborate::{one, print};

/// The output `y` of the top for the inputs, by name.
pub(crate) fn run(ir: &WordIr, m: WModuleId, inputs: &[(&str, u64)]) -> u64 {
    known(ir, m, inputs).expect("the output is defined")
}

/// The output `y` of the top for the inputs, by name; `None` if a bit of it is undefined.
pub(crate) fn known(ir: &WordIr, m: WModuleId, inputs: &[(&str, u64)]) -> Option<u64> {
    let ops = ir.ops_of(m);
    let name = |op: OpId| ir.str(StrId::new(ir.op_attr(op)[0]));
    let free: Vec<(ValueId, Bits)> = ops
        .iter()
        .filter(|op| ir.op_kind(**op) == OpKind::Input)
        .map(|op| {
            let value = ValueId::new(ir.op_results(*op).start);
            let given = inputs.iter().find(|(n, _)| *n == name(*op)).unwrap().1;
            let bits = Bits::from_u64(ir.value_width(value), given).unwrap();
            (value, bits)
        })
        .collect();
    let values = Evaluator::new(ir, m).unwrap().eval(&free).unwrap();
    let output = ops
        .iter()
        .find(|op| ir.op_kind(**op) == OpKind::Output && name(**op) == "y")
        .unwrap();
    let value = ir.op_args(*output)[0];
    let (_, value) = values.iter().find(|(v, _)| *v == value).unwrap();
    let words = value.bits.words().iter().rev();
    let whole = words.fold(0, |a, w| a << 32 | u64::from(*w));
    value.is_known().then_some(whole)
}

#[test]
fn an_element_is_read_and_written_as_a_row() {
    let done = one(
        "module t (input logic [3:0][3:0] a, input logic [1:0] i, j, output logic [3:0][3:0] y);
  always_comb begin
    y = a;
    y[j] = a[i];
  end
endmodule
",
    )
    .unwrap();
    let text = print(&done.ir);
    assert!(text.contains("array_get"), "{text}");
    assert!(text.contains("array_inject"), "{text}");
    assert!(!text.contains("shl") && !text.contains("shiftx"), "{text}");
    for (i, j, y) in [(0, 3, 0x1321), (3, 0, 0x4324), (2, 1, 0x4331)] {
        let inputs = [("a", 0x4321), ("i", i), ("j", j)];
        assert_eq!(run(&done.ir, done.tops[0], &inputs), y, "a[{i}] to {j}");
    }
}

/// An array of one element, as in a FIFO of one entry: the place is a row too, and the index
/// decides only whether it is inside.
#[test]
fn the_only_element_is_a_row() {
    let done = one(
        "module t (input logic [0:0][3:0] a, input logic i, j, output logic [0:0][3:0] y);
  always_comb begin
    y = ~a;
    y[j] = a[i];
  end
endmodule
",
    )
    .unwrap();
    let text = print(&done.ir);
    assert!(text.contains("array_get"), "{text}");
    assert!(text.contains("array_inject"), "{text}");
    assert!(!text.contains("shl") && !text.contains("shiftx"), "{text}");
    for (i, j, y) in [(0, 0, Some(0x5)), (0, 1, Some(0xa)), (1, 0, None)] {
        let inputs = [("a", 0x5), ("i", i), ("j", j)];
        assert_eq!(known(&done.ir, done.tops[0], &inputs), y, "a[{i}] to {j}");
    }
}

/// `i * 2'd2` has two bits, so the place of `i == 2` is 0 and not 4: no row.
#[test]
fn a_place_that_loses_its_top_bits_is_no_row() {
    let done = one(
        "module t (input logic [7:0] a, input logic [1:0] i, output logic [1:0] y);
  assign y = a[i * 2'd2 +: 2];
endmodule
",
    )
    .unwrap();
    let text = print(&done.ir);
    assert!(text.contains("shiftx"), "{text}");
    assert!(!text.contains("array_get"), "{text}");
    // 0b11_10_01_00: the row 0 for i of 0 and 2, the row 1 for i of 1 and 3.
    for (i, y) in [(0, 0), (1, 1), (2, 0), (3, 1)] {
        assert_eq!(
            run(&done.ir, done.tops[0], &[("a", 0b1110_0100), ("i", i)]),
            y
        );
    }
}

/// The place is a product, but with another number than the width of the part.
#[test]
fn a_part_of_an_element_is_no_row() {
    let done = one(
        "module t (input logic [7:0] a, input logic i, output logic [1:0] y);
  assign y = a[i * 4 +: 2];
endmodule
",
    )
    .unwrap();
    for (i, y) in [(0, 0b00), (1, 0b10)] {
        let inputs = [("a", 0b1110_0100), ("i", i)];
        assert_eq!(run(&done.ir, done.tops[0], &inputs), y);
    }
}

/// A write that is not at a multiple of its width goes through a mask, and what falls off the
/// end is dropped.
#[test]
fn a_part_at_any_place_is_shifted() {
    let done = one("module t (input logic [7:0] a, input logic [2:0] i, input logic [2:0] d, output logic [7:0] y);
  always_comb begin
    y = a;
    y[i +: 3] = d;
  end
endmodule
")
    .unwrap();
    let text = print(&done.ir);
    assert!(
        text.contains("shl") && !text.contains("array_inject"),
        "{text}"
    );
    for (i, y) in [(0, 0b1111_1101), (4, 0b1101_1111), (7, 0b1111_1111)] {
        let inputs = [("a", 0xff), ("i", i), ("d", 0b101)];
        assert_eq!(run(&done.ir, done.tops[0], &inputs), y, "at {i}");
    }
}

/// `astli` writes an extension as a concatenation. A constant 0 of the source above a value is
/// the same function, so it is one too.
#[test]
fn an_extension_is_one_op() {
    let done = one("module t (input logic signed [3:0] a, input logic [3:0] b,
          output logic [7:0] y, z, u, output logic [4:0] v, w);
  assign y = 8'(a);
  assign u = 8'(signed'(a ^ 4'sd1));
  assign z = 8'(b);
  assign v = {b[2], b};
  assign w = {1'b1, b};
endmodule
")
    .unwrap();
    let text = print(&done.ir);
    let count = |op: &str| text.matches(op).count();
    assert_eq!(
        (count("= sext"), count("= zext"), count("= concat")),
        (2, 1, 2),
        "{text}"
    );
    for (a, y) in [(0b0111, 0x07), (0b1000, 0xf8)] {
        assert_eq!(run(&done.ir, done.tops[0], &[("a", a), ("b", 0)]), y);
    }
}

/// The copies of the top bit in `{{4{a[3]}}, a}` are one part, and the extension stays one op, so
/// that the multiplier is as narrow as the factors. Copies of another bit are no extension.
#[test]
fn an_extension_written_by_hand_is_one_op() {
    let done = one("module t (input logic [3:0] a, b, output logic [7:0] y, z);
  assign y = {{4{a[3]}}, a} * {{4{b[3]}}, b};
  assign z = {{4{a[2]}}, a};
endmodule
")
    .unwrap();
    let text = print(&done.ir);
    let extended: Vec<&str> = text.lines().filter(|l| l.contains("= sext")).collect();
    assert_eq!(extended.len(), 2, "{text}");
    assert!(extended[0].ends_with("sext %0 : i8"), "{text}");
    assert!(extended[1].ends_with("sext %1 : i8"), "{text}");
    for (a, b, y) in [(3, 7, 21), (15, 7, 256 - 7), (8, 9, 56)] {
        assert_eq!(run(&done.ir, done.tops[0], &[("a", a), ("b", b)]), y);
    }
}

/// The signed extension of `{1'b0, b}` is no `zext`: a product with a `sext` and a `zext` has no
/// term with narrow factors (`macc`), so its multiplier is as wide as the result.
#[test]
fn a_signed_extension_of_a_zero_stays_signed() {
    for zero in ["1'b0", "2'b0"] {
        let done = one(&format!(
            "module t (input logic signed [3:0] a, input logic [3:0] b, output logic [8:0] y);
  assign y = a * $signed({{{zero}, b}});
endmodule
"
        ))
        .unwrap();
        let text = print(&done.ir);
        let count = |op: &str| text.matches(op).count();
        assert_eq!((count("= sext"), count("= concat")), (2, 0), "{text}");
        for (a, b, y) in [(3, 15, 45), (15, 15, 512 - 15), (8, 9, 512 - 72)] {
            assert_eq!(run(&done.ir, done.tops[0], &[("a", a), ("b", b)]), y);
        }
    }
}

/// A write to a part of an element reads the row and writes it back with the part in it, also
/// where the number of bits of a row is no power of two.
#[test]
fn a_part_of_an_element_is_written_as_its_row() {
    let done = one(
        "module t (input logic [2:0][4:0] a, input logic [1:0] i, input logic [1:0] d,
          output logic [2:0][4:0] y);
  always_comb begin
    y = a;
    y[i][2:1] = d;
  end
endmodule
",
    )
    .unwrap();
    let text = print(&done.ir);
    assert!(
        text.contains("array_inject") && !text.contains("shl"),
        "{text}"
    );
    let a = 0b01101_10010_10000;
    for (i, d, y) in [
        (0, 0b11, 0b01101_10010_10110),
        (1, 0b10, 0b01101_10100_10000),
        (2, 0b01, 0b01011_10010_10000),
        (3, 0b11, a),
    ] {
        let inputs = [("a", a), ("i", i), ("d", d)];
        assert_eq!(run(&done.ir, done.tops[0], &inputs), y, "row {i}");
    }
}

/// Two elements from a computed one up are no row: the place is the index times the bits of an
/// element, with all bits of the product.
#[test]
fn a_part_of_two_elements_is_shifted() {
    let read = "y = a[i +: 2]; end";
    let write = "y = a; y[i +: 2] = d; end";
    let cases = [
        (read, [(0, 0o10), (1, 0o21), (2, 0o32)]),
        (write, [(1, 0o3650), (2, 0o6510), (3, 0o5210)]),
    ];
    for (body, values) in cases {
        let ty = if body == read { "[5:0]" } else { "[3:0][2:0]" };
        let done = one(&format!(
            "module t (input logic [3:0][2:0] a, input logic [1:0] i, input logic [5:0] d,
          output logic {ty} y);
  always_comb begin
    {body}
endmodule
"
        ))
        .unwrap();
        let text = print(&done.ir);
        assert!(!text.contains("array_"), "{text}");
        for (i, y) in values {
            let inputs = [("a", 0o3210), ("i", i), ("d", 0o65)];
            assert_eq!(run(&done.ir, done.tops[0], &inputs), y, "{body} {i}");
        }
    }
}

/// The one element of an array is all of the word, so no array has it as a row.
#[test]
fn a_part_of_the_only_element_is_shifted() {
    let done = one(
        "module t (input logic [0:0][3:0] a, input logic i, input logic [1:0] d,
          output logic [0:0][3:0] y);
  always_comb begin
    y = a;
    y[i][2:1] = d;
  end
endmodule
",
    )
    .unwrap();
    for (i, y) in [(0, 0b1101), (1, 0b1001)] {
        let inputs = [("a", 0b1001), ("i", i), ("d", 0b10)];
        assert_eq!(run(&done.ir, done.tops[0], &inputs), y, "row {i}");
    }
}
