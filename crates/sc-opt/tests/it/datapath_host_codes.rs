//! The codes of the pass test host of `datapath`: each is raised by one case and the message names
//! it.
#![allow(clippy::unwrap_used, reason = "tests")]

use craft_api::diag::Diagnostic;
use sc_synth::host::WordText;

use crate::case_checks::lib_set;
use crate::datapath_host::run_datapath;

const WORD: &str = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  %2 = add %0, %1 : i4\n  output \"y\" %2\n}\n";

fn datapath(pipeline: &str, sdc: Option<(&str, &str)>) -> Diagnostic {
    let text = WordText::read(WORD, "t.sw").unwrap();
    match run_datapath(&text, pipeline, sdc, lib_set()) {
        Ok(_) => panic!("{pipeline}: ran"),
        Err(d) => d,
    }
}

#[test]
fn a_datapath_pipeline_of_other_segments_is_syn1507() {
    let e = datapath("word(lower),bit(datapath),netlist(uniquify)", None);
    assert_eq!(e.code().as_str(), "SYN1507", "{e:?}");
    assert!(
        e.message.contains("is not `word(lower),bit(datapath)`"),
        "{}",
        e.message
    );
}

#[test]
fn constraints_that_do_not_read_are_syn1509_with_the_reason() {
    let e = datapath(
        "word(lower),bit(datapath)",
        Some(("set_input_delay {", "bad.sdc")),
    );
    assert_eq!(e.code().as_str(), "SYN1509", "{e:?}");
    assert!(
        e.message
            .starts_with("the constraints `bad.sdc` do not read: "),
        "{}",
        e.message
    );
}
