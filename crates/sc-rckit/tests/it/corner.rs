//! A file as this tool reads it.

use sc_rckit::expected::planes;
use sc_rckit::metals::metals;
use sc_rckit::testing::{
    ABOVE, BELOW, CUT, CUT_ALONE, CUTS, END, END_REACH, FAR_REACH, GROUND, LEAST, REACH, SIDE,
    Second, bytes, content, corner, ready,
};
use sc_rckit::{CODES, Corner};
use sc_rcmodel::content::{Content, Range, Sizes, Term, ThicknessChange};
use sc_rcmodel::rule::{
    Around, AroundCut, At, Beside, First, LayerId, NeighbourEnd, Prepared, Rect, Scratch, Side,
    Stop, Wire,
};

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9 * b.abs().max(1.0), "{a} {b}");
}

#[allow(
    clippy::unwrap_used,
    reason = "the tests name layers of their own file"
)]
fn layer_of(c: &Corner, name: &str) -> LayerId {
    c.rule().layer(name).unwrap()
}

/// A wire of a layer with the gaps to its neighbours.
fn wire(c: &Corner, layer: &str, width: f64, gaps: [Option<f64>; 2]) -> Wire {
    Wire {
        layer: layer_of(c, layer),
        width,
        mask: None,
        sides: gaps.map(|g| {
            g.map(|spacing| Beside {
                spacing,
                width,
                mask: None,
            })
        }),
    }
}

