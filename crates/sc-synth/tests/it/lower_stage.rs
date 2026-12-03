//! Why this file is Rust: a case file checks the code of a failure only, and these cases check
//! the message of each op that `lower` refuses before it lowers anything.

#![allow(clippy::unwrap_used, reason = "tests")]

use sc_synth::host::WordText;
use sc_synth::{DontUse, LowerOpts, MatchLib, lower};

use crate::common::fixture;

const HEAD: &str = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  %1 = input \"i\" : i1\n  %2 = input \"clk\" : i1\n";

/// Each op that is not legal at the expand stage, with the text of its message.
const CASES: &[(&str, &str)] = &[
    (
        "  %3 = shiftx %0, %1 : i2\n",
        "word.shiftx of wop#3 after expand_shiftx: a `shiftx` is not legal",
    ),
    (
        "  %3 = array_create %0, %0 : !array<2 x i4>\n",
        "word.array_create of wop#3 after expand_shiftx: an array op is not legal",
    ),
    (
        "  %3 = array_create %0, %0 : !array<2 x i4>\n  %4 = array_get %3, %1 : i4\n",
        "word.array_get of wop#4 after expand_shiftx: an array op is not legal",
    ),
    (
        "  %3 = array_create %0, %0 : !array<2 x i4>\n  %4 = array_inject %3, %1, %0 : !array<2 x i4>\n",
        "word.array_inject of wop#4 after expand_shiftx: an array op is not legal",
    ),
    (
        "  %3 = memory \"mem[0:1][3:0]\" keep : !array<2 x i4>\n",
        "word.memory of wop#3 after expand_shiftx: a memory op is not legal",
    ),
    (
        "  %3 = memory \"mem[0:1][3:0]\" keep : !array<2 x i4>\n  %4 = read_port %3, %1 : i4\n",
        "word.read_port of wop#4 after expand_shiftx: a memory op is not legal",
    ),
    (
        "  %3 = memory \"mem[0:1][3:0]\" keep : !array<2 x i4>\n  write_port %3, %2, %1, %2, %0, %0 prio 0\n",
        "word.write_port of wop#4 after expand_shiftx: a memory op is not legal",
    ),
    (
        "  %3 = bitcast %0 : !array<2 x i2>\n",
        "word.bitcast of wop#3 after expand_shiftx: an array type is not legal",
    ),
    (
        "  %3 = const 0xff : !array<2 x i4>\n",
        "word.const of wop#3 after expand_shiftx: an array type is not legal",
    ),
    (
        "  %3 = const 0xff : !array<2 x i4>\n  %4 = freeze %3 : !array<2 x i4>\n",
        "word.freeze of wop#4 after expand_shiftx: an array type is not legal",
    ),
    (
        "  %3 = const 0xff : !array<2 x i4>\n  %4 = const 0x0 : !array<2 x i4>\n  %5 = mux %1, %3, %4 : !array<2 x i4>\n",
        "word.mux of wop#5 after expand_shiftx: an array type is not legal",
    ),
    (
        "  %3 = const 0xff : !array<2 x i4>\n  %4 = reg \"q[7:0]\" %2, %3 : !array<2 x i4>\n",
        "word.reg of wop#4 after expand_shiftx: an array type is not legal",
    ),
];

#[test]
fn every_array_and_memory_op_is_refused_before_the_lowering_with_wrd0140() {
    let libs = fixture::libs();
    let lib = MatchLib::new(libs, &DontUse::none()).unwrap();
    for (body, message) in CASES {
        let text = format!("{HEAD}{body}  output \"o\" %0\n}}\n");
        let w = WordText::read(&text, "case").unwrap_or_else(|d| panic!("{body}: {d:?}"));
        let ds = lower(&w.ir, libs, &lib, &LowerOpts::default()).unwrap_err();
        assert!(
            ds.iter().all(|d| d.code().as_str() == "WRD0140"),
            "{body}: {ds:?}"
        );
        assert!(
            ds.iter().any(|d| d.message.contains(message)),
            "{body}: want `{message}`, got {ds:?}"
        );
    }
}
