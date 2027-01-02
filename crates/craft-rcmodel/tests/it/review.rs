//! Files that are accepted or refused for what they say, and questions with sizes that mean nothing.

use craft_rcmodel::rule::{
    Ahead, Around, AroundCut, At, Covers, First, Lack, Pin, Prepared, Rule, Scratch, Second, Shape,
    Side, Stop, Third, Wire,
};
use craft_rcmodel::{Code, Kit, Limits, RCM0106, RCM0107, RCM0108, RCM0109, RCM0201};
use serde_json::{Value, json};

const MADE_UP: &str = include_str!("../data/made-up.json");

fn file() -> Value {
    serde_json::from_str(MADE_UP).unwrap()
}

fn read(v: &Value) -> Result<Kit, Vec<craft_rcmodel::Fault>> {
    Kit::read(v.to_string().as_bytes(), &Limits::default())
}

fn patterns(v: &mut Value) -> &mut Vec<Value> {
    let all = &mut v["capacitance"]["nominal"]["patterns"];
    all.as_array_mut().unwrap()
}

/// The first record whose name has all of these in it.
fn named<'a>(v: &'a mut Value, parts: &[&str]) -> &'a mut Value {
    let fits = |r: &&mut Value| {
        let name = r["pattern"].as_str().unwrap();
        parts.iter().all(|p| name.contains(p))
    };
    patterns(v).iter_mut().find(fits).unwrap()
}

#[track_caller]
fn refused(v: &Value, code: Code, part: &str) {
    let faults = read(v).unwrap_err();
    let fits = |f: &craft_rcmodel::Fault| f.code == code && f.to_string().contains(part);
    assert!(faults.iter().any(fits), "{faults:#?}");
}

/// Wires that lie on each other when they are repeated leave no gap, which the reaches divide by.
#[test]
fn a_repeated_shape_that_touches_the_next_one_is_not_used() {
    let mut v = file();
    let record = named(&mut v, &["crossed by m3", "m2 behind"]);
    let shapes = record["shapes"].as_array_mut().unwrap();
    let wire = shapes.iter_mut().find(|s| s["repeat"].is_object()).unwrap();
    wire["repeat"]["step"] = json!({"um": 0.05});
    let kit = read(&v).unwrap();
    let [note] = kit.notes() else {
        panic!("{:#?}", kit.notes())
    };
    assert_eq!(note.code, RCM0201);
    assert!(note.text.contains("touches the next one"), "{note}");
    Rule::new(&kit, Some("typical")).unwrap();
}

/// A row of wires that are far too close has no share, and no sum goes from one of them to the next for ever.
#[test]
fn a_row_without_steps_has_no_share() {
    let mut v = file();
    let kit = read(&v).unwrap();
    let share = |kit: &Kit| {
        let rule = Rule::new(kit, Some("typical")).unwrap();
        let wire = Wire {
            mask: Some(1),
            ..plain(&rule, "m3")
        };
        let mut p = Prepared::default();
        rule.prepare(&wire, &mut p).unwrap();
        let found = rule.second_reach(&p, Side::Below);
        found.map(|_| ()).map_err(|e| e.kind.word())
    };
    assert_eq!(share(&kit), Ok(()));
    for r in patterns(&mut v) {
        if !r["pattern"].as_str().unwrap().contains("wires of m1 along") {
            continue;
        }
        let axes = r["axes"].as_array_mut().unwrap();
        let places = axes.iter_mut().find(|a| a["sets"] == json!(["shift"]));
        let places = places.unwrap()["points"].as_array_mut().unwrap();
        // 4e-6 from one to the next, and the places in even steps up to half of that.
        let last = f64::from(u32::try_from(places.len() - 1).unwrap());
        for (i, x) in places.iter_mut().enumerate() {
            *x = json!([2e-6 * f64::from(u32::try_from(i).unwrap()) / last]);
        }
        for s in r["shapes"].as_array_mut().unwrap() {
            if s["group"] == "row" {
                s["x"] = json!([{"shift": 1, "um": -5e-7}, {"shift": 1, "um": 5e-7}]);
                s["repeat"]["step"] = json!({"um": 4e-6});
            }
        }
    }
    let kit = read(&v).unwrap();
    assert_eq!(kit.notes(), []);
    assert_eq!(share(&kit), Err("absent"));
}

/// No resistance is 0 or less in a file.
#[test]
fn a_resistance_is_above_0() {
    let mut v = file();
    v["resistance"]["nominal"]["wires"]["m2"]["square"] = json!(-3);
    refused(&v, RCM0106, "not above 0");
}

