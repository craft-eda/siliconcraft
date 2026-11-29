//! The mutation names and the pipeline checks of `sc_synth::host` that a case file cannot say.

use sc_synth::host::{BitText, Mutation, WordText, run_bit, run_word};

#[test]
fn every_mutation_name_of_the_page_parses_and_no_other() {
    for name in [
        "fold.decoder_off_by_one",
        "fold.arm_complement",
        "width_reduce.known_const",
        "width_reduce.guarded_dividend",
        "facts.add_known",
        "dce.read_register",
    ] {
        assert!(Mutation::parse(name).is_ok(), "{name}");
    }
    for name in [
        "fold.",
        "fold.nothing",
        "width_reduce",
        "known_const",
        "dce.other",
        "bit.read_register",
        "",
    ] {
        let d = Mutation::parse(name).unwrap_err();
        assert_eq!(d.code().as_str(), "SYN1506", "{name}");
    }
}

#[test]
fn the_list_of_mutations_is_every_name_once() {
    let all = Mutation::all();
    assert_eq!(
        all.len(),
        8 + sc_word::NarrowRule::ALL.len() + sc_word::FactRule::ALL.len() + 1
    );
    for (i, m) in all.iter().enumerate() {
        assert!(!all[..i].contains(m), "{m:?} twice");
    }
}

const WORD: &str = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  output \"o0\" %0\n}\n";
const BIT: &str = "sc.bit 1\nmodule \"top\" {\n  %1 = input \"a\" 0\n  output \"y\" 0 %1\n}\n";

#[test]
fn a_pipeline_of_no_pass_is_a_syntax_error_and_a_clean_pass_keeps_the_text() {
    let mut w = WordText::read(WORD, "w").unwrap();
    let d = run_word(&mut w, "word()", None).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1501");
    run_word(&mut w, "word(gvn)", None).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(w.print(), WORD);
}

#[test]
fn a_bit_pipeline_refuses_what_it_cannot_run() {
    let mut b = BitText::read(BIT, "b").unwrap();
    let mut code = |p: &str| {
        run_bit(&mut b, p, None)
            .unwrap_err()
            .code()
            .as_str()
            .to_owned()
    };
    assert_eq!(code("bit(width_reduce)"), "SYN1503");
    assert_eq!(code("bit(dce{x=true})"), "SYN1504");
    assert_eq!(code("word(width_reduce)"), "SYN1502");
    assert_eq!(code("bit(scopes(dce))"), "SYN1505");
    assert_eq!(code("bit("), "SYN1501");
    run_bit(&mut b, "bit(dce)", None).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(b.print(), BIT);
}

#[test]
fn a_failed_pass_leaves_the_text_as_it_was() {
    let mut w = WordText::read(WORD, "w").unwrap();
    let before = w.print();
    assert!(run_word(&mut w, "word(width_reduce, nothing)", None).is_err());
    assert_eq!(w.print(), before);
}

#[test]
fn an_old_pass_id_in_a_pipeline_names_the_new_one() {
    let mut w = WordText::read(WORD, "w").unwrap();
    let d = run_word(&mut w, "word(narrow)", None).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1503");
    assert!(
        d.message.contains("renamed to `width_reduce`"),
        "{}",
        d.message
    );
}
