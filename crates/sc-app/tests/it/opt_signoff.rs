//! The stage `buffer` with `def_out` on a hand-made hierarchical sky130 netlist with escaped instance
//! names (needs `SC_SKY130_HD`): the file holds every cell of the design after the command at
//! its trial place, named by its instance path as the hierarchical Verilog gives it, reads back
//! through our DEF reader, and the run is the run without the file.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use craft_api::event::Metric;
use craft_api::knob::{KnobValue, Knobs as _};
use craft_core::geom::Orient;
use craft_core::id::InstId;
use craft_db::{MasterRef, PlaceStatus};
use craft_kernel::Ctx;
use sc_def::{NetConn, Placement};
use serde_json::{Value, json};

use super::opt_buffer::{BUF, setup_with, sinks};
use super::synth_check::{call, ctx, emitted};

/// The driver is in `top`; `n` sinks are in each of the two children, one with an escaped
/// name, and a third level below the escaped one.
fn design(n: usize) -> String {
    format!(
        "module leaf (input a);\n{}endmodule\n\
         module child (input a);\n{}  leaf \\l[1] (.a(a));\nendmodule\n\
         module top (input clk, input a);\n  wire w;\n  {BUF} d (.A(a), .X(w));\n  \
         child \\u_c[0].x  (.a(w));\n  child c2 (.a(w));\nendmodule\n",
        sinks("a", "l", 4),
        sinks("a", "", n)
    )
}

/// What a run leaves.
struct Run {
    out: Value,
    diags: Vec<String>,
    metrics: Vec<(Option<u32>, String, u64)>,
    seed: craft_db::checkpoint::CheckpointHash,
    c: Ctx,
}

fn run(dir: &Path, def_out: Option<&Path>) -> Run {
    let (reg, mut c) = setup_with(dir, &design(1500), 1000, "");
    let params = def_out.map_or(json!({}), |p| json!({"def_out": p.display().to_string()}));
    let out = call(&reg, &mut c, "buffer", params)
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    let (diags, metrics) = c.env.events.take_sorted();
    let diags = diags
        .into_iter()
        .map(|(_, _, d)| format!("{} {}", d.code().as_str(), d.message))
        .collect();
    let metrics = metrics
        .iter()
        .map(|m: &Metric| (m.iter, m.name.clone(), m.value.to_bits()))
        .collect();
    let seed =
        craft_db::checkpoint::state_seed(&c.db, craft_api::fact::FactSet::default()).unwrap();
    Run {
        out,
        diags,
        metrics,
        seed,
        c,
    }
}

/// The flat names of the leaf cells of the hierarchical design: the path of instance names
/// joined with `/` and the local name, from the instance tree (not from `flatten`), with the
/// instance of each.
fn paths(c: &Ctx) -> BTreeMap<String, InstId> {
    let d = c.db.snapshot().design;
    let mut by_parent: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for i in 0..d.insts.len() {
        if *d.insts.alive.get(i) {
            by_parent
                .entry(d.insts.parent.get(i).raw())
                .or_default()
                .push(i);
        }
    }
    let mut out = BTreeMap::new();
    let mut stack = vec![(d.top.unwrap().raw(), String::new())];
    while let Some((m, prefix)) = stack.pop() {
        for &i in by_parent.get(&m).map_or(&[][..], Vec::as_slice) {
            let name = format!("{prefix}{}", d.inst_name(i));
            match d.insts.master.get(i) {
                MasterRef::Module(child) => stack.push((child.raw(), format!("{name}/"))),
                MasterRef::LibCell(_) => {
                    out.insert(name, InstId::new(i));
                }
            }
        }
    }
    out
}