/// Breaks when the made-up file does not have the answers of its formulas, which the tests of the other
/// crates work with.
#[test]
fn the_made_up_file_answers_by_its_formulas() {
    let names = ["a", "b", "c", "d", "e"];
    let c = ready(content(&names, Second::Wires));
    let rule = c.rule();
    let (mut p, mut s) = (Prepared::default(), Scratch::default());
    for (i, name) in names.iter().enumerate() {
        let w = wire(&c, name, 0.3, [Some(0.25), None]);
        rule.prepare(&w, &mut p).unwrap();
        let next = rule.next(w.layer);
        let cross = |k: usize| {
            next[k].map_or(First::Nothing, |layer| First::Wires {
                width: 0.2,
                spacing: 0.6,
                masks: [None; 2],
                layer,
            })
        };
        let around = planes(rule, w.layer, [cross(0), cross(1)]);
        let got = rule.per_um(&mut p, &around, 1.0, &mut s).unwrap();
        close(got.beside[0], SIDE / 0.25);
        close(got.beside[1], 0.0);
        let part = (0.2 + REACH) / 0.8;
        let down = match i {
            0 => [GROUND, 0.0],
            1 => [part * BELOW[0], (1.0 - part) * GROUND],
            _ => [part * BELOW[0], (1.0 - part) * BELOW[1]],
        };
        let up = match names.len() - i {
            1 => [0.0, 0.0],
            2 => [part * ABOVE[0], 0.0],
            _ => [part * ABOVE[0], (1.0 - part) * ABOVE[1]],
        };
        for (got, want) in got.planes.iter().zip([down, up]) {
            close(got[0], want[0]);
            close(got[1], want[1]);
        }
        let stop = Stop {
            at: At::End,
            width: 0.3,
            run: 9.0,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        let end = rule.end(&mut p, None, &stop, &mut s).unwrap();
        close(end.total(), END);
        let beside = NeighbourEnd {
            side: 0,
            first: [cross(0), cross(1)],
            wire: [-5.0, 5.0],
            half: None,
        };
        let found = rule.neighbour_reach(&mut p, &beside, &mut s);
        close(found.unwrap(), END_REACH);
        close(rule.furthest_neighbour(w.layer).unwrap(), END_REACH);
    }
    // A wide wire of the second layer over the middle: all of a plate, the rest to the third layer.
    let w = wire(&c, "a", LEAST, [None; 2]);
    rule.prepare(&w, &mut p).unwrap();
    let wide = [Rect {
        across: [-90.0, 90.0],
        along: [-90.0, 90.0],
    }];
    let over = [Rect {
        across: [-90.0, 90.0],
        along: [2.0, 3.0],
    }];
    for (metal, share) in [(&wide, 1.0), (&over, (1.0 + FAR_REACH) / 10.0)] {
        let around = Around {
            second: [
                sc_rcmodel::rule::Second::NoLayer,
                sc_rcmodel::rule::Second::Metal(metal),
            ],
            ..planes(rule, w.layer, [First::Nothing; 2])
        };
        let got = rule.per_um(&mut p, &around, 10.0, &mut s).unwrap();
        close(got.planes[1][1], share * ABOVE[1]);
        close(got.planes[1][2], (1.0 - share) * ABOVE[2]);
        close(s.parts[1][0], share);
    }
}

/// Breaks when the cuts of a via have the capacitance of their pads, one of another size has any, or what is around them
/// does not count.
#[test]
fn the_cuts_of_a_via_have_their_walls() {
    let c = corner(&["a", "b"]);
    let [a, b] = ["a", "b"].map(|n| layer_of(&c, n));
    for size in CUTS.into_iter().chain([[0.2, 0.1]]) {
        let via = c.rule().via(Some(a), b, size).unwrap();
        let value = |around: &AroundCut| c.rule().cut(via, size, around).unwrap().0;
        let close_by = AroundCut {
            gaps: [[LEAST; 2]; 2],
            ..AroundCut::NOTHING
        };
        close(value(&AroundCut::NOTHING), CUT_ALONE);
        close(value(&close_by), CUT);
    }
    let via = c.rule().via(Some(a), b, [0.3, 0.3]).unwrap();
    let none = c.rule().cut(via, [0.3, 0.3], &AroundCut::NOTHING);
    assert!(none.is_err());
}

/// Breaks when a file that knows the second layers as planes only has a number for the wires there.
#[test]
fn plates_know_no_wires() {
    let c = corner(&["a", "b", "c"]);
    let lone = wire(&c, "a", LEAST, [None; 2]);
    let mut p = Prepared::default();
    c.rule().prepare(&lone, &mut p).unwrap();
    assert!(c.rule().second_reach(&p, Side::Above).is_err());
    let c = ready(content(&["a", "b", "c"], Second::Wires));
    c.rule().prepare(&lone, &mut p).unwrap();
    assert!(c.rule().second_reach(&p, Side::Above).is_ok());
}

/// Breaks when a fault has another code or loses its place, or when a corner is made up.
#[test]
fn what_is_wrong_is_said() {
    let good = bytes(content(&["a", "b"], Second::Plates));
    let text = String::from_utf8(good.clone()).unwrap();
    let error = |bytes: &[u8], corner: &str, nominal: &[&str]| {
        let nominal: Vec<String> = nominal.iter().map(|n| (*n).to_owned()).collect();
        let d = Corner::read("k.json", bytes, corner, &nominal).unwrap_err();
        assert!(CODES.iter().any(|c| c.code == *d.code()), "{d:?}");
        (d.code().as_str().to_owned(), d.message.clone())
    };
    let (code, message) = error(&good, "fast", &[]);
    assert_eq!(code, "RCM0301");
    assert_eq!(
        message,
        "`k.json` has no corner `fast`; its corners are test"
    );
    let (code, message) = error(b"{", "test", &[]);
    assert_eq!(code, "RCM0101", "{message}");
    let more = text.replacen("\"name\"", "\"names\"", 1);
    let (code, message) = error(more.as_bytes(), "test", &[]);
    assert!(matches!(&*code, "RCM0104" | "RCM0105"), "{code}");
    assert!(message.contains("name"), "{message}");
    let scaled = text.replacen("\"drawn_scale\": 1", "\"drawn_scale\": 0.9", 1);
    let (code, message) = error(scaled.as_bytes(), "test", &[]);
    assert_eq!(code, "RCM0304", "{message}");
    for (names, why) in [(["a", "a"], "twice"), (["a", "x"], "coefficients")] {
        let mut c = content(&["a", "b"], Second::Plates);
        for w in &mut c.resistance[0].1.wires {
            w.1.coefficients = None;
        }
        let (code, message) = error(&bytes(c), "test", &names);
        assert_eq!(code, "RCM0302");
        assert!(message.contains(why), "{message}");
    }
}

/// Breaks when a layer without coefficients has a resistance at another temperature without being asked, or
/// has it without a word.
#[test]
fn a_nominal_resistance_is_asked_for_and_said() {
    let mut made = content(&["a", "b"], Second::Plates);
    made.resistance[0].1.wires[0].1.coefficients = None;
    made.resistance[0].1.vias[0].1.coefficients = None;
    let made = bytes(made);
    let plain = Corner::read("k", &made, "test", &[]).unwrap();
    let w = wire(&plain, "a", LEAST, [None; 2]);
    let layers = ["a", "b"].map(|n| plain.rule().layer(n).unwrap());
    let pads = [[[-0.1, 0.1]; 2]; 2];
    for e in [
        plain.kohm_per_um(&w, 85.0),
        plain.via_kohm(layers, [0.1; 2], pads, 85.0),
    ] {
        assert!(e.unwrap_err().contains("`nominal_resistance`"));
    }
    assert!(plain.nominal_note(85.0).is_none());
    let names = ["a".to_owned(), "a_b".to_owned()];
    let taken = Corner::read("k", &made, "test", &names).unwrap();
    close(
        taken.kohm_per_um(&w, 85.0).unwrap(),
        plain.kohm_per_um(&w, 25.0).unwrap(),
    );
    close(
        taken.via_kohm(layers, [0.1; 2], pads, 85.0).unwrap(),
        10.0 / 0.01 / 1000.0,
    );
    let note = taken.nominal_note(85.0).unwrap();
    assert_eq!(note.code().as_str(), "RCM0303");
    assert!(
        note.message.contains("resistance of a, a_b at 25 degrees"),
        "{}",
        note.message
    );
    assert!(taken.nominal_note(25.0).is_none());
}

/// Breaks when a thickness that follows the density is taken as the nominal one without a word, when a layer that the
/// design does not use or whose thickness is fixed is named, or when a corner does not look into the set of geometry that
/// its own one is like.
#[test]
fn a_thickness_that_follows_the_density_is_said() {
    let mut made = content(&["a", "b", "c"], Second::Plates);
    let change = ThicknessChange {
        ranges: vec![Range {
            up_to: None,
            terms: vec![Term {
                factor: 0.1,
                density: 1,
                width: 0,
            }],
        }],
        sizes: Sizes::Drawn,
        density: Sizes::Drawn,
        density_limits: None,
        limits: None,
        window: None,
    };
    let note = |made: &Content, names: &[&str]| {
        let corner = Corner::read("k", &bytes(made.clone()), "test", &[]).unwrap();
        let (used, _) = metals(corner.rule(), names).unwrap();
        corner.thickness_note(&used)
    };
    assert!(note(&made, &["a", "b", "c"]).is_none());
    for i in [0, 2] {
        made.geometry[0].1.metals[i].1.thickness_change = Some(change.clone());
    }
    let said = note(&made, &["a", "b", "c"]).unwrap();
    assert_eq!(said.code().as_str(), "RCM0305");
    for part in [
        "corner `test`",
        "thickness of a, c follows",
        "nominal thickness",
    ] {
        assert!(said.message.contains(part), "{part}: {}", said.message);
    }
    let said = note(&made, &["b", "c"]).unwrap();
    assert!(said.message.contains("of c follows"), "{}", said.message);
    assert!(note(&made, &["b"]).is_none());
    // A set that is like this one and has a fixed thickness for `a`.
    let like = made.geometry[0].0.clone();
    let mut own = made.geometry[0].1.clone();
    (own.like, own.dielectrics, own.above) = (Some(like), None, None);
    own.metals.truncate(1);
    own.metals[0].1.thickness_change = None;
    made.geometry.push(("own".to_owned(), own));
    made.corners[0].1.geometry = "own".to_owned();
    let said = note(&made, &["a", "b", "c"]).unwrap();
    assert!(said.message.contains("of c follows"), "{}", said.message);
}

/// Breaks when a record that is left out is not reported.
#[test]
fn a_record_that_is_not_used_is_reported() {
    let text = String::from_utf8(bytes(content(&["a", "b"], Second::Plates))).unwrap();
    let broken = text.replacen("\"per\": \"um\"", "\"pre\": \"um\"", 1);
    let c = Corner::read("k.json", broken.as_bytes(), "test", &[]).unwrap();
    let notes = c.notes("k.json");
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "RCM0201");
    assert!(
        notes[0].message.starts_with("`k.json`: "),
        "{}",
        notes[0].message
    );
}

