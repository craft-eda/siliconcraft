#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::InstId;
use sc_db::PlaceStatus;
use sc_kernel::Ctx;
use serde_json::json;

use super::crossing;
use crate::floorplan::tests::{args, netlist, new_ctx, run, sclib, standard};
use crate::registry::Registry;

fn none() -> serde_json::Value {
    let mut a = args();
    a["pins"] = json!("none");
    a
}

fn diags(ctx: &mut Ctx) -> Vec<(String, String)> {
    let (d, _) = ctx.env.events.take_sorted();
    d.into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .collect()
}

fn core(ctx: &Ctx) -> Rect {
    let d = &ctx.db.snapshot().design;
    let libs = d.libs.as_deref().unwrap();
    sc_floorplan::pdn::build::core(d, libs).unwrap()
}

/// Places every instance at the lower-left corner of the core and the named ones at their
/// points.
fn put(ctx: &mut Ctx, at: &[(&str, Point)]) {
    let c = core(ctx);
    let ids: Vec<(InstId, Point)> = {
        let d = &ctx.db.snapshot().design;
        (0..d.insts.len())
            .map(InstId::new)
            .map(|i| {
                let name = d.names.get(d.insts.name.get(i.raw()).raw()).to_string();
                let p = at.iter().find(|x| x.0 == name).map_or(c.lo, |x| x.1);
                (i, p)
            })
            .collect()
    };
    let mut t = ctx.db.begin();
    for (i, p) in ids {
        t.place(i, p, Orient::N, PlaceStatus::Placed).unwrap();
    }
    let _ = t.commit("test");
}

/// The pins of the top ports: port name, point and status, in port order.
fn pins(ctx: &Ctx) -> Vec<(String, Point, PlaceStatus)> {
    let d = &ctx.db.snapshot().design;
    let t = &d.io_pins;
    let mut v: Vec<(u32, String, Point, PlaceStatus)> = (0..t.len())
        .filter(|&i| *t.alive.get(i))
        .map(|i| {
            let port = *t.port.get(i);
            (
                port.raw(),
                d.port_names(port.raw()).0,
                *t.at.get(i),
                *t.status.get(i),
            )
        })
        .collect();
    v.sort_by_key(|x| x.0);
    v.into_iter().map(|x| (x.1, x.2, x.3)).collect()
}

fn pin(ctx: &Ctx, port: &str) -> Point {
    pins(ctx).into_iter().find(|p| p.0 == port).unwrap().1
}

fn die(ctx: &Ctx) -> Rect {
    ctx.db.snapshot().design.die.unwrap()
}

fn full() -> serde_json::Value {
    json!({"method": "assign", "anchor": "net", "section_slots": 200, "max_move_um": 1000.0})
}

fn setup(reg: &Registry, dir: &std::path::Path) -> Ctx {
    let mut ctx = netlist(reg, dir);
    run(reg, "floorplan.init", &mut ctx, none()).unwrap();
    let _ = diags(&mut ctx);
    ctx
}

#[test]
fn pins_go_next_to_their_cells_and_pass_the_check() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = setup(&reg, dir.path());
    let c = core(&ctx);
    // b0 (the load of d[0]) at the upper right; everything else at the lower left.
    put(
        &mut ctx,
        &[(
            "b0",
            Point {
                x: c.hi.x - 2000,
                y: c.hi.y - 3000,
            },
        )],
    );
    for method in ["assign", "nearest"] {
        let mut p = full();
        p["method"] = json!(method);
        let out = run(&reg, "floorplan.place_pins", &mut ctx, p).unwrap();
        assert_eq!(out["placed"], json!(10), "{method}");
        assert_eq!(out["fixed"], json!(0), "{method}");
        let die = die(&ctx);
        let mid = Point {
            x: i32::midpoint(die.lo.x, die.hi.x),
            y: i32::midpoint(die.lo.y, die.hi.y),
        };
        let d0 = pin(&ctx, "d[0]");
        assert!(d0.x > mid.x && d0.y > mid.y, "{method}: d[0] at {d0:?}");
        for port in ["d[1]", "d[2]", "q[3]", "clk"] {
            let at = pin(&ctx, port);
            assert!(at.x < mid.x && at.y < mid.y, "{method}: {port} at {at:?}");
        }
        let check = run(
            &reg,
            "floorplan.pin_check",
            &mut ctx,
            json!({"require": "clean"}),
        )
        .unwrap();
        assert_eq!(check["violations"], json!([]), "{method}");
        assert_eq!(diags(&mut ctx), [] as [(String, String); 0], "{method}");
    }
}