#[test]
fn a_cut_has_a_resistance_above_0() {
    let mut v = file();
    let vias = v["resistance"]["nominal"]["vias"].as_object_mut().unwrap();
    let with = |v: &&mut Value| v["cuts"].is_array();
    let via = vias.values_mut().find(with).unwrap();
    via["cuts"][0]["ohm"] = json!(0);
    refused(&v, RCM0106, "not above 0");
}

/// A capacitor has a capacitance, and its edge takes none away.
#[test]
fn a_capacitor_has_no_less_than_nothing() {
    let with = |key: &str, x: f64| {
        let mut v = file();
        v["capacitance"]["nominal"]["capacitors"]["mim"][key] = json!(x);
        v
    };
    refused(&with("per_edge", -0.1), RCM0106, "per_edge");
    refused(&with("per_area", 0.0), RCM0106, "not above 0");
}

/// A metal that is gone at a density, or a density that is no number, has no resistance.
#[test]
fn metal_has_a_thickness() {
    let mut v = file();
    let metals = &mut v["geometry"]["nominal"]["metals"];
    let change = json!({"sizes": "drawn", "density": "drawn", "ranges": [{"up_to": null, "terms": [[-2, 1, 0]]}]});
    metals["m2"]["thickness_change"] = change;
    let kit = read(&v).unwrap();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let wire = plain(&rule, "m2");
    let ask = |density: f64| rule.ohm_per_um(&wire, 25.0, Some(density));
    assert!(ask(0.25).unwrap().0 > 0.0);
    for density in [1.0, f64::NAN] {
        let found = ask(density).map_err(|e| e.kind.word());
        assert_eq!(found.map(|f| f.0), Err("size"), "{density}");
    }
}

/// Coefficients that leave nothing at a temperature give no resistance.
#[test]
fn heat_leaves_something() {
    let kit = read(&file()).unwrap();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let wire = Wire {
        mask: Some(1),
        ..plain(&rule, "m3")
    };
    assert!(rule.ohm_per_um(&wire, 85.0, None).is_ok());
    let found = rule.ohm_per_um(&wire, -1000.0, None);
    let found = found.map_err(|e| e.kind.word());
    assert_eq!(found.map(|f| f.0), Err("range"));
}

/// A wire of a layer alone.
fn plain(rule: &Rule, layer: &str) -> Wire {
    Wire {
        layer: rule.layer(layer).unwrap(),
        width: 0.2,
        mask: None,
        sides: [None; 2],
    }
}

/// The first of two patterns for one cut counts, whatever is beside it, and the other one is told.
#[test]
fn one_cut_has_one_pattern() {
    let mut v = file();
    let plain = Rule::new(&read(&v).unwrap(), Some("typical")).unwrap();
    let via = plain.via(plain.layer("m3"), plain.layer("m4").unwrap(), [0.06, 0.08]);
    let close = AroundCut {
        gaps: [[0.1; 2]; 2],
        ..AroundCut::NOTHING
    };
    let want = plain.cut(via.unwrap(), [0.06, 0.08], &close).unwrap().0;
    // The same cut between wires with crossing ones further apart, with another charge.
    let mut more = Vec::new();
    for name in ["ends of m3 and m4 with v3", "ends of m3 and m4 without v3"] {
        let all = patterns(&mut v);
        let mut r = all.iter().find(|r| r["pattern"] == name).unwrap().clone();
        r["pattern"] = json!(format!("{name}, again"));
        for s in r["shapes"].as_array_mut().unwrap() {
            if s["repeat"].is_object() {
                s["repeat"]["step"]["um"] = json!(0.3);
            }
        }
        if name.contains("with v3") {
            let charge = r["charge"].as_object_mut().unwrap();
            for c in charge.values_mut() {
                c[0] = json!(c[0].as_f64().unwrap() * 2.0);
            }
        }
        more.push(r);
    }
    for first in [false, true] {
        let mut v = v.clone();
        let all = patterns(&mut v);
        if first {
            all.splice(0..0, more.clone());
        } else {
            all.extend(more.clone());
        }
        let rule = Rule::new(&read(&v).unwrap(), Some("typical")).unwrap();
        let via = rule.via(rule.layer("m3"), rule.layer("m4").unwrap(), [0.06, 0.08]);
        let got = rule.cut(via.unwrap(), [0.06, 0.08], &close).unwrap().0;
        assert_eq!((got - want).abs() < 1e-12, !first, "{got} {want}");
        let told = rule
            .unused()
            .iter()
            .filter(|n| n.contains("with v3"))
            .count();
        assert_eq!(told, 1, "{:?}", rule.unused());
    }
}

