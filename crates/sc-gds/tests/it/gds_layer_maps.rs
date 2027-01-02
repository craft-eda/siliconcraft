//! The layer map reader on the technology files of the two platforms, as they are (the files
//! of the OpenROAD-flow-scripts platforms sky130hd and asap7, `crates/sc-io/testdata/gds/`):
//! every element is classified, and the layers of the design resolve to the published numbers.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_gds::{Purpose, read_layer_map};

fn read(name: &str) -> (sc_gds::LayerMap, Vec<craft_api::diag::Diagnostic>) {
    let text = match name {
        "sky130hd.lyt" => craft_testdata::SKY130HD_LYT,
        "asap7.lyt" => craft_testdata::ASAP7_LYT,
        other => panic!("no technology file {other}"),
    };
    read_layer_map(text, name).unwrap()
}

#[test]
fn the_sky130_file_maps_wires_vias_pins_and_labels_by_suffix() {
    let (m, notes) = read("sky130hd.lyt");
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "GDS0003");
    assert_eq!(m.dbu_um(), 0.001);
    assert_eq!(m.outline(), Some((235, 4)));
    let at = |l: &str, p| m.lookup(l, p).unwrap();
    assert_eq!(at("met1", Purpose::Wire), (68, 20));
    assert_eq!(at("met1", Purpose::Pin), (68, 16));
    assert_eq!(at("met1", Purpose::Label), (68, 5));
    assert_eq!(at("li1", Purpose::Wire), (67, 20));
    assert_eq!(at("mcon", Purpose::Via), (67, 44));
    assert_eq!(at("via4", Purpose::Via), (71, 44));
    assert_eq!(at("met5", Purpose::Via), (72, 20));
}

#[test]
fn the_asap7_file_maps_without_suffix_for_wires_and_vias() {
    let (m, notes) = read("asap7.lyt");
    assert_eq!(notes.len(), 1);
    assert_eq!(m.dbu_um(), 0.00025);
    assert_eq!(m.outline(), Some((235, 0)));
    let at = |l: &str, p| m.lookup(l, p).unwrap();
    assert_eq!(at("M1", Purpose::Wire), (19, 0));
    assert_eq!(at("M1", Purpose::Pin), (19, 251));
    assert_eq!(at("M4", Purpose::Label), (40, 2));
    assert_eq!(at("V2", Purpose::Via), (25, 0));
    // A purpose the file does not give for a layer is an error with the name.
    let e = m.lookup("V2", Purpose::Pin).unwrap_err();
    assert_eq!(e.code().as_str(), "GDS0004");
    assert!(e.message.contains("V2.PIN"), "{}", e.message);
}