#[test]
fn settings_not_given_are_noted() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = setup(&reg, dir.path());
    put(&mut ctx, &[]);
    run(
        &reg,
        "floorplan.place_pins",
        &mut ctx,
        json!({"method": "assign"}),
    )
    .unwrap();
    assert_eq!(
        diags(&mut ctx),
        [
            (
                "PIN0037".to_owned(),
                "anchor is not given: net (the HPWL of the port's net, as the reference pin placer)".to_owned()
            ),
            (
                "PIN0037".to_owned(),
                "section_slots is not given: 200 (the section size of the reference pin placer)".to_owned()
            ),
            (
                "PIN0037".to_owned(),
                "max_move_um is not given: a pin may move any distance".to_owned()
            ),
        ]
    );
}

#[test]
fn fixed_pins_stay_and_the_others_are_replaced() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let mut a = args();
    a["pins"] = json!("even");
    run(&reg, "floorplan.init", &mut ctx, a).unwrap();
    let die = die(&ctx);
    let x_um = f64::from(die.hi.x / 2 / 460 * 460 + 230) / 1000.0;
    run(
        &reg,
        "floorplan.place_pin",
        &mut ctx,
        json!({"port": "clk", "layer": "met2", "at_um": [x_um, 0.0]}),
    )
    .unwrap();
    let clk = pin(&ctx, "clk");
    put(&mut ctx, &[]);
    let out = run(&reg, "floorplan.place_pins", &mut ctx, full()).unwrap();
    assert_eq!(
        (
            out["placed"].clone(),
            out["fixed"].clone(),
            out["removed"].clone()
        ),
        (json!(9), json!(1), json!(9))
    );
    let after = pins(&ctx);
    assert_eq!(after.len(), 10);
    let c = after.iter().find(|p| p.0 == "clk").unwrap();
    assert_eq!((c.1, c.2), (clk, PlaceStatus::Fixed));
    assert!(
        after
            .iter()
            .filter(|p| p.0 != "clk")
            .all(|p| p.2 == PlaceStatus::Placed)
    );
}

#[test]
fn a_move_limit_keeps_the_pins_near_their_old_places() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let mut a = args();
    a["pins"] = json!("even");
    run(&reg, "floorplan.init", &mut ctx, a).unwrap();
    let before = pins(&ctx);
    put(&mut ctx, &[]);
    let mut p = full();
    p["max_move_um"] = json!(0.0);
    run(&reg, "floorplan.place_pins", &mut ctx, p).unwrap();
    let after = pins(&ctx);
    let pts = |v: &[(String, Point, PlaceStatus)]| -> Vec<(String, Point)> {
        v.iter().map(|x| (x.0.clone(), x.1)).collect()
    };
    assert_eq!(pts(&after), pts(&before));
    // Without the limit they move to the lower-left corner.
    run(&reg, "floorplan.place_pins", &mut ctx, full()).unwrap();
    assert_ne!(pts(&pins(&ctx)), pts(&before));
}

#[test]
fn the_register_anchor_follows_the_registers() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = setup(&reg, dir.path());
    let c = core(&ctx);
    // d[0] loads b0, which drives f0 (a register) and u_nor. b0 sits at the upper right, f0
    // at the lower right, u_nor with the rest at the lower left.
    let ur = Point {
        x: c.hi.x - 3000,
        y: c.hi.y - 3000,
    };
    let lr = Point {
        x: c.hi.x - 3000,
        y: c.lo.y,
    };
    put(&mut ctx, &[("b0", ur), ("f0", lr)]);
    let mut p = full();
    p["anchor"] = json!("registers");
    run(&reg, "floorplan.place_pins", &mut ctx, p).unwrap();
    let die = die(&ctx);
    let d0 = pin(&ctx, "d[0]");
    assert_eq!(d0.y, die.lo.y, "d[0] at {d0:?}");
    assert!(d0.x > i32::midpoint(die.lo.x, die.hi.x), "d[0] at {d0:?}");
    // y is driven through gates from the inputs only: no register, noted.
    let notes = diags(&mut ctx);
    assert_eq!(
        notes,
        [(
            "PIN0041".to_owned(),
            "1 ports reach no register through combinational cells and take the box of their net as anchor: y".to_owned()
        )]
    );
}

