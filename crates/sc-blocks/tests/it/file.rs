//! The reader of the constraint file: `BLK0001` to `BLK0006`, and a round trip.

use sc_blocks::Constraints;

use crate::fixture::{AB, HEAD, fails, write};

#[test]
fn a_file_that_cannot_be_read() {
    let d = tempfile::tempdir().unwrap();
    fails(
        Constraints::read(&d.path().join("none.toml")),
        "BLK0001",
        &["cannot read", "none.toml"],
    );
    fails(
        Constraints::read(d.path()),
        "BLK0001",
        &["not a regular file"],
    );
    let bad = d.path().join("bad.toml");
    std::fs::write(&bad, [0xff, 0xfe]).unwrap();
    fails(Constraints::read(&bad), "BLK0001", &["bad.toml", "utf-8"]);
}

#[test]
fn a_file_over_the_cap() {
    let d = tempfile::tempdir().unwrap();
    let p = write(d.path(), "big.toml", HEAD);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&p)
        .unwrap()
        .set_len(sc_blocks::file::CAP + 1)
        .unwrap();
    fails(
        Constraints::read(&p),
        "BLK0002",
        &["16777217 bytes", "cap of 16777216"],
    );
}

#[test]
fn a_file_that_is_not_toml() {
    fails(
        Constraints::parse("format = \"sc.blocks\"\nversion = = 1\n"),
        "BLK0003",
        &["line 2"],
    );
}

#[test]
fn every_unknown_key_is_named_with_its_place() {
    for (body, parts) in [
        ("keep = true\n", &["the top level", "`keep`"][..]),
        (
            "[[block]]\npath = \"top/a\"\nkind = \"hard\"\nat_um = [0, 0]\nsize_um = [1, 1]\nleaf = true\n",
            &["block[0]", "`leaf`"],
        ),
        (
            "[[master]]\nname = \"m\"\nsize_um = [1, 1]\npins = []\n",
            &["master[0]", "`pins`"],
        ),
        (
            "[[block]]\npath = \"top/a\"\nkind = \"hard\"\nat_um = [0, 0]\nsize_um = [1, 1]\nrouting = { policy = \"over\", h = 1.0, v = 1.0, w = 2.0 }\n",
            &["block[0].routing", "`w`"],
        ),
        (
            "[[blockage]]\nbox_um = [0, 0, 1, 1]\ndensity_cap = 0.0\nlayer = 1\n",
            &["blockage[0]", "`layer`"],
        ),
        (
            "[[master]]\nname = \"m\"\nsize_um = [1, 1]\nrouting = { policy = \"closed\", h = 1.0 }\n",
            &["master[0].routing", "`h`", "it has: policy"],
        ),
        (
            "[[macro_rule]]\npath = \"\"\nanchor = \"die\"\nrouting = \"over\"\n",
            &["macro_rule[0]", "`routing`"],
        ),
        (
            "[[macro_array]]\nblock = \"top/a\"\npath = \"top/a\"\nanchor = \"block\"\ngenerated = true\nisland = []\n",
            &["macro_array[0]", "`generated`"],
        ),
        (
            "[[macro_array]]\nblock = \"top/a\"\npath = \"top/a\"\nanchor = \"block\"\n[[macro_array.island]]\nat_um = [0, 0]\ncorner = \"sw\"\nrows = 1\ncols = 1\npitch_um = [1, 1]\nmirror = \"none\"\nhalo = 2\n",
            &["macro_array[0].island[0]", "`halo`"],
        ),
        ("[derive]\nutil = 0.7\n", &["the top level", "`derive`"]),
    ] {
        fails(
            Constraints::parse(&format!("{HEAD}{body}")),
            "BLK0004",
            parts,
        );
    }
}

#[test]
fn wrong_types_and_missing_keys() {
    fails(
        Constraints::parse(&format!(
            "{HEAD}[[block]]\npath = \"top/a\"\nat_um = [0, 0]\nsize_um = [1, 1]\n"
        )),
        "BLK0005",
        &["missing field `kind`"],
    );
    fails(
        Constraints::parse(&format!(
            "{HEAD}[[block]]\npath = \"top/a\"\nkind = \"firm\"\nat_um = [0, 0]\nsize_um = [1, 1]\n"
        )),
        "BLK0005",
        &["line 5", "firm"],
    );
    fails(
        Constraints::parse(&format!("{HEAD}max_utilisation = \"high\"\n")),
        "BLK0005",
        &["line 3"],
    );
    fails(
        Constraints::parse("version = 1\n"),
        "BLK0005",
        &["missing field `format`"],
    );
}

#[test]
fn another_format_or_version() {
    fails(
        Constraints::parse("format = \"sc.pins\"\nversion = 1\n"),
        "BLK0006",
        &["format `sc.pins` version 1"],
    );
    // The format is named before the keys of another format are judged.
    fails(
        Constraints::parse("format = \"sc.pins\"\nversion = 1\n[[exclude]]\nedge = \"top\"\n"),
        "BLK0006",
        &["format `sc.pins` version 1"],
    );
    fails(
        Constraints::parse("format = \"sc.blocks\"\nversion = 2\n"),
        "BLK0006",
        &["version 2"],
    );
}

#[test]
fn a_file_reads_back_from_its_text() {
    let body = format!(
        "{HEAD}max_utilisation = 0.8\n{AB}\n[[master]]\nname = \"m\"\nboxes_um = [[0, 0, 10, 5], [0, 5, 5, 10]]\nrouting = {{ policy = \"feedthrough\", h = 0.5, v = 0.25 }}\n\n[[blockage]]\nbox_um = [0, 0, 10, 10]\ndensity_cap = 0.5\n\n[[macro_rule]]\npath = \"top/a/m\"\nanchor = \"die\"\n\n[[macro_array]]\nblock = \"top/a\"\npath = \"top/a/m\"\nsize_um = [100, 50]\nanchor = \"block\"\n\n[[macro_array.island]]\nat_um = [10, 10]\ncorner = \"ne\"\nrows = 2\ncols = 1\nchannel_um = [0, 5]\ncount = 2\nmirror = \"rows\"\norient = \"FN\"\n"
    );
    let c = Constraints::parse(&body).unwrap();
    assert_eq!(c.master[0].boxes_um.as_ref().unwrap().len(), 2);
    assert_eq!(c.macro_array[0].island[0].count, Some(2));
    let again = Constraints::parse(&toml::to_string(&c).unwrap()).unwrap();
    assert_eq!(again, c);
}
