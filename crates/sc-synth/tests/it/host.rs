//! The mutation names and the pipeline checks of `sc_synth::host` that a case file cannot say.

use sc_synth::host::{
    BitText, IrText, Mutation, WordText, run_bit, run_techmap, run_text, run_word,
};

#[test]
fn every_mutation_name_of_the_page_parses_and_no_other() {
    for name in [
        "fold.decoder_off_by_one",
        "fold.arm_complement",
        "fold.onehot_same_first",
        "fold.onehot_same_unproved",
        "fold.onehot_pair_swap",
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
        (17 + 6 + 6)
            + craft_word::NumberFault::ALL.len()
            + craft_word::NarrowRule::ALL.len()
            + craft_word::FactRule::ALL.len()
            + 5
            + 2
            + 9
            + sc_synth::ControlFault::ALL.len()
            + sc_synth::StrashFault::ALL.len()
            + sc_synth::ExpandXorFault::ALL.len()
            + sc_synth::DissolveFault::ALL.len()
            + sc_synth::fault_hooks().len()
            + sc_synth::ShareFault::ALL.len()
            + sc_synth::ExpandFault::ALL.len()
            + sc_synth::PredecodeFault::ALL.len()
            + sc_synth::TechmapFault::ALL.len()
            + sc_synth::MulFault::ALL.len()
            + sc_synth::BoothFault::ALL.len()
            + sc_synth::MemoryShareFault::ALL.len()
            + sc_synth::RefineFault::ALL.len()
            + sc_synth::MarkFault::ALL.len()
            + sc_synth::ShiftxFault::ALL.len()
            + sc_synth::CsaFault::ALL.len()
            + sc_synth::SroaFault::ALL.len()
            + sc_synth::UniquifyFault::ALL.len()
            + sc_synth::MemoryMapFault::ALL.len()
            + sc_synth::RetypeFault::ALL.len()
            + sc_synth::FlattenFault::ALL.len()
            + sc_synth::SplitFault::ALL.len()
            + sc_synth::DffFault::ALL.len()
            + sc_synth::ClockGateFault::ALL.len()
            + sc_synth::inline::PinFault::ALL.len()
            + sc_synth::FactFault::ALL.len()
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
    // `pins` means nothing to `dce`.
    assert_eq!(code("bit(dce{pins=[\"u/b\"]})"), "SYN1504");
    assert_eq!(code("word(width_reduce)"), "SYN1502");
    assert_eq!(code("bit(scopes(dce))"), "SYN1505");
    assert_eq!(code("bit("), "SYN1501");
    run_bit(&mut b, "bit(dce)", None).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(b.print(), BIT);
}

#[test]
fn a_block_that_matches_no_module_is_syn1511_and_a_named_one_runs() {
    let mut b = BitText::read(BIT, "b").unwrap();
    let d = run_bit(&mut b, "bit(port_constants{blocks=[\"nothing\"]})", None).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1511");
    assert!(format!("{d:?}").contains("`nothing`"), "{d:?}");
    run_bit(&mut b, "bit(port_constants{blocks=[\"top\"]})", None)
        .unwrap_or_else(|d| panic!("{d:?}"));
}

#[test]
fn a_failed_pass_leaves_the_text_as_it_was() {
    let mut w = WordText::read(WORD, "w").unwrap();
    let before = w.print();
    assert!(run_word(&mut w, "word(width_reduce, nothing)", None).is_err());
    assert_eq!(w.print(), before);
}

#[test]
fn an_unknown_pass_in_a_pipeline_is_named() {
    let mut w = WordText::read(WORD, "w").unwrap();
    let d = run_word(&mut w, "word(narrow)", None).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1503");
    assert!(
        d.message.contains("`narrow` is not a pass"),
        "{}",
        d.message
    );
}

#[test]
fn a_second_segment_where_the_command_runs_one_is_syn1507() {
    let mut w = WordText::read(WORD, "w").unwrap();
    let d = run_word(&mut w, "word(gvn),bit(dce)", None).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1507", "{d:?}");
    assert!(
        d.message.contains("column") && d.message.contains("follows a pass that changes the IR"),
        "{}",
        d.message
    );
}

#[test]
fn a_map_pipeline_of_two_passes_is_syn1507() {
    let b = BitText::read(BIT, "b").unwrap();
    let libs = std::sync::Arc::new(crate::map::libs().clone());
    let d = run_techmap(&b, "bit(techmap,dce)", &libs).err().unwrap();
    assert_eq!(d.code().as_str(), "SYN1507", "{d:?}");
    assert!(
        d.message
            .contains("the map is the one pass of its pipeline"),
        "{}",
        d.message
    );
}

#[test]
fn a_pass_after_lower_in_its_segment_is_syn1508() {
    let w = WordText::read(WORD, "w").unwrap();
    let d = run_text(IrText::Word(w), "word(lower,gvn)", None, None)
        .err()
        .unwrap();
    assert_eq!(d.code().as_str(), "SYN1508", "{d:?}");
    assert!(
        d.message
            .contains("`lower` hands the Bit IR over, so it ends its segment"),
        "{}",
        d.message
    );
}

#[test]
fn a_database_that_holds_a_library_set_does_not_take_another_syn1510() {
    let libs = std::sync::Arc::new(crate::map::libs().clone());
    let mut db = craft_db::Db::new();
    let mut t = db.begin();
    t.set_libs((*libs).clone()).unwrap();
    let _ = t.commit("libs");
    let mut txn = db.begin();
    let ir = craft_bit::text::parse(BIT, "b", &mut txn).unwrap();
    let _ = txn.commit("bit");
    let b = BitText::from_parts(db, ir);
    let d = run_techmap(&b, "bit(techmap)", &libs).err().unwrap();
    assert_eq!(d.code().as_str(), "SYN1510", "{d:?}");
    assert!(
        d.message.starts_with("the library set does not set: "),
        "{}",
        d.message
    );
}

/// The map writes the whole netlist in one transaction: its calls are counted into one
/// operation, not logged one operation each (48 bytes a call on a design of millions of
/// gates). Without `Txn::bulk` in the pass the group holds an operation for each module,
/// instance, net and pin.
#[test]
fn the_map_logs_its_netlist_calls_as_one_counted_operation() {
    let text = "sc.bit 1\nmodule \"top\" {\n  %1 = input \"a\" 0\n  %2 = input \"b\" 0\n  %3 = and %1, %2\n  output \"y\" 0 %3\n}\n";
    let b = BitText::read(text, "b").unwrap();
    let libs = std::sync::Arc::new(crate::map::libs().clone());
    let made = run_techmap(&b, "bit(techmap)", &libs).unwrap();
    let group = made
        .db
        .history()
        .iter()
        .rev()
        .find(|g| g.label == "synth.map")
        .expect("the map commits a group");
    let bulks: Vec<_> = group
        .ops
        .iter()
        .filter_map(|op| match op {
            craft_db::Op::Bulk(b) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(bulks.len(), 1, "{:?}", group.ops);
    assert!(bulks[0].insts > 0 && bulks[0].nets > 0, "{:?}", bulks[0]);
    assert!(
        group.ops.len() < 20,
        "{} operations are logged one by one",
        group.ops.len()
    );
}
