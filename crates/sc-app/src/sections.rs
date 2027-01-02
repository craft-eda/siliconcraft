//! The checkpoint sections of the extensions this build reads.

use craft_db::SectionRegistry;

/// The registry of every checkpoint section this build reads: the core sections and the
/// extensions `rtl`, `bit`, `ctree`, `scan`, `groute`, `hier`, `def_use`, `pdn`, `pin_rules`, `power_intent`, `saif`, `tap`, `word`,
/// `word.golden` and `lit_nets`.
///
/// Every checkpoint read and `db.migrate` use it, so a checkpoint with Word or Bit IR
/// sections loads, and one with a section no build here knows is `DB0108`.
///
/// # Panics
/// Never: the definitions are static and the registry test registers all of them.
#[must_use]
#[allow(
    clippy::expect_used,
    reason = "the definitions are static and the registry test registers all of them"
)]
pub fn section_registry() -> SectionRegistry {
    let mut reg = SectionRegistry::core();
    for def in [
        &craft_bit::BIT,
        &sc_ctree::CTREE,
        &craft_db::HIER,
        &sc_dft::SCAN,
        &sc_floorplan::PDN,
        &sc_io::def::DEF_USE,
        &sc_floorplan::TAP,
        &sc_route::groute::GROUTE,
        &sc_pins::PIN_RULES,
        &sc_power_intent::POWER_INTENT,
        &sc_power::ACTIVITY,
        &craft_frontend::elab_bundle::ELAB_BUNDLE,
        &craft_frontend::rtl::RTL,
        &craft_word::WORD,
        &craft_word::WORD_GOLDEN,
        &sc_synth::CLOCK_GATING,
        &sc_synth::EQUIV_RECORD,
        &sc_synth::LIT_NETS,
        &sc_synth::RELAX_AREA,
        &sc_synth::SEQ_RELATIONS,
        &sc_synth::TOPS,
        &sc_synth::TREE_ARRIVAL,
        &sc_timing::LATENCY_ANNOTATIONS,
        &craft_word::UNDEF_RECORDS,
    ] {
        reg.register(def)
            .expect("the extension definitions of this build are valid");
    }
    reg
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_bit::BitIr;
    use craft_db::Db;
    use craft_db::tables::MasterRef;
    use craft_word::{OpSpec, WordIr};

    use super::*;

    #[test]
    fn section_registry_has_word_bit_and_rtl() {
        let reg = section_registry();
        let names: Vec<_> = reg.extensions().iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            [
                "activity",
                "bit",
                "clock_gating",
                "ctree",
                "def_use",
                "equiv_record",
                "groute",
                "hier",
                "latency_annotations",
                "lit_nets",
                "pdn",
                "pin_rules",
                "power_intent",
                "relax_area",
                "rtl",
                "scan",
                "seq_relations",
                "slang.bundle",
                "tap",
                "tops",
                "tree_arrival",
                "undef_records",
                "word",
                "word.golden"
            ]
        );
    }

    #[test]
    fn dissolve_retags_word_and_bit() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let u0 = t
            .add_inst(craft_db::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
            .unwrap();
        let u1 = t
            .add_inst(craft_db::ROOT_SCOPE, "u1", top, MasterRef::Module(top))
            .unwrap();
        let r0 = t.add_dp_region("r0");
        t.set_inst_dp_region(u0, Some(r0)).unwrap();
        t.set_inst_dp_region(u1, Some(r0)).unwrap();
        let mut word = WordIr::new();
        let wm = word.add_module("top").unwrap();
        let op = word
            .add_op(wm, OpSpec::Undef { width: 1 }, Some(r0), None)
            .unwrap();
        let golden = word.golden();
        let mut bit = BitIr::new();
        let bm = bit.add_module("top");
        let a = bit.add_input(bm, "a", 0).unwrap();
        let b = bit.add_input(bm, "b", 0).unwrap();
        let and = bit.and(bm, a, b, Some(r0)).unwrap();
        t.set_extension(Arc::new(word)).unwrap();
        t.set_extension(Arc::new(golden)).unwrap();
        t.set_extension(Arc::new(bit)).unwrap();
        let _ = t.commit("setup");
        let before = db.snapshot();

        let mut t = db.begin();
        let note = t.dissolve_dp_region(r0).unwrap();
        let change = t.commit("dissolve");
        assert_eq!(note.code().as_str(), "DB0016");
        assert!(
            note.message
                .ends_with("dissolved in the netlist, bit and word"),
            "{}",
            note.message
        );
        assert_eq!(change.dirty.extensions, ["bit", "word"]);
        let snap = db.snapshot();
        let d = &snap.design;
        assert_eq!(d.insts.dp_region_of(u0), None);
        assert_eq!(d.insts.dp_region_of(u1), None);
        assert_eq!(
            d.ext::<WordIr>(&craft_word::WORD).unwrap().op_dp_region(op),
            None
        );
        assert_eq!(
            d.ext::<WordIr>(&craft_word::WORD_GOLDEN)
                .unwrap()
                .op_dp_region(op),
            Some(r0)
        );
        assert_eq!(
            d.ext::<BitIr>(&craft_bit::BIT)
                .unwrap()
                .node_dp_region(and.node()),
            None
        );

        db.undo().unwrap();
        let back = db.snapshot();
        assert!(back.design.content_eq(&before.design));
        assert_eq!(back.design.insts.dp_region_of(u0), Some(r0));
        assert_eq!(
            back.design
                .ext::<BitIr>(&craft_bit::BIT)
                .unwrap()
                .node_dp_region(and.node()),
            Some(r0)
        );
    }
}