#[test]
fn the_net_anchor_is_the_box_and_the_centroid_the_mean() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = setup(&reg, dir.path());
    let c = core(&ctx);
    // The clock loads f0 to f3: f0 at the lower left with the rest, f1 to f3 at the upper
    // right. The box reaches the left and bottom edges, where every slot along the box costs
    // the same; the mean is at the upper right, so only the centroid pulls the pin there.
    let ur = Point {
        x: c.hi.x - 3000,
        y: c.hi.y - 3000,
    };
    put(&mut ctx, &[("f1", ur), ("f2", ur), ("f3", ur)]);
    let die = die(&ctx);
    let mid = Point {
        x: i32::midpoint(die.lo.x, die.hi.x),
        y: i32::midpoint(die.lo.y, die.hi.y),
    };
    for (anchor, upper) in [("net", false), ("centroid", true)] {
        let mut p = full();
        p["anchor"] = json!(anchor);
        run(&reg, "floorplan.place_pins", &mut ctx, p).unwrap();
        let clk = pin(&ctx, "clk");
        assert_eq!(
            clk.x > mid.x && clk.y > mid.y,
            upper,
            "{anchor}: clk at {clk:?}"
        );
    }
}

#[test]
fn a_port_without_a_placed_net_pin_takes_the_centre() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path());
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let v = dir.path().join("n.v");
    std::fs::write(
        &v,
        "module top (a, u, y);\n  input a;\n  input u;\n  output y;\n  sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n",
    )
    .unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    run(&reg, "floorplan.init", &mut ctx, none()).unwrap();
    put(&mut ctx, &[]);
    let _ = diags(&mut ctx);
    run(&reg, "floorplan.place_pins", &mut ctx, full()).unwrap();
    assert_eq!(
        diags(&mut ctx),
        [(
            "PIN0040".to_owned(),
            "1 ports have no other placed pin on their net and take the centre of the die as anchor: u".to_owned()
        )]
    );
}

fn err(r: Result<serde_json::Value, Diagnostic>) -> (String, String) {
    let e = r.unwrap_err();
    (e.code().as_str().to_owned(), e.message)
}

#[test]
fn bad_values_are_pin0039_and_change_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = setup(&reg, dir.path());
    put(&mut ctx, &[]);
    let epoch = ctx.db.snapshot().epoch;
    for (key, value, want) in [
        (
            "section_slots",
            json!(0),
            "section_slots is 0; it must be above 0",
        ),
        (
            "max_move_um",
            json!(-1.0),
            "max_move_um is -1; it must be a finite number of microns, 0 or more, that is a whole number of DBU within the coordinate range",
        ),
        (
            "max_move_um",
            json!(0.0001),
            "max_move_um is 0.0001; it must be a finite number of microns, 0 or more, that is a whole number of DBU within the coordinate range",
        ),
    ] {
        let mut p = full();
        p[key] = value;
        let (code, msg) = err(run(&reg, "floorplan.place_pins", &mut ctx, p));
        assert_eq!((code.as_str(), msg.as_str()), ("PIN0039", want));
        assert_eq!(ctx.db.snapshot().epoch, epoch);
    }
}

#[test]
fn the_pins_do_not_depend_on_the_thread_count() {
    let reg = standard();
    let at = |threads: usize| {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = setup(&reg, dir.path());
        let c = core(&ctx);
        put(
            &mut ctx,
            &[
                (
                    "b0",
                    Point {
                        x: c.hi.x - 2000,
                        y: c.lo.y,
                    },
                ),
                (
                    "f3",
                    Point {
                        x: c.lo.x,
                        y: c.hi.y - 3000,
                    },
                ),
            ],
        );
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| {
            let mut p = full();
            p["section_slots"] = json!(7);
            run(&reg, "floorplan.place_pins", &mut ctx, p).unwrap();
        });
        pins(&ctx)
    };
    let one = at(1);
    assert_eq!(one.len(), 10);
    assert_eq!(at(4), one);
}

#[test]
fn the_crossing_is_on_the_boundary_along_the_line() {
    let b = Rect {
        lo: Point { x: 0, y: 0 },
        hi: Point { x: 100, y: 50 },
    };
    // Doubled: centre (100, 50).
    assert_eq!(crossing([100, 50], [140, 50], b), [200, 50]);
    assert_eq!(crossing([100, 50], [100, 40], b), [100, 0]);
    // Up and to the right at 1:1 hits the top first.
    assert_eq!(crossing([100, 50], [110, 60], b), [150, 100]);
    assert_eq!(crossing([100, 50], [100, 50], b), [100, 50]);
}

#[test]
fn the_contract() {
    let reg = standard();
    let m = reg.command("floorplan.place_pins").unwrap().meta();
    assert_eq!(
        m.requires,
        [Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed]
    );
    assert_eq!(m.invalidates, [Fact::Parasitics]);
    assert!(m.undoable);
}
