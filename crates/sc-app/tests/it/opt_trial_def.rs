//! The trial placement file of the stage `buffer` (`def_out`), `sc_cmd_timing::write_trial_def`.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::knob::{KnobValue, Knobs as _};
use craft_core::names::NameLookup as _;
use craft_db::{Db, PlacementOverlay};
use craft_kernel::Ctx;
use serde_json::json;

use craft_cmd_base::BuildId;
use sc_app::Registry;
use sc_cmd_timing::write_trial_def;

const HIER_V: &str = "
module leaf (input a, output y);
  sky130_fd_sc_hd__inv_1 g (.A(a), .Y(y));
endmodule
module top (input a, output y, output z);
  leaf \\u[0]  (.a(a), .y(y));
  leaf k (.a(a), .y(z));
endmodule
";

fn run(reg: &Registry, c: &mut Ctx, id: &str, p: serde_json::Value) -> serde_json::Value {
    reg.command(id).unwrap().run_json(c, p).unwrap()
}

/// A session with the library and the two-level netlist, uniquified, the copy `leaf_1`
/// (instance `k`) kept as a block.
fn session(reg: &Registry, dir: &std::path::Path) -> Ctx {
    let tlef = craft_testdata::sky130_hd().join("sky130_fd_sc_hd__nom.tlef");
    session_on(reg, dir, &tlef)
}

fn session_on(reg: &Registry, dir: &std::path::Path, tlef: &std::path::Path) -> Ctx {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let mut c = Ctx::new(Db::new());
    for k in reg.knobs() {
        c.env.knobs.insert(k.name.clone(), k.default.clone());
    }
    let list = |v: &str| KnobValue::List(vec![v.into()]);
    c.env.knobs.insert("synth.wire.site".into(), list("unithd"));
    c.env
        .knobs
        .insert("synth.wire.io_layers_horizontal".into(), list("met3"));
    c.env
        .knobs
        .insert("synth.wire.io_layers_vertical".into(), list("met2"));
    let lib = dir.join("hd.sclib").display().to_string();
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": tlef,
        "cell_lefs": cells,
        "out": lib,
    });
    run(reg, &mut c, "lib.build", p);
    run(
        reg,
        &mut c,
        "lib.load",
        json!({"corner": "tt", "sclib": [lib]}),
    );
    let v = dir.join("h.v");
    std::fs::write(&v, HIER_V).unwrap();
    run(reg, &mut c, "io.read_verilog", json!({"files": [v]}));
    crate::synth_check::stage(reg, &mut c, "uniquify", json!({})).unwrap();
    run(reg, &mut c, "design.block", json!({"module": "leaf_1"}));
    let _ = c.env.events.take_sorted();
    c
}

fn overlay(c: &mut Ctx) -> PlacementOverlay {
    let k = sc_synth::WireTrialKnobs::from_values(&c.env.knobs).unwrap();
    sc_opt::trial::trial_placement(&c.db.snapshot(), &k, &mut c.env)
        .unwrap()
        .overlay
}

#[test]
fn kept_modules_are_expanded_and_a_cell_without_a_place_is_refused() {
    let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut c = session(&reg, dir.path());
    let ov = overlay(&mut c);
    let seed = |c: &Ctx| craft_db::checkpoint::state_seed(&c.db, craft_api::fact::FactSet::new());
    let (epoch, before) = (c.db.snapshot().epoch, seed(&c).unwrap());
    let out = dir.path().join("t.def").display().to_string();
    let notes = write_trial_def(&c.db, &ov, &out).unwrap();
    let codes: Vec<&str> = notes.iter().map(|n| n.code().as_str()).collect();
    assert_eq!(codes, ["FLP0045"], "{notes:?}");
    let text = std::fs::read_to_string(&out).unwrap();
    // The kept instance is expanded; both cells are placed under their path names.
    assert!(
        text.contains("- u\\[0\\]/g sky130_fd_sc_hd__inv_1 + PLACED"),
        "{text}"
    );
    assert!(
        text.contains("- k/g sky130_fd_sc_hd__inv_1 + PLACED"),
        "{text}"
    );
    assert!(!text.contains("leaf"), "{text}");
    assert!(text.contains("\nTRACKS X "), "{text}");
    assert!(text.contains("\nTRACKS Y "), "{text}");
    assert_eq!(c.db.snapshot().epoch, epoch);
    assert_eq!(seed(&c).unwrap(), before);
    // The same floorplan with the cell of `k` left out of the overlay.
    let d = c.db.snapshot().design;
    let mut part = PlacementOverlay::new(
        ov.die(),
        ov.core(),
        ov.rows().to_vec(),
        ov.io().to_vec(),
        ov.slots(),
        ov.generation(),
    );
    let mut left = 0;
    for (i, p) in ov.inst_places().iter().enumerate() {
        let id = craft_core::id::InstId::new(u32::try_from(i).unwrap());
        let parent = d.insts.parent.get(id.raw());
        let in_k = d.name(*d.modules.name.get(parent.raw())) == "leaf_1";
        match p {
            Some(p) if !in_k => part.place(id, p.at, p.orient),
            Some(_) => left += 1,
            None => {}
        }
    }
    assert_eq!(left, 1);
    let _ = std::fs::remove_file(&out);
    let e = write_trial_def(&c.db, &part, &out).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0038");
    assert!(e.message.contains("`k/g`"), "{}", e.message);
    assert!(!std::path::Path::new(&out).exists());
    assert_eq!(seed(&c).unwrap(), before);
}

/// A technology LEF may put the grid of a layer at a negative offset, as the one of ASAP7 does for
/// `M2`. The layer then has no default tracks, and the file is written without them.
#[test]
fn a_layer_with_a_negative_lef_offset_gets_no_tracks_and_the_file_is_written() {
    let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let hd = craft_testdata::sky130_hd();
    let lef = std::fs::read_to_string(hd.join("sky130_fd_sc_hd__nom.tlef")).unwrap();
    let at = lef.find("\nLAYER met4\n").unwrap();
    let (head, tail) = lef.split_at(at);
    let old = tail
        .lines()
        .find(|l| l.trim().starts_with("OFFSET"))
        .unwrap();
    let tlef = dir.path().join("t.tlef");
    std::fs::write(
        &tlef,
        format!("{head}{}", tail.replacen(old, "  OFFSET -0.27 ;", 1)),
    )
    .unwrap();
    let mut c = session_on(&reg, dir.path(), &tlef);
    let ov = overlay(&mut c);
    let out = dir.path().join("t.def").display().to_string();
    let notes = write_trial_def(&c.db, &ov, &out).unwrap();
    let codes: Vec<&str> = notes.iter().map(|n| n.code().as_str()).collect();
    assert_eq!(codes, ["FLP0045", "FLP0173"], "{notes:?}");
    assert!(notes[1].message.contains("no tracks on met4"), "{notes:?}");
    let text = std::fs::read_to_string(&out).unwrap();
    let tracks = |layer: &str| {
        let end = format!("LAYER {layer} ;");
        text.lines()
            .filter(|l| l.starts_with("TRACKS") && l.ends_with(&end))
            .count()
    };
    assert_eq!(
        (tracks("met3"), tracks("met4"), tracks("met5")),
        (2, 0, 2),
        "{text}"
    );
    assert!(
        text.contains("- k/g sky130_fd_sc_hd__inv_1 + PLACED"),
        "{text}"
    );
}
