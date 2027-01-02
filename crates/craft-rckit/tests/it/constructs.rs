//! The construct table against the inventory.

use craft_rckit::{CONSTRUCTS, INVENTORY, WRITES};
use serde_json::Value;

/// Breaks when a row of one list is missing in the other, or a written row is not a supported one.
#[test]
fn table_and_inventory_agree() {
    let listed: Vec<(&str, &str)> = INVENTORY
        .lines()
        .filter(|l| !l.starts_with('#'))
        .skip(1)
        .map(|l| {
            let mut f = l.split('\t');
            let name = f.next().unwrap();
            (f.next().unwrap(), name)
        })
        .collect();
    let table: Vec<(&str, &str)> = CONSTRUCTS.iter().map(|c| (c.context, c.name)).collect();
    assert_eq!(listed, table);
    let read: Vec<(&str, &str)> = CONSTRUCTS
        .iter()
        .filter(|c| c.support == craft_api::coverage::Support::Supported)
        .map(|c| (c.context, c.name))
        .collect();
    assert_eq!(read, WRITES);
}

/// What is below a key.
enum Below {
    /// An object of the context, or a list of them, or of lists.
    Objects(&'static str),
    /// A map by name of such objects.
    ByName(&'static str),
    /// A map whose keys are names or sizes of the file.
    Names,
}

fn below(context: &str, key: &str) -> Option<Below> {
    use Below::{ByName, Names, Objects};
    Some(match (context, key) {
        ("file", "sources") => ByName("source"),
        ("file", "layers") => ByName("layer"),
        ("file", "vias") => ByName("via kind"),
        ("file", "geometry") => ByName("geometry set"),
        ("file", "resistance") => ByName("resistance set"),
        ("file", "capacitance") => ByName("capacitance set"),
        ("file", "corners") => ByName("corner"),
        ("file", "left_out") => Objects("left out"),
        (_, "from") => Objects("origin"),
        ("layer", "stands_for") => Objects("stand-in"),
        ("geometry set", "dielectrics") => Objects("dielectric"),
        ("geometry set", "metals") => ByName("metal"),
        ("geometry set", "vias") => ByName("via in silicon"),
        ("via in silicon", "bias") => Objects("bias of a cut"),
        ("metal", "linings") => Objects("lining"),
        ("metal", "damage") => Objects("damage"),
        ("metal", "thickness_change") => Objects("polynomial"),
        ("metal", "line_ends") => Objects("line ends"),
        ("metal" | "wire resistance", "bias")
        | ("metal", "mask_factor")
        | ("line ends", "by_masks" | "cut_apart") => Objects("by masks"),
        ("polynomial", "ranges") => Objects("range"),
        ("polynomial", "window") => Objects("window"),
        ("metal", "bottom_move")
        | ("damage", "side")
        | ("bias of a cut", "shorter" | "longer")
        | ("by masks", "table")
        | ("wire resistance", "square" | "resistivity")
        | ("cut", "ohm")
        | ("capacitor", "per_area" | "per_edge") => Objects("table"),
        ("table", "axes") => Objects("axis"),
        ("resistance set", "wires") => ByName("wire resistance"),
        ("resistance set", "vias") => ByName("via resistance"),
        ("via resistance", "cuts") => Objects("cut"),
        ("capacitance set", "capacitors") => ByName("capacitor"),
        ("capacitance set", "checked") => Objects("check"),
        ("capacitance set", "patterns") => Objects("record"),
        ("record", "shapes") => Objects("shape"),
        ("record", "box") => Objects("box"),
        ("box", "sides") => Objects("sides of a box"),
        ("record", "axes") => Objects("axis of a record"),
        ("record", "drawn") => Objects("drawn"),
        ("record", "missing") => Objects("missing point"),
        ("shape", "repeat") => Objects("repeat"),
        ("layer" | "via kind", "aliases")
        | ("record", "fixed" | "charge" | "potential")
        | ("shape", "x" | "y" | "z" | "times" | "damage")
        | ("box", "x" | "y" | "z")
        | ("repeat", "step") => Names,
        _ => return None,
    })
}

/// Whether there is an object in the value.
fn has_object(value: &Value) -> bool {
    match value {
        Value::Object(_) => true,
        Value::Array(all) => all.iter().any(has_object),
        _ => false,
    }
}

/// Adds the keys of an object, or of the objects of a list, that the table lacks in the context, and the objects
/// that are in none.
fn unlisted(context: &str, value: &Value, out: &mut Vec<String>) {
    if let Value::Array(all) = value {
        for v in all {
            unlisted(context, v, out);
        }
    }
    let Value::Object(object) = value else { return };
    for (key, v) in object {
        // The origin of an entry can be at each one.
        let found = CONSTRUCTS
            .iter()
            .any(|c| c.name == key && (c.context == context || c.context == "set"));
        if !found {
            out.push(format!("{context}: {key}"));
        }
        match below(context, key) {
            Some(Below::Objects(next)) => unlisted(next, v, out),
            Some(Below::ByName(next)) => {
                for entry in v.as_object().into_iter().flat_map(|o| o.values()) {
                    unlisted(next, entry, out);
                }
            }
            None if has_object(v) => out.push(format!("{context}: what is below {key}")),
            Some(Below::Names) | None => {}
        }
    }
}

/// Breaks when the made-up file of the format has a key that the table lacks in its object.
#[test]
fn every_key_of_the_made_up_file_is_listed() {
    let text = include_str!("../../../craft-rcmodel/tests/data/made-up.json");
    let mut file: Value = serde_json::from_str(text).unwrap();
    let lacks = |file: &Value| {
        let mut out = Vec::new();
        unlisted("file", file, &mut out);
        out
    };
    assert_eq!(lacks(&file), [] as [String; 0]);
    // The walk gets to the last object, and sees one that it does not know.
    file["capacitance"]["nominal"]["patterns"][0]["shapes"][0]["colour"] = 1.into();
    file["geometry"]["nominal"]["metals"]["m3"]["linings"][0]["colour"] = 1.into();
    file["geometry"]["nominal"]["metals"]["m3"]["thickness"] = serde_json::json!({"um": 1});
    assert_eq!(lacks(&file).len(), 3, "{:?}", lacks(&file));
}