#[test]
fn the_trial_placement_file_holds_every_cell_at_its_trial_place() {
    let dir = tempfile::tempdir().unwrap();
    let def = dir.path().join("trial.def");
    // The trial placement of the design before the command, in a context of its own.
    let (_, mut t) = setup_with(dir.path(), &design(1500), 1000, "");
    let before = paths(&t);
    let k = sc_synth::WireTrialKnobs::from_values(&t.env.knobs).unwrap();
    let trial = sc_opt::trial::trial_placement(&t.db.snapshot(), &k, &mut t.env).unwrap();
    let ov = trial.overlay;

    let plain = run(dir.path(), None);
    let with = run(dir.path(), Some(&def));
    // The file changes nothing else: result, metrics and database state; the events only by
    // the notes of the file: the default track rule and the DEF writer.
    assert_eq!(plain.out, with.out);
    assert_eq!(plain.metrics, with.metrics);
    assert_eq!(plain.seed, with.seed);
    let not_def = |v: &[String]| -> Vec<String> {
        v.iter()
            .filter(|d| !d.starts_with("DEF") && !d.starts_with("FLP0045 "))
            .cloned()
            .collect()
    };
    assert_eq!(not_def(&plain.diags), not_def(&with.diags));
    assert!(
        with.diags.iter().any(|d| d.starts_with("FLP0045 ")),
        "{:?}",
        with.diags
    );
    assert!(with.out["buffers"].as_u64().unwrap() > 0, "{}", with.out);
    assert_eq!(with.out["drc_after"]["capacitance"], 0, "{}", with.out);

    let text = std::fs::read(&def).unwrap();
    let (f, notes) = sc_def::read(&text, "trial.def").unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    // Die, rows and pins of the overlay.
    let die = f.die.as_ref().unwrap().value;
    assert_eq!(
        (die.0.x, die.0.y, die.1.x, die.1.y),
        (ov.die().lo.x, ov.die().lo.y, ov.die().hi.x, ov.die().hi.y)
    );
    assert_eq!(f.rows.len(), ov.rows().len());
    for (r, o) in f.rows.iter().zip(ov.rows()) {
        assert_eq!(r.name.value, o.name);
        assert_eq!((r.origin.x, r.origin.y), (o.origin.x, o.origin.y));
        assert_eq!(r.do_x, o.count);
    }
    assert!(!f.tracks.is_empty(), "no TRACKS");
    assert_eq!(f.pins.len(), ov.io().len());
    for p in &f.pins {
        match p.ports[0].place {
            Placement::Placed(at, _) => assert!(
                ov.io().iter().any(|o| (o.at.x, o.at.y) == (at.x, at.y)),
                "pin {:?}",
                p.name.value
            ),
            ref other => panic!("pin {:?} is {other:?}", p.name.value),
        }
    }
    // Every leaf cell, by its path name, and nothing else.
    let after = paths(&with.c);
    let comps: BTreeMap<String, Placement> = f
        .components
        .iter()
        .map(|c| (c.name.value.into_owned(), c.place))
        .collect();
    assert_eq!(
        comps.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        after.keys().map(String::as_str).collect::<BTreeSet<_>>()
    );
    assert!(
        comps.contains_key("u_c[0].x/l[1]/sl0"),
        "{:?}",
        comps.keys()
    );
    // The cells that were there before are at their trial places.
    for (name, id) in &before {
        let pl = ov.inst_place(*id).unwrap();
        assert_eq!(pl.orient, Orient::N);
        match comps[name.as_str()] {
            Placement::Placed(at, _) => assert_eq!((at.x, at.y), (pl.at.x, pl.at.y), "{name}"),
            other => panic!("{name} is {other:?}"),
        }
    }
    // The new buffers are placed in the die, inside the box of what their output drives.
    let at = |n: &str| match comps[n] {
        Placement::Placed(p, _) => (p.x, p.y),
        other => panic!("{n} is {other:?}"),
    };
    let mut new = 0;
    for name in after.keys().filter(|n| !before.contains_key(*n)) {
        new += 1;
        let (x, y) = at(name);
        assert!(
            die.0.x <= x && x <= die.1.x && die.0.y <= y && y <= die.1.y,
            "{name}"
        );
        let net = f
            .nets
            .as_ref()
            .unwrap()
            .iter()
            .find(|n| {
                f.conns_of(n).iter().any(|c| {
                    matches!(c, NetConn::Comp { comp, pin } if f.comp_name(&comp.value) == name.as_str() && &*pin.value == "X")
                })
            })
            .unwrap_or_else(|| panic!("no output net of {name}"));
        let loads: Vec<(i32, i32)> = f
            .conns_of(net)
            .iter()
            .filter_map(|c| match c {
                NetConn::Comp { comp, pin } if &*pin.value != "X" => {
                    Some(at(&f.comp_name(&comp.value)))
                }
                _ => None,
            })
            .collect();
        // A cell is a few microns wide: the place of a pin is within 5 um of the corner.
        let slack = 5000;
        let lo = loads
            .iter()
            .fold((i32::MAX, i32::MAX), |a, p| (a.0.min(p.0), a.1.min(p.1)));
        let hi = loads
            .iter()
            .fold((i32::MIN, i32::MIN), |a, p| (a.0.max(p.0), a.1.max(p.1)));
        assert!(
            lo.0 - slack <= x && x <= hi.0 + slack && lo.1 - slack <= y && y <= hi.1 + slack,
            "{name} at ({x}, {y}) outside {lo:?} {hi:?}"
        );
    }
    assert_eq!(new, with.out["buffers"].as_u64().unwrap() as usize);

    // The file reads back through `io.read_placed_def` with every component placed.
    let reg = super::synth_check::registry();
    let mut r = ctx(&reg, None, true);
    let o = call(
        &reg,
        &mut r,
        "io.read_placed_def",
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    assert_eq!(
        o["components"].as_u64().unwrap() as usize,
        after.len(),
        "{o}"
    );
    assert_eq!(o["unplaced"], 0, "{o}");
    let d = r.db.snapshot().design;
    let placed = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.status.get(i) == PlaceStatus::Placed)
        .count();
    assert_eq!(placed, after.len());
    // The tracks are those `floorplan.init` makes on that die: `floorplan.tracks` with the
    // default rules (the LEF pitch and offset of every routing layer) changes none of them.
    let tracks = |c: &Ctx| {
        let d = c.db.snapshot().design;
        (0..d.tracks.len())
            .filter(|&i| *d.tracks.alive.get(i))
            .map(|i| {
                (
                    d.tracks.layer.get(i).raw(),
                    format!("{:?}", d.tracks.dir.get(i)),
                    *d.tracks.start.get(i),
                    *d.tracks.count.get(i),
                    *d.tracks.step.get(i),
                )
            })
            .collect::<BTreeSet<_>>()
    };
    let read = tracks(&r);
    assert!(!read.is_empty());
    call(&reg, &mut r, "floorplan.tracks", json!({})).unwrap();
    assert_eq!(tracks(&r), read);
}

