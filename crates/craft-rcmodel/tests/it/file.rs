//! Reader, checks and writer.

use craft_rcmodel::{CODES, RCM0107, RCM0201, RCM0202, RCM0203};
use craft_rcmodel::{
    Code, Fault, Kit, Limits, RCM0101, RCM0102, RCM0103, RCM0104, RCM0105, RCM0106,
};

const MADE_UP: &str = include_str!("../data/made-up.json");

fn read(text: &str) -> Result<Kit, Vec<Fault>> {
    Kit::read(text.as_bytes(), &Limits::default())
}

/// The file with one text in it replaced, which has to be there.
fn with(from: &str, to: &str) -> String {
    assert!(MADE_UP.contains(from), "{from}");
    MADE_UP.replacen(from, to, 1)
}

/// Breaks with the first line that is not that of the file.
#[track_caller]
fn same(text: &str) {
    let lines = text.lines().zip(MADE_UP.lines());
    assert_eq!(lines.clone().find(|(a, b)| a != b), None);
    assert_eq!(text.len(), MADE_UP.len());
}

/// The writer gives the file byte for byte, and nothing in it is noted.
#[test]
fn the_made_up_file_comes_back() {
    let kit = read(MADE_UP).unwrap();
    assert_eq!(kit.notes(), []);
    same(&kit.write());
    let again = Kit::new(kit.content().clone()).unwrap();
    same(&again.write());
}

/// The layout is no matter of the reader, and the writer brings it back.
#[test]
fn another_layout_is_the_same_file() {
    let flat: String = MADE_UP.lines().map(str::trim).collect();
    same(&read(&flat).unwrap().write());
    let spread = MADE_UP.replace(
        "\": ", "\" :
	",
    );
    same(&read(&spread).unwrap().write());
}

/// A changed file, the code that it is refused with, the place, and a part of the text.
type Case = (String, Code, &'static str, &'static str);

fn of_the_head() -> Vec<Case> {
    vec![
        (MADE_UP[1..].to_owned(), RCM0101, "", "trailing characters"),
        (format!("{MADE_UP}1"), RCM0101, "", "trailing"),
        (
            with("\"name\"", "\"version\""),
            RCM0101,
            "",
            "`version` is there twice",
        ),
        (with("0.9,", "1e999,"), RCM0101, "", "out of range"),
        (
            with("\"version\": 1", "\"version\": 2"),
            RCM0103,
            "",
            "are others",
        ),
        (
            with("\"name\": \"made up\"", "\"names\": \"made up\""),
            RCM0104,
            "",
            "`names`",
        ),
        (
            with("\"name\": \"made up\",", ""),
            RCM0105,
            "",
            "`name` is missing",
        ),
        (
            with("\"drawn_scale\": 0.9", "\"drawn_scale\": 0"),
            RCM0106,
            "drawn_scale",
            "not above 0",
        ),
        (
            with("\"drawn_scale\": 0.9", "\"drawn_scale\": null"),
            RCM0106,
            "drawn_scale",
            "not a number",
        ),
    ]
}