/// Two records with the same shapes: the fault has the set that they are in, and both of them.
#[test]
fn two_of_the_same_are_both_named() {
    let mut v = file();
    let all = patterns(&mut v);
    let mut again = all[0].clone();
    let first = again["pattern"].as_str().unwrap().to_owned();
    again["pattern"] = json!("once more");
    all.push(again);
    let kit = read(&v).unwrap();
    for corner in ["typical", "low"] {
        let fault = Rule::new(&kit, Some(corner)).unwrap_err();
        assert_eq!(fault.code, RCM0108);
        assert_eq!(fault.place, "capacitance.nominal.patterns.once more");
        assert!(fault.text.contains(&format!("`{first}`")), "{fault}");
    }
}

/// A layer without masks has no pair of them.
#[test]
fn a_mask_needs_a_layer_with_masks() {
    let mut v = file();
    let table = json!([[{"pairs": [[1, 2]], "table": 0.01}]]);
    assert!(v["layers"]["m2"]["masks"].is_null() || v["layers"]["m2"]["masks"] == json!([]));
    v["geometry"]["nominal"]["metals"]["m2"]["bias"] = table;
    refused(&v, RCM0107, "does not have one of these masks");
}

/// The made-up file with one more layer, which has no metal anywhere. It is right as long as no shape is on that layer.
fn with_bare() -> Value {
    let mut v = file();
    v["layers"]["bare"] = v["layers"]["m2"].clone();
    // The metal of most shapes in the set `low` is in the geometry that its own one is like.
    assert!(v["geometry"]["low"]["metals"]["m2"].is_null());
    let low = v["capacitance"]["low"]["patterns"].as_array().unwrap();
    let on = |s: &Value| s["layer"] == "m2";
    assert!(
        low.iter()
            .any(|r| r["shapes"].as_array().unwrap().iter().any(on))
    );
    read(&v).unwrap();
    v
}

/// A shape of a layer without metal has no height. Each set answers for the records that it states.
#[test]
fn a_shape_needs_the_metal_of_its_layer() {
    for set in ["nominal", "low"] {
        let mut v = with_bare();
        let all = v["capacitance"][set]["patterns"].as_array_mut().unwrap();
        let mut shapes = all
            .iter_mut()
            .flat_map(|r| r["shapes"].as_array_mut().unwrap());
        let shape = shapes.find(|s| s["layer"] == "m2").unwrap();
        shape["layer"] = json!("bare");
        let faults = read(&v).unwrap_err();
        let [fault] = &faults[..] else {
            panic!("{faults:#?}")
        };
        assert_eq!(fault.code, RCM0107);
        assert!(
            fault
                .place
                .starts_with(&format!("capacitance.{set}.patterns.")),
            "{fault}"
        );
        assert!(fault.text.contains("no metal of `bare`"), "{fault}");
    }
}