/// Breaks when a file that says that it is not whole is taken without a word.
#[test]
fn a_file_that_is_not_whole_says_so() {
    let mut made = content(&["a", "b"], Second::Plates);
    made.incomplete = Some("no ends on `b`".to_owned());
    let c = Corner::read("k.json", &bytes(made), "test", &[]).unwrap();
    let notes = c.notes("k.json");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].code().as_str(), "RCM0203");
    assert_eq!(notes[0].message, "`k.json`: incomplete: no ends on `b`");
}

/// What the text of `RCM0108` says. Breaks when a second record with the same shapes is taken, when another box
/// makes it another one, or when a set that is like another one cannot replace its records.
#[test]
fn two_records_of_one_set_are_an_error_and_a_set_replaces_those_it_is_like() {
    let mut file: serde_json::Value =
        serde_json::from_str(include_str!("../../../sc-rcmodel/tests/data/made-up.json")).unwrap();
    // Another scale is refused here (`RCM0304`).
    file["drawn_scale"] = 1.into();
    let read = |file: &serde_json::Value| {
        let bytes = serde_json::to_vec(file).unwrap();
        sc_rckit::Corner::read("made-up", &bytes, "low", &[]).map(|_| ())
    };
    read(&file).unwrap();
    let mut again = file["capacitance"]["nominal"]["patterns"][0].clone();
    let first = again["pattern"].as_str().unwrap().to_owned();
    again["pattern"] = "once more".into();
    let with = |set: &str, record: &serde_json::Value| {
        let mut file = file.clone();
        let all = file["capacitance"][set]["patterns"].as_array_mut().unwrap();
        all.push(record.clone());
        read(&file)
    };
    let mut wider = again.clone();
    for side in wider["box"]["x"].as_array_mut().unwrap() {
        side["um"] = (1.5 * side["um"].as_f64().unwrap()).into();
    }
    for record in [&again, &wider] {
        let e = with("nominal", record).unwrap_err();
        assert_eq!(e.code().as_str(), "RCM0108", "{}", e.message);
        for part in ["nominal", "once more", &first] {
            assert!(e.message.contains(part), "{part}: {}", e.message);
        }
    }
    with("low", &again).unwrap();
}