fn of_the_parts() -> Vec<Case> {
    vec![
        (
            with("\"routing\"", "\"Routing\""),
            RCM0106,
            "layers.m1.role",
            "`routing`, `local`",
        ),
        (
            with("[0.1, null]", "[0.1]"),
            RCM0106,
            "layers.m1.width",
            "2 entries",
        ),
        (with("[1, 2]", "[1, 1]"), RCM0106, "layers.m3", "twice"),
        (
            with(
                "{\"axes\": [{\"name\": \"gap\", \"sizes\": \"drawn\", \"points\": [0.11, 0.13]}], \"values\": [0.007, 0.003], \"outside\": \"hold\"}",
                "0.005",
            ),
            RCM0106,
            "geometry.nominal.metals.m3.line_ends.cut_apart",
            "up to which one",
        ),
        (
            with(
                "{\"name\": \"gap\", \"sizes\": \"drawn\", \"points\": [0.11, 0.13]}",
                "{\"name\": \"width\", \"sizes\": \"drawn\", \"points\": [0.11, 0.13]}",
            ),
            RCM0106,
            "geometry.nominal.metals.m3.line_ends.cut_apart[0]",
            "the axes of the table",
        ),
        (
            with(
                "\"layer\": \"m2\", \"where\"",
                "\"layer\": \"m9\", \"where\"",
            ),
            RCM0107,
            "layers.m2v",
            "stands_for",
        ),
        (
            with("\"upper\": \"m3\"", "\"upper\": \"m9\""),
            RCM0107,
            "vias.v2",
            "`m9`",
        ),
        (
            with("\"top\": 3,", "\"top\": 2.5,"),
            RCM0106,
            "geometry.nominal.dielectrics",
            "leave a space",
        ),
        (
            with("\"points\": [0.1, 0.8]", "\"points\": [0.8, 0.1]"),
            RCM0106,
            "geometry.nominal.metals.m2.bottom_move.axes[0]",
            "increase",
        ),
        (
            with("\"points\": [0.1, 0.8]", "\"points\": [0.1, 0.2, 0.8]"),
            RCM0106,
            "geometry.nominal.metals.m2.bottom_move",
            "8 values are not 12",
        ),
        (
            with(
                "\"name\": \"width\", \"sizes\": \"drawn\", \"points\": [0.1, 0.8]",
                "\"name\": \"gap\", \"sizes\": \"drawn\", \"points\": [0.1, 0.8]",
            ),
            RCM0106,
            "geometry.nominal.metals.m2.bottom_move",
            "axes of the table",
        ),
        (
            with("\"like\": \"nominal\"", "\"like\": \"other\""),
            RCM0107,
            "geometry.factors",
            "`like`",
        ),
        (
            with("\"source\": \"none\"", "\"source\": \"some\""),
            RCM0107,
            "geometry.nominal",
            "`some`",
        ),
        (
            with("\"bias\": \"geometry\"", "\"bias\": \"none\""),
            RCM0106,
            "resistance.nominal.wires.m4.bias",
            "not a list",
        ),
        (
            with("\"resistance\": \"high\"", "\"resistance\": \"low\""),
            RCM0107,
            "corners.factors",
            "`low`",
        ),
    ]
}

/// Each change is refused with its code and its place.
#[test]
fn what_is_wrong_is_refused() {
    let cases = of_the_head().into_iter().chain(of_the_parts());
    for (text, code, place, part) in cases {
        let faults = read(&text).unwrap_err();
        let found = |f: &&Fault| f.code == code && f.place == place && f.text.contains(part);
        assert!(
            faults.iter().any(|f| found(&f)),
            "{code:?} {place} {part}: {faults:#?}"
        );
    }
}

/// A record that breaks the format is left out with a note, and the file is read.
#[test]
fn a_record_that_is_wrong_is_left_out() {
    let patterns = "\"patterns\": [\n";
    let at = MADE_UP.find(patterns).unwrap();
    let (head, records) = MADE_UP.split_at(at);
    let all = read(MADE_UP).unwrap().content().capacitance[0]
        .1
        .patterns
        .len();
    let cases = [
        ("\"use\": \"fit\"", "\"use\": \"fits\"", "`use` is not"),
        ("\"use\": \"fit\"", "\"use\": \"check\"", "`drawn`"),
        (
            "\"per\": \"um\"",
            "\"per\": \"um\", \"at\": 1",
            "`at` is not a key",
        ),
        ("\"per\": \"um\",", "", "`per` is missing"),
        (
            "\"group\": \"own\"",
            "\"group\": \"wire\"",
            "no shape is `own`",
        ),
        ("{\"w\": 0.5}", "{\"v\": 0.5}", "`v` has no value"),
        ("{\"w\": 0.5}", "{}", "no parameter"),
        (
            "\"points\": [[0.08]",
            "\"points\": [[0.3]",
            "do not increase",
        ),
        ("\"ground\": [0, 0", "\"ground\": [0", "values for"),
        ("\"ground\": [0, 0", "\"ground\": [null, 0", "`missing`"),
        ("\"ground\": [0, 0", "\"ground\": [-1, 0", "below 0"),
        ("\"ground\": [0, 0", "\"floor\": [0, 0", "each group"),
        (
            "\"reached\": 0.002",
            "\"reached\": [0.002, 0.002]",
            "`reached`",
        ),
        (
            "\"layer\": \"m3\"",
            "\"layer\": \"m3\", \"via\": \"v3\"",
            "a shape has",
        ),
    ];
    for (from, to, part) in cases {
        assert!(records.contains(from), "{from}");
        let text = format!("{head}{}", records.replacen(from, to, 1));
        let kit = read(&text).unwrap();
        let [note] = kit.notes() else {
            panic!("{part}: {:#?}", kit.notes())
        };
        assert_eq!(note.code, RCM0201);
        assert_eq!(note.place, "capacitance.nominal.patterns[0]");
        assert!(note.text.contains(part), "{part}: {note}");
        assert_eq!(kit.content().capacitance[0].1.patterns.len(), all - 1);
    }
}