/// A far pattern of a cut with neighbours as near as in the close one on a layer, or nearer, gives no line between the two: a
/// number that is none, or a weight on the wrong side.
#[test]
fn far_neighbours_of_a_cut_are_further_away() {
    // The neighbours of the upper metal, which are 0.1 away in the close pattern and 0.4 in the far one.
    let moved = |gap: f64| {
        let mut v = file();
        for name in ["with", "without"] {
            let name = format!("ends of m3 and m4 {name} v3, far from others");
            let all = patterns(&mut v);
            let r = all.iter_mut().find(|r| r["pattern"] == name.as_str());
            for s in r.unwrap()["shapes"].as_array_mut().unwrap() {
                if s["group"] != "side" || s["layer"] != "m4" {
                    continue;
                }
                let low = s["y"][0]["um"].as_f64().unwrap();
                let [near, far] = [0.05 + gap, 0.15 + gap];
                s["y"] = if low > 0.0 {
                    json!([{"um": near}, {"um": far}])
                } else {
                    json!([{"um": -far}, {"um": -near}])
                };
            }
        }
        Rule::new(&read(&v).unwrap(), Some("typical"))
    };
    for gap in [0.4, 0.11] {
        let rule = moved(gap).unwrap();
        let via = rule.via(rule.layer("m3"), rule.layer("m4").unwrap(), [0.06, 0.08]);
        let (adds, _) = rule
            .cut(via.unwrap(), [0.06, 0.08], &AroundCut::NOTHING)
            .unwrap();
        assert!(adds.is_finite());
    }
    for gap in [0.1, 0.05] {
        let fault = moved(gap).unwrap_err();
        assert_eq!(fault.code, RCM0109, "{fault}");
        for name in ["with v3`", "with v3, far from others`"] {
            assert!(fault.text.contains(name), "{fault}");
        }
    }
    // With close neighbours only, whose gaps differ a little by the width of the pin, nothing is wrong and nothing is known.
    let mut v = file();
    patterns(&mut v).retain(|r| !r["pattern"].as_str().unwrap().ends_with("far from others"));
    let name = "ends of m3 and m4 with v3, a pin below 0.25 wide that ends";
    let all = patterns(&mut v);
    let wide = all.iter_mut().find(|r| r["pattern"] == name).unwrap();
    for s in wide["shapes"].as_array_mut().unwrap() {
        if s["group"] == "side" && s["layer"] == "m3" {
            for x in s["x"].as_array_mut().unwrap() {
                x["um"] = json!(x["um"].as_f64().unwrap() * 1.01);
            }
        }
    }
    let rule = Rule::new(&read(&v).unwrap(), Some("typical")).unwrap();
    let via = rule.via(rule.layer("m3"), rule.layer("m4").unwrap(), [0.06, 0.08]);
    let around = AroundCut {
        pin: Some(Pin {
            above: false,
            covers: 1.0,
            frame: 0.5,
            width: 0.2,
            past: [0.05; 2],
        }),
        ..AroundCut::NOTHING
    };
    let lack = rule.cut(via.unwrap(), [0.06, 0.08], &around).unwrap_err();
    assert_eq!(lack.kind.word(), "absent", "{lack}");
}

/// A cut fills the height between two metals.
#[test]
fn a_cut_needs_the_metal_of_both_layers() {
    for side in ["lower", "upper"] {
        let mut v = with_bare();
        v["vias"]["v3"][side] = json!("bare");
        refused(&v, RCM0107, "no metal of `bare`");
    }
}

/// Patterns that are taken over are for the metals that they were solved for. A corner with fewer has no capacitance, and
/// the file is right.
#[test]
fn a_corner_without_a_metal_has_no_capacitance() {
    let mut v = file();
    let mut less = v["geometry"]["nominal"].clone();
    less["metals"]
        .as_object_mut()
        .unwrap()
        .remove("m5")
        .unwrap();
    v["geometry"]["less"] = less;
    let mut taken = v["capacitance"]["low"].clone();
    (taken["geometry"], taken["patterns"]) = (json!("less"), json!([]));
    v["capacitance"]["less"] = taken;
    let corner = |capacitance: &str| json!({"geometry": "less", "resistance": "nominal", "capacitance": capacitance});
    v["corners"]["other"] = corner("nominal");
    v["corners"]["taken"] = corner("less");
    let kit = read(&v).unwrap();
    for (name, has) in [("typical", true), ("other", false), ("taken", false)] {
        let rule = Rule::new(&kit, Some(name)).unwrap();
        let wire = Wire {
            mask: Some(1),
            ..plain(&rule, "m3")
        };
        let found = rule.prepare(&wire, &mut Prepared::default());
        assert_eq!(found.is_ok(), has, "{name}: {found:?}");
    }
}

/// Sizes that are not above 0, or no number.
const NONE: [[f64; 2]; 3] = [[0.0, 0.0], [-0.1, 0.1], [f64::NAN, 0.1]];

#[track_caller]
fn has_no_size(found: Result<f64, Lack>) {
    assert_eq!(found.map_err(|e| e.kind.word()), Err("size"));
}

#[test]
fn a_cut_has_a_size() {
    let kit = read(&file()).unwrap();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let via = rule.via(rule.layer("m3"), rule.layer("m4").unwrap(), [0.1, 0.1]);
    for size in NONE {
        has_no_size(
            rule.cut(via.unwrap(), size, &AroundCut::NOTHING)
                .map(|c| c.0),
        );
    }
}

/// A resistance for each area would be infinite or below 0.
#[test]
fn a_via_has_a_size() {
    let mut v = file();
    let vias = v["resistance"]["nominal"]["vias"].as_object_mut().unwrap();
    vias.insert("v3".to_owned(), json!({"per_area": 0.05}));
    // Of any size.
    v["vias"]["v3"]["sizes"] = Value::Null;
    let kit = read(&v).unwrap();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let via = rule.via(rule.layer("m3"), rule.layer("m4").unwrap(), [0.1, 0.1]);
    for size in NONE {
        has_no_size(rule.via_ohm(via.unwrap(), size, &Covers::default(), 25.0));
    }
}

