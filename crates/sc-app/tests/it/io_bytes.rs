//! Pins the bytes and hashes that the format split of `sc-io` must not change (needs
//! `SC_SKY130_HD`): the digest of the sky130 `.sclib`, the checkpoint hash after each DEF read,
//! the bytes of `io.write_def` in each version and special via form, the bytes of
//! `io.write_verilog`, the hash after `io.read_sdc` and the schemas of the moved types.
//!
//! The values are in `golden/io_bytes.toml`, pasted by hand from a run on the base commit. The
//! test never writes them; a missing key fails and prints the line to paste.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::fact::FactSet;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

const GOLDEN: &str = include_str!("golden/io_bytes.toml");

/// The pinned values, checked all at once so that one run lists every missing key.
struct Pins {
    golden: toml::Table,
    wrong: Vec<String>,
    checked: usize,
}

impl Pins {
    fn new() -> Pins {
        Pins {
            golden: toml::from_str(GOLDEN).unwrap(),
            wrong: Vec::new(),
            checked: 0,
        }
    }

    fn check(&mut self, key: &str, got: &str) {
        self.checked += 1;
        match self.golden.get(key).and_then(toml::Value::as_str) {
            Some(want) if want == got => {}
            Some(want) => self.wrong.push(format!("{key}: pinned {want}, got {got}")),
            None => self
                .wrong
                .push(format!("missing, paste: \"{key}\" = \"{got}\"")),
        }
    }

    fn finish(self) {
        assert!(self.wrong.is_empty(), "{:#?}", self.wrong);
        assert_eq!(
            self.golden.len(),
            self.checked,
            "the file has keys the test does not check"
        );
    }
}

fn hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn state_hash(ctx: &craft_kernel::Ctx) -> String {
    craft_db::checkpoint::state_seed(&ctx.db, FactSet::default())
        .unwrap()
        .to_string()
}

fn schema_hash<T: schemars::JsonSchema>() -> String {
    hex(serde_json::to_string(&schemars::schema_for!(T))
        .unwrap()
        .as_bytes())
}

fn loaded() -> (sc_app::Registry, craft_kernel::Ctx) {
    let reg = standard();
    let mut ctx = new_ctx();
    // The path of a library is part of the state, and the `.sclib` is built in a temporary
    // folder, so the set is loaded with a fixed path.
    let mut set = craft_db::LibSet::load("tt", &[sclib(&reg).to_owned()]).unwrap();
    for lib in &mut set.libs {
        "hd.sclib".clone_into(&mut lib.path);
    }
    let mut t = ctx.db.begin();
    t.set_libs(set).unwrap();
    let _ = t.commit("lib.load");
    let _ = ctx.env.events.take_sorted();
    (reg, ctx)
}

#[test]
fn io_bytes_are_pinned() {
    let mut pins = Pins::new();
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| {
        let p = dir.path().join(name);
        std::fs::write(&p, text).unwrap();
        p.display().to_string()
    };

    // The library digest of the sky130 `.sclib`.
    let bytes = std::fs::read(sclib(&reg)).unwrap();
    let (lib, _, _) = craft_db::library::format::decode(&bytes).unwrap();
    pins.check("sclib.sky130_digest", &hex(&lib.digest().unwrap()));

    // The DEF fixtures: the hash after the read and the bytes of every write form.
    let routed = include_str!("../../../../bench/reference/routed-def/routed.def");
    let defs: [(&str, &str); 4] = [
        ("orfs_pins", craft_testdata::ORFS_PINS_DEF),
        ("sky130_60", craft_testdata::SKY130_60_DEF),
        ("sky130_flat", craft_testdata::SKY130_FLAT_DEF),
        ("routed", routed),
    ];
    for (name, text) in defs {
        let (reg, mut ctx) = loaded();
        let def = write(&format!("{name}.def"), text);
        run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap();
        pins.check(&format!("def.{name}.hash"), &state_hash(&ctx));
        for version in ["5.8", "6.0"] {
            for form in ["via", "path"] {
                let out = dir.path().join(format!("{name}-{version}-{form}.def"));
                let r = run(
                    &reg,
                    "io.write_def",
                    &mut ctx,
                    json!({"out": out, "def_version": version, "special_via_form": form}),
                );
                let key = format!("def.{name}.write.{version}.{form}");
                match r {
                    Ok(_) => pins.check(&key, &hex(&std::fs::read(&out).unwrap())),
                    Err(d) => pins.check(&key, &format!("error {}", d.code().as_str())),
                }
            }
        }
    }

    // The Verilog writer, then the SDC reader, on the flat sky130 netlist.
    let (reg, mut ctx) = loaded();
    let v = write("flat.v", craft_testdata::SKY130_FLAT_V);
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let verilog_hash = state_hash(&ctx);
    let out = dir.path().join("flat-out.v");
    run(
        &reg,
        "io.write_verilog",
        &mut ctx,
        json!({"out": out, "hierarchy": "stored"}),
    )
    .unwrap();
    pins.check("verilog.flat.write", &hex(&std::fs::read(&out).unwrap()));
    pins.check("verilog.flat.hash", &verilog_hash);
    // The path of the file is part of the state. Tests run in the folder of the package, so this
    // relative path is the same in every checkout.
    let sdc = "../sc-io/testdata/sdc/example.sdc";
    run(&reg, "io.read_sdc", &mut ctx, json!({"files": [sdc]})).unwrap();
    pins.check("sdc.example.hash", &state_hash(&ctx));

    // The schemas of the types that move.
    pins.check("schema.Cmd", &schema_hash::<craft_db::constraints::Cmd>());
    pins.check(
        "schema.Constraint",
        &schema_hash::<craft_db::constraints::Constraint>(),
    );
    pins.check(
        "schema.LayerRules",
        &schema_hash::<craft_db::library::LayerRules>(),
    );
    pins.check(
        "schema.PinAntenna",
        &schema_hash::<craft_db::library::PinAntenna>(),
    );
    pins.check(
        "schema.NonDefaultRule",
        &schema_hash::<craft_db::library::NonDefaultRule>(),
    );

    pins.finish();
}