/// A corner whose patterns are for another geometry is noted, and one that differs in etch only is not.
#[test]
fn patterns_belong_to_a_geometry() {
    let moved = with("\"bottom\": 2.8,", "\"bottom\": 2.85,");
    let kit = read(&moved).unwrap();
    let places: Vec<_> = kit
        .notes()
        .iter()
        .map(|n| (n.code, n.place.as_str()))
        .collect();
    let all = [
        "corners.typical",
        "corners.factors",
        "corners.low",
        "corners.damaged",
    ];
    assert_eq!(places, all.map(|p| (RCM0202, p)));
    let etched = read(&with("\"table\": -0.001", "\"table\": -0.002")).unwrap();
    assert_eq!(etched.notes(), []);
}

/// Breaks when the height at which a lining begins is lost, does not count in the digest of a geometry, or
/// can be below the metal.
#[test]
fn a_lining_can_begin_above_the_bottom() {
    let text = |rise: &str| {
        let lining = format!(
            "\"linings\": [{{\"side\": 0.01, \"top\": 0.02, \"rise\": {rise}, \"permittivity\": 5}}]"
        );
        with("\"bottom\": 2.8,", &format!("\"bottom\": 2.8, {lining},"))
    };
    let kit = read(&text("0.03")).unwrap();
    assert!(kit.write().contains("\"rise\": 0.03"));
    assert_eq!(read(&kit.write()).unwrap().content(), kit.content());
    let digest = |rise: &str| {
        let kit = read(&text(rise)).unwrap();
        craft_rcmodel::solved_for(kit.content(), "nominal").unwrap()
    };
    assert_ne!(digest("0"), digest("0.03"));
    assert!(!read(&text("0")).unwrap().write().contains("\"rise\": 0,"));
    assert_eq!(read(&text("-0.01")).unwrap_err()[0].code, RCM0106);
}

/// Breaks when the sizes of cuts are lost or changed on the way through a file, do not count in the
/// digest of a geometry, or a table of them has axes that it cannot have or is for no via.
#[test]
fn cuts_have_sizes_in_silicon() {
    // The file has them already; here the kind of via, the axis of a table and a number are others.
    let text = |via: &str, axis: &str| {
        let mut v: serde_json::Value = serde_json::from_str(MADE_UP).unwrap();
        let vias = v["geometry"]["nominal"]["vias"].as_object_mut().unwrap();
        let mut own = vias.remove("v3").unwrap();
        own["bias"]["shorter"] = 0.01.into();
        own["bias"]["longer"]["axes"][0]["name"] = axis.into();
        vias.insert(via.to_owned(), own);
        v.to_string()
    };
    let kit = read(&text("v3", "longer")).unwrap();
    let all = [
        "corners.typical",
        "corners.factors",
        "corners.low",
        "corners.damaged",
    ];
    let places: Vec<_> = kit.notes().iter().map(|n| n.place.as_str()).collect();
    assert_eq!(places, all);
    let again = read(&kit.write()).unwrap();
    assert_eq!(again.content(), kit.content());
    let all = &kit.content().geometry[0].1.vias;
    let bias = all.iter().find(|(name, _)| name == "v3").unwrap();
    assert_eq!(bias.1.shorter, craft_rcmodel::content::Table::Number(0.01));
    let fault = |via: &str, axis: &str| {
        let faults = read(&text(via, axis)).unwrap_err();
        (faults[0].code, faults[0].place.clone())
    };
    let place = |s: &str| format!("geometry.nominal.vias.{s}");
    assert_eq!(fault("v3", "width"), (RCM0106, place("v3.bias")));
    assert_eq!(fault("v9", "longer"), (RCM0107, place("v9")));
}