#[test]
fn a_capacitor_has_a_size() {
    let mut v = file();
    // Without limits of its own.
    v["capacitance"]["nominal"]["capacitors"]["mim"]["size"] = json!([null, null]);
    let kit = read(&v).unwrap();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    for size in NONE {
        has_no_size(rule.capacitor("mim", size));
    }
}

#[test]
fn a_stop_has_sizes() {
    let kit = read(&file()).unwrap();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let ask = |width: f64, run: f64, gap: f64| {
        let ahead = Ahead {
            gap,
            width: 0.1,
            mask: Some(1),
        };
        let stop = Stop {
            at: At::End,
            width,
            run,
            ahead: Some(ahead),
            metal: &[],
            stops: [false; 2],
        };
        rule.longer(layer, Some(1), &stop)
    };
    assert!(ask(0.1, 2.0, 0.2).is_ok());
    for (width, run, gap) in [
        (f64::NAN, 2.0, 0.2),
        (0.1, f64::NAN, 0.2),
        (0.1, 2.0, f64::NAN),
    ] {
        has_no_size(ask(width, run, gap));
    }
}

/// Breaks when a kind of metal ahead that was solved up to a shorter distance than the others is used. The charge of one kind
/// is taken over that of another, and would grow without limit where the shorter one ends.
#[test]
fn metal_ahead_has_one_last_distance() {
    let ask = |v: &Value, metal: &[Shape]| {
        let kit = read(v).unwrap();
        let rule = Rule::new(&kit, Some("typical")).unwrap();
        let wire = Wire {
            mask: Some(1),
            ..plain(&rule, "m3")
        };
        let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut p).unwrap();
        let around = Around {
            first: [First::Nothing; 2],
            second: [Second::Share(1.0); 2],
            third: [Third::NoLayer; 2],
        };
        rule.per_um(&mut p, &around, 2.0, &mut scratch).unwrap();
        let stop = Stop {
            at: At::End,
            width: 0.1,
            run: 2.0,
            ahead: None,
            metal,
            stops: [false; 2],
        };
        let found = rule.end(&mut p, wire.mask, &stop, &mut scratch);
        found.map(|_| ()).map_err(|e| e.kind.word())
    };
    let pad = [Shape {
        across: [-0.05, 0.05],
        along: [2.15, 2.4],
        mask: Some(2),
    }];
    assert_eq!(ask(&file(), &pad), Ok(()));
    for name in [
        ["alone, its end", "a pad ahead"],
        ["two beside", "a pad ahead"],
        ["alone, its end", "a wire ahead"],
        ["two beside", "a wire ahead"],
        ["alone, its end", "a wire across"],
        ["two beside", "a wire across"],
    ] {
        let mut v = file();
        let record = named(&mut v, &name);
        let points = record["axes"][0]["points"].as_array_mut().unwrap();
        assert_eq!(points.len(), 3);
        points.pop();
        for charges in record["charge"].as_object_mut().unwrap().values_mut() {
            charges.as_array_mut().unwrap().pop();
        }
        assert_eq!(ask(&v, &pad), Err("absent"), "{name:?}");
        assert_eq!(ask(&v, &[]), Ok(()), "{name:?}");
    }
}

/// Without patterns of crossing wires a side with metal has a lack, also when none of the metal is needed, and also with an
/// empty list. Without metal there is none.
#[test]
fn metal_has_patterns_of_crossing_wires() {
    let mut v = file();
    patterns(&mut v).retain(|r| !r["pattern"].as_str().unwrap().contains("crossed by m4"));
    let kit = read(&v).unwrap();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let wire = Wire {
        mask: Some(1),
        ..plain(&rule, "m3")
    };
    let far = [Shape {
        across: [40.0, 41.0],
        along: [0.0, 1.0],
        mask: Some(1),
    }];
    let ask = |above: First<'_>| {
        let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut p).unwrap();
        let around = Around {
            first: [First::Nothing, above],
            second: [Second::Share(1.0); 2],
            third: [Third::NoLayer; 2],
        };
        rule.per_um(&mut p, &around, 1.0, &mut scratch)
    };
    for metal in [&far[..], &[]] {
        let why = ask(First::Metal(metal)).unwrap_err().why;
        assert_eq!(why, "no patterns with crossing wires");
    }
    assert!(ask(First::Nothing).is_ok());
}
