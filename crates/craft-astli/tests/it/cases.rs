//! A selection of several arms: one `onehot_mux` where the constants that the arms test show that
//! at most one holds, or the source says it with `unique`, and a chain of `mux`, the first arm
//! outermost, where two may.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_word::{OpKind, WordIr};

use crate::elaborate::{one, print};
use crate::rows::known;

/// The Word IR of a `t` with the inputs `s`, `a`, `b` and `c`, the output `y` and the process
/// `body`, which verifies without a word, and how many `mux`, `onehot_mux` and `concat` it has.
fn selection(body: &str) -> (WordIr, [usize; 3]) {
    verified(body, &[])
}

/// The [`selection`] of a `body` with one `onehot_mux` whose select the verifier takes to be
/// one-hot and cannot prove.
fn assumed(body: &str) -> (WordIr, [usize; 3]) {
    verified(body, &["WRD0110"])
}

fn verified(body: &str, codes: &[&str]) -> (WordIr, [usize; 3]) {
    let text = format!(
        "module t (input logic [2:0] s, input logic [3:0] a, b, c, output logic [3:0] y);
  always_comb begin
    {body}
  end
endmodule
"
    );
    let done = one(&text).unwrap();
    let report = craft_word::verify(
        &done.ir,
        &craft_db::DpRegionTable::default(),
        &craft_word::VerifyOptions::structural(100),
    );
    let found: Vec<&str> = report.diags.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(found, codes, "{:?}", report.diags);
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
    may_give(ir, expected.map(Some).to_vec());
}

/// As [`gives`], with `None` where `y` is undefined.
fn may_give(ir: &WordIr, expected: Vec<Option<u64>>) {
    assert_eq!(expected.len(), 8);
    let top = ir.modules()[0];
    for (s, y) in (0..).zip(expected) {
        let inputs = [("s", s), ("a", 1), ("b", 2), ("c", 4)];
        assert_eq!(known(ir, top, &inputs), y, "s = {s}\n{}", print(ir));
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

/// The last item of a `case` that names every value keeps the value it stands for, so that a test
/// for the same value in what it computes is the same op.
#[test]
fn the_last_value_of_a_full_case_is_tested() {
    for qualifier in ["", "unique "] {
        let (ir, [mux, onehot, _]) = selection(&format!(
            "{qualifier}case (s[1:0])
      2'd0: y = a;
      2'd2, 2'd3: y = b;
      2'd1: y = s[1:0] == 2'd1 ? c : a;
      default: y = 4'd8;
    endcase"
        ));
        let text = print(&ir);
        assert_eq!((mux, onehot), (1, 1), "{text}");
        let count = |op: &str| text.matches(op).count();
        assert_eq!((count("= icmp eq"), count("= not")), (5, 0), "{text}");
        gives(&ir, [1, 4, 2, 2, 1, 4, 2, 2]);
    }
}

/// Two items name 1, so the first counts and the select with the value that is left goes.
#[test]
fn a_full_case_that_names_a_value_twice_is_a_chain() {
    let (ir, counts) = selection(
        "case (s[1:0])
      2'd0: y = a;
      2'd1: y = b;
      2'd1, 2'd2: y = c;
      2'd3: y = 4'd8;
    endcase",
    );
    assert_eq!(counts, [3, 0, 0], "{}", print(&ir));
    gives(&ir, [1, 2, 4, 8, 1, 2, 4, 8]);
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

/// No constant tells the bits apart, so only the source says that no two of them are 1.
#[test]
fn conditions_that_are_no_constants_are_one_onehot_mux_with_unique_alone() {
    let body = "case (1'b1)
      s[2]: y = a;
      s[1]: y = b;
      default: y = c;
    endcase";
    for qualifier in ["", "priority "] {
        let (ir, counts) = selection(&format!("{qualifier}{body}"));
        assert_eq!(counts, [2, 0, 0], "{}", print(&ir));
        gives(&ir, [4, 4, 2, 2, 1, 1, 1, 1]);
    }
    for qualifier in ["unique ", "unique0 "] {
        let (ir, counts) = assumed(&format!("{qualifier}{body}"));
        assert_eq!(counts, [0, 1, 1], "{}", print(&ir));
        let expected = [4, 4, 2, 2, 1, 1].map(Some);
        may_give(&ir, [&expected[..], &[None, None]].concat());
    }
}

/// As a `case` is, an `if` with all of its `else if`.
#[test]
fn a_unique_if_is_one_onehot_mux() {
    let (ir, counts) = assumed(
        "y = 4'd8;
    unique0 if (s[2]) y = a;
    else if (s[1]) y = b;
    else if (s[0]) y = c;",
    );
    assert_eq!(counts, [0, 1, 1], "{}", print(&ir));
    let expected = [Some(8), Some(4), Some(2), None, Some(1), None, None, None];
    may_give(&ir, expected.to_vec());
}

/// The conditions may overlap where the branch that they stand in is not taken: `unique` says
/// nothing there, and the value is defined.
#[test]
fn a_unique_case_in_a_branch_that_is_not_taken_changes_nothing() {
    let (ir, [mux, onehot, _]) = assumed(
        "y = 4'd8;
    if (s[2])
      unique case (1'b1)
        s[1]: y = a;
        s[0]: y = b;
        default: y = c;
      endcase",
    );
    assert_eq!((mux, onehot), (1, 1), "{}", print(&ir));
    let expected = [Some(8), Some(8), Some(8), Some(8)];
    let taken = [Some(4), Some(2), Some(1), None];
    may_give(&ir, [expected, taken].concat());
}
