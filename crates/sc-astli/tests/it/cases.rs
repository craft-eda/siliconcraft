//! A selection of several arms: one `onehot_mux` where the constants that the arms test show that
//! at most one holds, and a chain of `mux`, the first arm outermost, where two may.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use sc_word::{OpKind, WordIr};

use crate::elaborate::{one, print};
use crate::rows::run;

/// The Word IR of a `t` with the inputs `s`, `a`, `b` and `c`, the output `y` and the process
/// `body`, which verifies without a word, and how many `mux`, `onehot_mux` and `concat` it has.
fn selection(body: &str) -> (WordIr, [usize; 3]) {
    let text = format!(
        "module t (input logic [2:0] s, input logic [3:0] a, b, c, output logic [3:0] y);
  always_comb begin
    {body}
  end
endmodule
"
    );
    let done = one(&text).unwrap();
    let report = sc_word::verify(
        &done.ir,
        &sc_db::DpRegionTable::default(),
        &sc_word::VerifyOptions::structural(100),
    );
    assert!(report.diags.is_empty(), "{:?}", report.diags);
    let ops = done.ir.ops_of(done.tops[0]);
    let count = |kind| {
        ops.iter()
            .filter(|op| done.ir.op_kind(**op) == kind)
            .count()
    };
    let counts = [OpKind::Mux, OpKind::OnehotMux, OpKind::Concat].map(count);
    (done.ir, counts)
}

/// Checks `y` for each value of `s`, with 1, 2 and 4 at `a`, `b` and `c`.
fn gives(ir: &WordIr, expected: [u64; 8]) {
    let top = ir.modules()[0];
    for (s, y) in (0..).zip(expected) {
        let inputs = [("s", s), ("a", 1), ("b", 2), ("c", 4)];
        assert_eq!(run(ir, top, &inputs), y, "s = {s}\n{}", print(ir));
    }
}

#[test]
fn a_case_over_constants_is_one_onehot_mux() {
    let (ir, counts) = selection(
        "case (s)
      3'd1, 3'd6: y = a;
      3'd2: y = b;
      3'd5: y = c;
      default: y = 4'd8;
    endcase",
    );
    assert_eq!(counts, [0, 1, 1], "{}", print(&ir));
    gives(&ir, [8, 1, 2, 8, 8, 4, 1, 8]);
}

/// Bits that other arms write are other values, and all of them have one select.
#[test]
fn the_variables_of_a_case_share_its_select() {
    let (ir, [mux, onehot, _]) = selection(
        "logic [3:0] n;
    case (s)
      3'd1: begin y = a; n = b; end
      3'd2: begin y = b; n = c; end
      default: begin y = c; n = a; end
    endcase
    y = y ^ n;",
    );
    assert_eq!((mux, onehot), (0, 2), "{}", print(&ir));
    let text = print(&ir);
    assert_eq!(text.matches("= concat").count(), 1, "{text}");
    gives(&ir, [5, 3, 6, 5, 5, 5, 5, 5]);
}

#[test]
fn patterns_that_no_value_shares_are_one_onehot_mux() {
    let (ir, counts) = selection(
        "casez (s)
      3'b1??: y = a;
      3'b01?: y = b;
      default: y = c;
    endcase",
    );
    assert_eq!(counts, [0, 1, 1], "{}", print(&ir));
    gives(&ir, [4, 4, 2, 2, 1, 1, 1, 1]);
}

/// The first item that matches counts. What was made to find out that they overlap is gone.
#[test]
fn patterns_that_overlap_are_a_chain() {
    let (ir, counts) = selection(
        "casez (s)
      3'b1??: y = a;
      3'b?1?: y = b;
      3'b??1: y = c;
      default: y = 4'd8;
    endcase",
    );
    assert_eq!(counts, [3, 0, 0], "{}", print(&ir));
    gives(&ir, [8, 4, 2, 2, 1, 1, 1, 1]);
}

/// No constant tells the bits apart, so the promise of `unique` alone gives no `onehot_mux`.
#[test]
fn conditions_that_are_no_constants_are_a_chain() {
    let (ir, counts) = selection(
        "unique case (1'b1)
      s[2]: y = a;
      s[1]: y = b;
      default: y = c;
    endcase",
    );
    assert_eq!(counts, [2, 0, 0], "{}", print(&ir));
    gives(&ir, [4, 4, 2, 2, 1, 1, 1, 1]);
}
