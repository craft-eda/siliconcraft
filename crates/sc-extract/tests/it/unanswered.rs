//! What a model file has no value for, asked before any design is there.

use std::sync::Arc;

use craft_core::geom::Rect;
use craft_db::LibSet;
use craft_db::library::{RcChoices, RcModel, Shape};
use sc_extract::unanswered;
use sc_rckit::testing::{Second, bytes, content};
use sc_rcmodel::content::{Content, Record};

use crate::common::{V1, World, pt};

/// The kinds of questions without an answer, and the reason of each, for the made-up file with `change`.
fn open(change: impl Fn(&mut Content)) -> Vec<(String, &'static str)> {
    let w = World::new();
    let snap = w.db.snapshot();
    // The via with pads alone, with a cut as the file has one.
    let mut loaded = snap.design.libs.as_deref().unwrap().libs[0].clone();
    let mut library = (*loaded.library).clone();
    library.route.vias.remove(0);
    library.route.vias[0]
        .shapes
        .push(Shape::unmasked(V1, Rect::new(pt(-50, -50), pt(50, 50))));
    loaded.library = Arc::new(library);
    let libs = LibSet::from_libraries("tt", vec![loaded]).unwrap();
    let mut file = content(&["sub", "m1", "m2", "m3", "top"], Second::Wires);
    change(&mut file);
    let choices = RcChoices {
        corner: "test".to_owned(),
        temp_c: 25.0,
        track_fill: 0.5,
        layers: ["m1", "m2", "m3"].map(|n| Some(n.to_owned())).to_vec(),
        nominal_resistance: Vec::new(),
    };
    let rc = RcModel::new("made-up", bytes(file), choices).unwrap();
    let all = unanswered(&libs, &rc).unwrap();
    assert!(all.iter().all(|u| u.count > 0));
    all.into_iter().map(|u| (u.what, u.reason)).collect()
}

/// Breaks when a part of the file that is missing is not found, or is told for another layer or via.
#[test]
fn a_hole_of_a_file_is_found_without_a_design() {
    // The made-up file knows nothing of metal ahead of an end, and all else.
    let whole = open(|_| ());
    let ahead = |layer: &str| format!("layer {layer}: metal ahead of an end of a wire");
    let of_whole: Vec<&str> = whole.iter().map(|w| w.0.as_str()).collect();
    assert_eq!(of_whole, ["m1", "m2", "m3"].map(ahead));
    // The new holes without the patterns that `part` says.
    let without = |part: fn(&Record) -> bool| {
        let all = open(|c| {
            let patterns = &mut c.capacitance[0].1.patterns;
            let before = patterns.len();
            patterns.retain(|p| !part(p));
            assert!(patterns.len() < before);
        });
        let new = all.into_iter().filter(|w| !whole.contains(w));
        new.map(|w| w.0).collect::<Vec<_>>()
    };
    let cuts = without(|p| p.pattern.contains("with the cut"));
    let of_cuts = |pin: &str| format!("via via1_pad: the capacitance of its cuts {pin}");
    assert_eq!(
        cuts,
        ["without a pin", "on a pin", "under a pin"].map(of_cuts)
    );
    let ends = without(|p| p.per_box && p.pattern.starts_with("m2 "));
    assert!(ends.iter().all(|w| w.starts_with("layer m2: ")), "{ends:?}");
    for part in ["an end of a wire", "an end of a neighbour"] {
        assert!(ends.iter().any(|w| w.contains(part)), "{part}: {ends:?}");
    }
}