/// The digest is that of the text on the page: one object without a space or a line feed, also where a table of it has
/// several lines in the file, and with numbers that have no exponent.
#[test]
fn a_digest_is_of_one_text() {
    use sha2::{Digest, Sha256};
    let text = concat!(
        r#"{"dielectrics":[{"bottom":0,"top":3,"permittivity":4},{"bottom":3,"top":4,"permittivity":3}],"above":1,"#,
        r#""metals":{"#,
        r#""1":{"bottom":1,"thickness":0.2}"#,
        r#","2":{"bottom":1.6,"thickness":0.2"#,
        r#","damage":{"bottom":1.6,"top":1.8,"permittivity":5,"least":0.01}}"#,
        r#","3":{"bottom":1.6,"thickness":0.2}"#,
        r#","4":{"bottom":2.2,"thickness":0.2,"slope":0.05,"linings":[{"side":0.01,"top":0.02,"rise":0.005,"permittivity":5}]"#,
        r#","damage":{"bottom":2.2,"top":2.4,"permittivity":6,"least":0}}"#,
        r#","5":{"bottom":2.8,"thickness":0.2}"#,
        r#","6":{"bottom":3.1,"thickness":0.05}"#,
        r#","7":{"bottom":3.4,"thickness":0.2}}"#,
        r#","vias":{"1":{"shorter":0.01,"longer":0.005}"#,
        r#","2":{"shorter":0.01"#,
        r#","longer":{"axes":[{"name":"shorter","sizes":"drawn","points":[0.1,0.2]}"#,
        r#",{"name":"longer","sizes":"drawn","points":[0.1,0.2]}],"values":[0,0.01,0,0.02],"outside":"hold"}}"#,
        r#","3":{"shorter":{"axes":[{"name":"shorter","sizes":"drawn","points":[0.06,0.1]}"#,
        r#",{"name":"longer","sizes":"drawn","points":[0.1,0.2]}],"values":[0.02,0.0000025,0.018,0.022],"outside":"hold"}"#,
        r#","longer":{"axes":[{"name":"longer","sizes":"drawn","points":[0.06,0.1]}],"values":[0.005,0.015],"outside":"hold"}}}}"#,
    );
    let digest = Sha256::digest(text);
    let digest = digest
        .iter()
        .fold(String::new(), |all, b| all + &format!("{b:02x}"));
    let kit = read(MADE_UP).unwrap();
    assert_eq!(
        craft_rcmodel::solved_for(kit.content(), "nominal"),
        Some(digest)
    );
}

/// Each limit holds, and one less than what the file has is too few.
#[test]
fn limits_hold() {
    let least = Limits::default();
    let cases = [
        (
            Limits {
                bytes: MADE_UP.len() - 1,
                ..least
            },
            "bytes",
        ),
        (Limits { depth: 11, ..least }, "objects and lists"),
        (Limits { text: 20, ..least }, "bytes in a text"),
        (
            Limits {
                values: 1000,
                ..least
            },
            "1000 numbers",
        ),
    ];
    for (limits, part) in cases {
        let faults = Kit::read(MADE_UP.as_bytes(), &limits).unwrap_err();
        let [fault] = &faults[..] else {
            panic!("{faults:#?}")
        };
        assert_eq!(fault.code, RCM0102);
        assert!(fault.text.contains(part), "{fault}");
    }
    let exact = Limits {
        bytes: MADE_UP.len(),
        depth: 12,
        ..least
    };
    assert!(Kit::read(MADE_UP.as_bytes(), &exact).is_ok());
    let few = Limits { shapes: 4, ..least };
    // Too much of something is an error in a record too, and not a record that is left out.
    let faults = Kit::read(MADE_UP.as_bytes(), &few).unwrap_err();
    let is_limit = |f: &&Fault| f.code == RCM0102;
    let limit = faults.iter().find(is_limit).unwrap();
    assert!(
        limit.text.contains("more than 4 shapes") && limit.place.contains("patterns["),
        "{limit}"
    );
}

/// A name has no control character, and any other text may have one.
#[test]
fn texts_keep_their_characters() {
    let title = with("Made-up numbers", "Made-up\\u000a\\\"numbers\\\"");
    let kit = read(&title).unwrap();
    assert!(
        kit.content().sources[0]
            .1
            .title
            .starts_with("Made-up\n\"numbers\"")
    );
    assert!(kit.write().contains("Made-up\\u000a\\\"numbers\\\""));
    let faults = read(&with("\"none\": {", "\"no\\u0007ne\": {")).unwrap_err();
    assert!(
        faults
            .iter()
            .any(|f| f.place == "sources" && f.code == RCM0106),
        "{faults:#?}"
    );
}

/// Every code is there once, and its title is a sentence.
#[test]
fn codes_are_told_apart() {
    for (i, c) in CODES.iter().enumerate() {
        assert!(c.title.ends_with('.'));
        assert!(CODES[..i].iter().all(|d| d.id < c.id));
    }
}

/// A file that is not whole says so, and it is read all the same.
#[test]
fn an_incomplete_file_is_told() {
    let text = MADE_UP.replacen(
        "\"left_out\":",
        "\"incomplete\": \"3 answers\",\n  \"left_out\":",
        1,
    );
    let kit = Kit::read(text.as_bytes(), &Limits::default()).unwrap();
    assert_eq!(kit.content().incomplete.as_deref(), Some("3 answers"));
    let told: Vec<_> = kit.notes().iter().filter(|n| n.code == RCM0203).collect();
    assert!(
        told.len() == 1 && told[0].text.contains("3 answers"),
        "{told:?}"
    );
    let again = Kit::read(kit.write().as_bytes(), &Limits::default()).unwrap();
    assert_eq!(again.content(), kit.content());
}