#[test]
fn the_trial_placement_file_needs_the_trial_and_an_unplaced_design() {
    let dir = tempfile::tempdir().unwrap();
    let def = dir.path().join("t.def");
    let params = json!({"def_out": def.display().to_string()});
    // The logical topology runs no trial.
    let (reg, mut c) = setup_with(dir.path(), &design(10), 1000, "");
    c.env.knobs.insert(
        "opt.buffer.topology".into(),
        KnobValue::Str("logical".into()),
    );
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "buffer", params.clone()).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0036");
    assert!(e.message.contains("logical"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
    assert!(!def.exists());
    // A design with a die.
    let (reg, mut c) = setup_with(dir.path(), &design(10), 1000, "");
    let mut t = c.db.begin();
    t.set_die(Some(craft_core::geom::Rect {
        lo: craft_core::geom::Point { x: 0, y: 0 },
        hi: craft_core::geom::Point { x: 1000, y: 1000 },
    }))
    .unwrap();
    let _ = t.commit("die");
    let epoch = c.db.snapshot().epoch;
    let _ = emitted(&mut c);
    let e = call(&reg, &mut c, "buffer", params).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0037");
    assert!(e.message.contains("a die"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
    assert!(!def.exists());
}

#[test]
fn a_file_that_cannot_be_written_takes_the_buffers_back() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &design(1500), 1000, "");
    let before = c.db.snapshot();
    let def = dir.path().join("no_such_folder").join("t.def");
    let e = call(
        &reg,
        &mut c,
        "buffer",
        json!({"def_out": def.display().to_string()}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002", "{}", e.message);
    assert!(e.message.contains("no_such_folder"), "{}", e.message);
    // The trees and the repair committed before the write; all of it is taken back (each undo
    // publishes an epoch of its own, so the epoch moves on).
    assert!(c.db.snapshot().epoch > before.epoch);
    // IDs and names stay used after an undo, so the tables are compared, not the state seed.
    assert!(c.db.snapshot().design.content_eq(&before.design));
    assert!(c.db.redo().is_err());
}
