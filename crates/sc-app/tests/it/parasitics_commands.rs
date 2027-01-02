//! `route.extract`, `io.read_spef` and `io.write_spef` with stored networks, on the 20-cell
//! sky130 DEF routed by `route.detailed` (needs `SC_SKY130_HD`).

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a and b are the two files"
)]

use std::collections::BTreeMap;
use std::path::Path;

use craft_api::knob::Knobs as _;
use craft_kernel::Ctx;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

const RULES: &str = "../sc-rcx-rules/data/sky130hd-rcx_patterns.rules";

fn path(rel: &str) -> String {
    Path::new(crate::manifest_dir())
        .join(rel)
        .display()
        .to_string()
}

/// The placed design with constraints (a virtual clock), not routed.
fn placed(dir: &Path) -> Ctx {
    let reg = standard();
    let lib = sclib(&reg);
    placed_with(dir, lib)
}

/// The compiled library of the tests with the sky130 extraction tables stored in it.
fn sclib_with_tables(dir: &Path) -> String {
    let (mut lib, input_hash, meta) =
        craft_db::library::decode(&std::fs::read(sclib(&standard())).unwrap()).unwrap();
    let bytes = std::fs::read(path(RULES)).unwrap();
    let (rules, _) = sc_rcx_rules::read(&bytes, "rules").unwrap();
    lib.rcx_rules = Some(std::sync::Arc::new(rules));
    let file = dir.join("with_tables.sclib");
    let bytes = craft_db::library::encode(&lib, input_hash, &meta).unwrap();
    std::fs::write(&file, bytes).unwrap();
    file.display().to_string()
}

fn placed_with(dir: &Path, lib: &str) -> Ctx {
    placed_on(dir, json!({"corner": "tt", "sclib": [lib]}))
}

/// The placed design on the libraries of the parameters `libs` of `lib.load`.
fn placed_on(dir: &Path, libs: serde_json::Value) -> Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for d in sc_route::RouteEstimateKnobs::defs()
        .into_iter()
        .chain(sc_route::RouteGlobalKnobs::defs())
        .chain(sc_route::RouteMazeKnobs::defs())
        .chain(sc_route::RoutePinAccessKnobs::defs())
        .chain(sc_route::RouteDetailedKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx.env.knobs.insert(
        "run.effort".to_owned(),
        craft_api::knob::KnobValue::Str("normal".to_owned()),
    );
    run(&reg, "lib.load", &mut ctx, libs).unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": path("../sc-io/testdata/def/sky130_flat.def")}),
    )
    .unwrap();
    let sdc = dir.join("top.sdc");
    std::fs::write(&sdc, "create_clock -name vclk -period 10\n").unwrap();
    run(&reg, "io.read_sdc", &mut ctx, json!({"files": [sdc]})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn routed(dir: &Path) -> Ctx {
    routed_in(placed(dir))
}

fn routed_in(mut ctx: Ctx) -> Ctx {
    let reg = standard();
    run(
        &reg,
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    run(&reg, "route.detailed", &mut ctx, json!({})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn extract(ctx: &mut Ctx) -> serde_json::Value {
    let out = run(
        &standard(),
        "route.extract",
        ctx,
        json!({"rules": path(RULES)}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    out
}

fn write(ctx: &mut Ctx, file: &Path) -> serde_json::Value {
    let out = run(
        &standard(),
        "io.write_spef",
        ctx,
        json!({"path": file.display().to_string()}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    out
}

/// What a SPEF file says per net: the sorted capacitors and resistors, by node text.
fn shape(file: &Path) -> BTreeMap<String, (Vec<String>, Vec<String>)> {
    let (s, _) = sc_spef::read(&std::fs::read(file).unwrap(), "f").unwrap();
    s.nets
        .iter()
        .map(|n| {
            let key = |x: &sc_spef::SpefNode| format!("{x:?}");
            let mut caps: Vec<String> = n
                .caps
                .iter()
                .map(|c| format!("{} {:e}", key(&c.a), c.ff))
                .collect();
            caps.sort();
            let mut res: Vec<String> = n
                .res
                .iter()
                .map(|(a, b, r)| {
                    let (a, b) = (key(a), key(b));
                    let (a, b) = if a <= b { (a, b) } else { (b, a) };
                    format!("{a} {b} {r:e}")
                })
                .collect();
            res.sort();
            (format!("{}{:?}", n.name, n.bit), (caps, res))
        })
        .collect()
}

/// The command stores a network for the routed nets, for the first RC corner, and a second
/// run replaces them with the same values; the errors have their codes.
#[test]
fn route_extract_stores_networks() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    let before = ctx.db.snapshot().epoch;
    let out = extract(&mut ctx);
    assert_eq!(out["rc_corner"], "tt", "{out}");
    let nets = out["nets"].as_u64().unwrap();
    assert!(nets > 10, "{out}");
    assert!(out["resistors"].as_u64().unwrap() > 0, "{out}");
    assert!(out["ground_ff"].as_f64().unwrap() > 0.0, "{out}");
    let snap = ctx.db.snapshot();
    assert_ne!(snap.epoch, before);
    let stored = snap.design.parasitics.iter().find(|p| p.rc_corner == "tt");
    assert_eq!(stored.map(|p| p.len() as u64), Some(nets));
    // The nodes of a network keep their pins; the capacitance is what the output sums.
    let sum: f64 = stored.unwrap().iter().flat_map(|(_, n)| n.gnd.iter()).sum();
    assert!((sum - out["ground_ff"].as_f64().unwrap()).abs() < 1e-9);
    let again = extract(&mut ctx);
    assert_eq!(again, out);

    let reg = standard();
    let e = run(
        &reg,
        "route.extract",
        &mut ctx,
        json!({"rules": "no/such/file"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    let e = run(
        &reg,
        "route.extract",
        &mut ctx,
        json!({"rules": path(RULES), "rc_corner": "nope"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DB0221", "{e:?}");
}

/// The tables of the library give the networks of the rules file, bit for bit: the same output,
/// and the same SPEF text. Without a file and without tables the call is `APP1481`.
#[test]
fn extract_takes_the_tables_of_the_library_or_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut from_file = routed(dir.path());
    let out_file = extract(&mut from_file);
    let spef_file = dir.path().join("file.spef");
    write(&mut from_file, &spef_file);

    let lib = sclib_with_tables(dir.path());
    let mut from_lib = routed_in(placed_with(dir.path(), &lib));
    let out_lib = run(&standard(), "route.extract", &mut from_lib, json!({})).unwrap();
    let _ = from_lib.env.events.take_sorted();
    assert_eq!(out_lib, out_file);
    let spef_lib = dir.path().join("lib.spef");
    write(&mut from_lib, &spef_lib);
    assert_eq!(
        std::fs::read(&spef_lib).unwrap(),
        std::fs::read(&spef_file).unwrap()
    );

    let mut none = routed(dir.path());
    let e = run(&standard(), "route.extract", &mut none, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1481", "{e:?}");
    assert!(
        e.message.contains("`rules`") && e.message.contains("`rcx_rules`"),
        "{}",
        e.message
    );
    // The file wins over the tables of the library.
    let out = run(
        &standard(),
        "route.extract",
        &mut from_lib,
        json!({"rules": path(RULES)}),
    )
    .unwrap();
    assert_eq!(out, out_file);
}

/// `io.write_spef` writes the stored network of a net, not the Steiner tree: the file
/// differs from the one written before the extraction, in exactly the nets that have one, and
/// the capacitors of a net are the capacitances to ground of its network.
#[test]
fn write_spef_prefers_stored_networks() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    let plain = dir.path().join("plain.spef");
    write(&mut ctx, &plain);
    let out = extract(&mut ctx);
    let stored = dir.path().join("stored.spef");
    let written = write(&mut ctx, &stored);
    let (a, b) = (shape(&plain), shape(&stored));
    assert_ne!(a, b);
    assert!(written["nets"].as_u64().unwrap() >= out["nets"].as_u64().unwrap());
    // A net's capacitors are the capacitances to ground of its network.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let p = d.parasitics.iter().find(|p| p.rc_corner == "tt").unwrap();
    let (net, rc) = p.iter().find(|(_, n)| n.nodes.len() > 2).unwrap();
    let name = d.net_name(net).to_string();
    let (caps, res) = b.get(&format!("{name}{:?}", d.nets.bit_of(net))).unwrap();
    assert_eq!(caps.len(), rc.gnd.len());
    assert_eq!(res.len(), rc.res.len());
    let (s, _) = sc_spef::read(&std::fs::read(&stored).unwrap(), "f").unwrap();
    let n = s
        .nets
        .iter()
        .find(|n| n.name == name && n.bit == d.nets.bit_of(net))
        .unwrap();
    let total: f64 = n.caps.iter().map(|c| c.ff).sum();
    let want: f64 = rc.gnd.iter().sum();
    assert!(
        (total - want).abs() < 1e-9 * want.max(1.0),
        "{total} {want}"
    );
}

/// A SPEF file written from stored networks is read into a design that has none, and writing
/// that design gives the same networks.
#[test]
fn read_spef_then_write_spef_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    extract(&mut ctx);
    let first = dir.path().join("first.spef");
    write(&mut ctx, &first);

    let other = tempfile::tempdir().unwrap();
    let mut fresh = placed(other.path());
    let out = run(
        &standard(),
        "io.read_spef",
        &mut fresh,
        json!({"file": first.display().to_string()}),
    )
    .unwrap();
    let diags = fresh.env.events.take_sorted();
    assert_eq!(out["rc_corner"], "tt", "{out}");
    assert_eq!(out["skipped"], 0, "{out} {diags:?}");
    assert!(out["stored"].as_u64().unwrap() > 10, "{out}");
    let second = other.path().join("second.spef");
    write(&mut fresh, &second);
    let (a, b) = (shape(&first), shape(&second));
    // Every net the first file has from a stored network is in the second the same.
    let stored = ctx
        .db
        .snapshot()
        .design
        .parasitics
        .iter()
        .find(|p| p.rc_corner == "tt")
        .map(|p| p.len())
        .unwrap();
    let same = a.iter().filter(|(k, v)| b.get(*k) == Some(*v)).count();
    assert!(same >= stored, "{same} of {stored} nets are the same");
}

fn gz(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

/// A gzip SPEF file, found by its first bytes and not its name, stores the networks of its
/// text; a damaged one is `SPF0122` and stores nothing.
#[test]
fn a_gzip_spef_is_read_as_its_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    extract(&mut ctx);
    let text = dir.path().join("first.spef");
    write(&mut ctx, &text);
    let bytes = std::fs::read(&text).unwrap();
    let packed = dir.path().join("packed.spef");
    std::fs::write(&packed, gz(&bytes)).unwrap();
    let stored = |ctx: &Ctx| ctx.db.snapshot().design.parasitics.clone();

    let other = tempfile::tempdir().unwrap();
    let mut plain = placed(other.path());
    let a = read_spef(&mut plain, &text);
    let mut unpacked = placed(other.path());
    let b = read_spef(&mut unpacked, &packed);
    assert_eq!(a, b);
    assert!(a["stored"].as_u64().unwrap() > 10, "{a}");
    assert_eq!(stored(&plain), stored(&unpacked));

    let mut cut = gz(&bytes);
    cut.truncate(cut.len() - 6);
    let damaged = dir.path().join("damaged.spef");
    std::fs::write(&damaged, cut).unwrap();
    let mut none = placed(other.path());
    let e = run(
        &standard(),
        "io.read_spef",
        &mut none,
        json!({"file": damaged.display().to_string()}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SPF0122");
    assert!(e.message.contains("damaged.spef"), "{}", e.message);
    assert_eq!(stored(&none).len(), 0);
}

const HEAD: &str = "*SPEF \"IEEE 1481-1998\"\n*DESIGN \"top\"\n*DATE \"x\"\n*VENDOR \"x\"\n*PROGRAM \"x\"\n*VERSION \"1\"\n*DESIGN_FLOW \"NAME_SCOPE LOCAL\"\n*DIVIDER /\n*DELIMITER :\n*BUS_DELIMITER [ ]\n*T_UNIT 1 NS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n*L_UNIT 1 HENRY\n\n";

/// The codes of the events taken from `ctx`, with their messages, in order.
fn diags(ctx: &mut Ctx) -> Vec<(String, String)> {
    let (d, _) = ctx.env.events.take_sorted();
    d.iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

/// The messages of `code` in `all`.
fn of<'a>(all: &'a [(String, String)], code: &str) -> Vec<&'a str> {
    all.iter()
        .filter(|(c, _)| c == code)
        .map(|(_, m)| m.as_str())
        .collect()
}

fn read_spef(ctx: &mut Ctx, file: &Path) -> serde_json::Value {
    run(
        &standard(),
        "io.read_spef",
        ctx,
        json!({"file": file.display().to_string()}),
    )
    .unwrap()
}

/// One file with every way a net is left out and a good net with coupling capacitors in both
/// node orders: each warning has its code, its count and the first net and reason; the good
/// net is stored with the coupling folded into its node, the other nets are not stored; the
/// networks `route.extract` stored for the nets the file does not cover stay, and the output
/// and a note say how many.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one file, every warning with its message, then the stored networks"
)]
fn read_spef_leaves_out_what_does_not_fit_and_keeps_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    extract(&mut ctx);
    let before = ctx.db.snapshot();
    let name_of = |d: &craft_db::Design, n: craft_core::id::NetId| d.net_name(n).to_string();
    let had: Vec<String> = before
        .design
        .parasitics
        .iter()
        .find(|p| p.rc_corner == "tt")
        .unwrap()
        .iter()
        .map(|(n, _)| name_of(&before.design, n))
        .collect();
    assert!(had.iter().any(|n| n == "r0") && had.iter().any(|n| n == "r1"));
    let f = dir.path().join("x.spef");
    let body = "\
*D_NET m3 1\n*CONN\n*I u_xor:X O\n*RES\n1 m3:1 m3:1 0\n*END\n\
*D_NET m4 0\n*END\n\
*D_NET ghost 1\n*CAP\n1 ghost:1 1\n*END\n\
*D_NET r0 1\n*CONN\n*I b0:X O\n*I f0:D I\n*I u_nor:A I\n*CAP\n\
1 b0:X 1.5\n2 r0:1 0.5\n3 u_nor:Y r0:1 0.125\n4 q[0] r0:1 0.0625\n5 r0:1 r1:1 0.03125\n\
*RES\n1 b0:X r0:1 0.5\n2 r0:1 f0:D 0.5\n3 r0:1 u_nor:A 0.5\n*END\n\
*D_NET r1 1\n*CONN\n*I b1:X O\n*I f1:D I\n*I u_nor:B I\n*CAP\n1 b1:X 1\n*END\n\
*D_NET r2 1\n*CONN\n*I b2:X O\n*CAP\n1 b3:X 1\n*END\n\
*D_NET r3 1\n*CONN\n*P nosuch I\n*I b3:X O\n*CAP\n1 b3:X 1\n*END\n\
*D_NET m1 1\n*CONN\n*I u_and:X O\n*CAP\n1 u_and:X -0.5\n*END\n";
    std::fs::write(&f, format!("{HEAD}{body}")).unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = read_spef(&mut ctx, &f);
    let all = diags(&mut ctx);
    assert_eq!(
        (
            out["nets"].as_u64(),
            out["stored"].as_u64(),
            out["skipped"].as_u64(),
            out["kept"].as_u64()
        ),
        (Some(8), Some(2), Some(6), Some(had.len() as u64 - 2)),
        "{out}"
    );
    assert_eq!(
        of(&all, "APP1429"),
        ["1 nets of the file are not in the design; the first: `ghost`"],
        "{all:?}"
    );
    assert_eq!(
        of(&all, "APP1430"),
        [
            "2 nets of the file have a pin or port that does not fit the design; the first: \
             net `r2`: the pin `b3:X` is on another net"
        ],
        "{all:?}"
    );
    assert_eq!(
        of(&all, "APP1431"),
        [
            "1 nets of the file have a value the database cannot store; the first: net `m1`: \
             a capacitance -0.5 is not a finite number of at least 0"
        ],
        "{all:?}"
    );
    assert_eq!(
        of(&all, "APP1435"),
        [
            "2 nets of the file have a network the database refuses; the first: net `m3`: \
             a resistor joins node 1 to itself"
        ],
        "{all:?}"
    );
    assert_eq!(
        of(&all, "APP1432"),
        ["3 coupling capacitors are added to the capacitance to ground of their node"],
        "{all:?}"
    );
    assert_eq!(
        of(&all, "APP1436"),
        [format!(
            "{} nets of the RC corner `tt` keep the network stored before, because the file \
             does not cover them",
            had.len() - 2
        )
        .as_str()],
        "{all:?}"
    );
    // The good net: its own capacitors and the three coupling capacitors on its node, whatever
    // the order of the two nodes.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let p = d.parasitics.iter().find(|p| p.rc_corner == "tt").unwrap();
    assert_eq!(p.len(), had.len(), "no network was added or lost");
    let net = |name: &str| {
        p.iter()
            .find(|(n, _)| name_of(d, *n) == name)
            .map(|(_, rc)| rc.clone())
            .unwrap()
    };
    let r0 = net("r0");
    let mut gnd: Vec<(bool, f64)> = r0
        .nodes
        .iter()
        .zip(&r0.gnd)
        .map(|(n, &g)| (n.pin.is_some(), g))
        .collect();
    gnd.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(
        gnd,
        [
            (false, 0.5 + 0.125 + 0.0625 + 0.03125),
            (true, 0.0),
            (true, 0.0),
            (true, 1.5)
        ]
    );
    assert_eq!(r0.res.len(), 3);
    // A net the file does not cover keeps the network of `route.extract`.
    let was = before
        .design
        .parasitics
        .iter()
        .find(|p| p.rc_corner == "tt")
        .unwrap()
        .iter()
        .find(|(n, _)| name_of(&before.design, *n) == "r2")
        .map(|(_, rc)| format!("{rc:?}"))
        .unwrap();
    assert_eq!(format!("{:?}", net("r2")), was);
}

/// A read onto a design with no stored networks keeps none and gives no note.
#[test]
fn read_spef_into_an_empty_corner_keeps_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let f = dir.path().join("x.spef");
    std::fs::write(
        &f,
        format!("{HEAD}*D_NET ghost 1\n*CAP\n1 ghost:1 1\n*END\n"),
    )
    .unwrap();
    let out = read_spef(&mut ctx, &f);
    let all = diags(&mut ctx);
    assert_eq!(
        (
            out["nets"].as_u64(),
            out["stored"].as_u64(),
            out["skipped"].as_u64(),
            out["kept"].as_u64()
        ),
        (Some(1), Some(0), Some(1), Some(0)),
        "{out}"
    );
    assert!(of(&all, "APP1436").is_empty(), "{all:?}");
    // Without a corner there is no RC corner to store for.
    let mut bare = new_ctx();
    let e = run(
        &standard(),
        "io.read_spef",
        &mut bare,
        json!({"file": f.display().to_string()}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "APP1428", "{e:?}");
}

/// A network with a loop is a stored network the timer uses: it is written as stored, with its
/// loop, and no note says otherwise. A network the timer cannot use (it splits) is written as
/// stored too, and the counts and a note say that the timer times the net with the estimate.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one design, routed and extracted once for both cases"
)]
fn write_spef_writes_the_stored_network_of_a_loop_and_of_a_network_the_timer_cannot_use() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    let plain = dir.path().join("plain.spef");
    let first = write(&mut ctx, &plain);
    assert_eq!(first["stored"], 0, "{first}");
    assert_eq!(first["unusable"], 0, "{first}");
    assert_eq!(first["estimated"], first["nets"], "{first}");
    extract(&mut ctx);
    let all_file = dir.path().join("a.spef");
    let all = write(&mut ctx, &all_file);
    assert_eq!(all["unusable"], 0, "{all}");
    assert!(all["stored"].as_u64().unwrap() > 10, "{all}");
    let _ = diags(&mut ctx);
    // A resistor more than a tree has is a loop: the timer uses the network.
    let (name, looped) = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let p = d.parasitics.iter().find(|p| p.rc_corner == "tt").unwrap();
        let (n, rc) = p.iter().find(|(_, rc)| rc.res.len() >= 2).unwrap();
        let mut broken = (**rc).clone();
        broken.res.push(broken.res[0]);
        let mut t = ctx.db.begin();
        t.set_parasitics("tt", vec![(n, broken.clone())]).unwrap();
        let _ = t.commit("loop");
        (d.net_name(n).to_string(), broken)
    };
    let loop_file = dir.path().join("loop.spef");
    let out = write(&mut ctx, &loop_file);
    assert_eq!(out["unusable"], 0, "{out}");
    assert_eq!(out["stored"], all["stored"], "{out}");
    assert_eq!(out["estimated"], all["estimated"], "{out}");
    assert_eq!(
        out["resistors"].as_u64().unwrap(),
        all["resistors"].as_u64().unwrap() + 1,
        "{out}"
    );
    let key = format!("{name}None");
    let (a, b) = (shape(&all_file), shape(&loop_file));
    assert_eq!(b[&key].1.len(), a[&key].1.len() + 1, "{name}");
    // Reading the file back keeps the loop: the net has one resistor more than a tree.
    let nodes_res = |ctx: &Ctx| {
        let snap = ctx.db.snapshot();
        let p = snap
            .design
            .parasitics
            .iter()
            .find(|p| p.rc_corner == "tt")
            .unwrap();
        let (_, rc) = p
            .iter()
            .find(|(n, _)| snap.design.net_name(*n) == name)
            .unwrap();
        (rc.nodes.len(), rc.res.len())
    };
    let (n_nodes, n_res) = nodes_res(&ctx);
    assert!(
        n_res >= n_nodes,
        "the loop: {n_nodes} nodes {n_res} resistors"
    );
    run(
        &standard(),
        "io.read_spef",
        &mut ctx,
        json!({"file": loop_file.display().to_string()}),
    )
    .unwrap();
    let _ = diags(&mut ctx);
    assert_eq!(nodes_res(&ctx).1, n_res, "the read keeps the loop");
    // Drop a resistor of the stored network: the network splits, the timer cannot use it.
    {
        let mut split = looped;
        split.res.truncate(1);
        let n = {
            let snap = ctx.db.snapshot();
            let p = snap
                .design
                .parasitics
                .iter()
                .find(|p| p.rc_corner == "tt")
                .unwrap();
            p.iter()
                .find(|(n, _)| snap.design.net_name(*n) == name)
                .unwrap()
                .0
        };
        let mut t = ctx.db.begin();
        t.set_parasitics("tt", vec![(n, split)]).unwrap();
        let _ = t.commit("split");
    }
    let file = dir.path().join("split.spef");
    let out = run(
        &standard(),
        "io.write_spef",
        &mut ctx,
        json!({"path": file.display().to_string()}),
    )
    .unwrap();
    let notes = diags(&mut ctx);
    assert_eq!(out["unusable"], 1, "{out}");
    assert_eq!(out["stored"], all["stored"], "{out}");
    assert_eq!(out["estimated"], all["estimated"], "{out}");
    assert_eq!(
        of(&notes, "APP1437"),
        [
            "1 nets have a stored network that the timer cannot use (TIM0423); the file has their stored network and the timer times them with the estimate"
        ],
        "{notes:?}"
    );
    // The stored networks have their coupling in the capacitance to ground, and the command says so.
    let told = of(&notes, "APP1495");
    assert_eq!(told.len(), 1, "{notes:?}");
    assert!(
        told[0].contains(&format!("the {} stored networks", out["stored"])),
        "{told:?}"
    );
    // The net has one resistor, the stored network, not the Steiner tree of the plain file.
    let c = shape(&file);
    assert_eq!(c[&key].1.len(), 1, "{name}");
    assert_ne!(c.get(&key), shape(&plain).get(&key), "{name}");
    assert_eq!(
        out["nets"].as_u64().unwrap(),
        out["stored"].as_u64().unwrap() + out["estimated"].as_u64().unwrap()
    );
}

/// The reference SPEF of `OpenRCX` for the routed `ibex.minimal` has coupling capacitors that
/// name a pin or port of the other net first; `io.read_spef` keeps every net of it.
#[test]
fn read_spef_stores_every_net_of_the_openrcx_reference() {
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(crate::manifest_dir()).join("../../bench/reference/ibex-routed");
    let plain = |name: &str| {
        let out = dir.path().join(name);
        let src = std::fs::File::open(root.join(format!("{name}.zst"))).unwrap();
        zstd::stream::copy_decode(
            std::io::BufReader::new(src),
            std::fs::File::create(&out).unwrap(),
        )
        .unwrap();
        out
    };
    let (netlist, def, spef) = (
        plain("netlist.v"),
        plain("routed.def"),
        plain("routed-openrcx.spef"),
    );
    let d_nets = std::fs::read(&spef)
        .unwrap()
        .split(|&b| b == b'\n')
        .filter(|l| l.starts_with(b"*D_NET"))
        .count();
    assert_eq!(d_nets, 16021);
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [netlist.display().to_string()]}),
    )
    .unwrap();
    run(
        &reg,
        "floorplan.supply_nets",
        &mut ctx,
        json!({"nets": [
            {"name": "VDD", "use": "power", "pins": ["VPWR", "VPB"]},
            {"name": "VSS", "use": "ground", "pins": ["VGND", "VNB"]},
        ]}),
    )
    .unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = read_spef(&mut ctx, &spef);
    let all = diags(&mut ctx);
    assert!(of(&all, "APP1430").is_empty(), "{:?}", of(&all, "APP1430"));
    assert!(
        of(&all, "APP1431").is_empty() && of(&all, "APP1435").is_empty(),
        "{all:?}"
    );
    assert_eq!(out["nets"], d_nets, "{out}");
    // The design names the net of an output port after the port; the DEF and so the SPEF name
    // it after the net of the DEF (`net10`). The net is found by the port in its `*CONN`.
    assert_eq!(out["skipped"], 0, "{out}");
    assert_eq!(out["stored"], 16021, "{out}");
    assert!(of(&all, "APP1429").is_empty(), "{:?}", of(&all, "APP1429"));
    assert!(of(&all, "APP1438").is_empty(), "{:?}", of(&all, "APP1438"));
}

/// A net that the design does not have by name is found by the ports in its `*CONN`; a second
/// net of the file that reaches the same net of the design is left out and named with the first.
#[test]
fn read_spef_finds_a_net_by_its_port_and_leaves_out_a_second_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    let f = dir.path().join("x.spef");
    let body = "*D_NET r0 1
*CONN
*I b0:X O
*I f0:D I
*I u_nor:A I
*CAP
1 b0:X 1.5
*END
*D_NET alias0 1
*CONN
*P q[0] O
*CAP
1 q[0] 1
*END
*D_NET alias1 1
*CONN
*P q[0] O
*CAP
1 q[0] 2
*END
*D_NET alias2 1
*CONN
*P q[0] O
*P q[1] O
*CAP
1 q[0] 2
*END
";
    std::fs::write(&f, format!("{HEAD}{body}")).unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = read_spef(&mut ctx, &f);
    let all = diags(&mut ctx);
    assert_eq!(
        (
            out["nets"].as_u64(),
            out["stored"].as_u64(),
            out["skipped"].as_u64()
        ),
        (Some(4), Some(2), Some(2)),
        "{out}"
    );
    assert_eq!(
        of(&all, "APP1429"),
        ["1 nets of the file are not in the design; the first: `alias2`"],
        "{all:?}"
    );
    assert_eq!(
        of(&all, "APP1438"),
        [
            "1 nets of the file reach a net of the design that an earlier net has; the first: `alias1` and `alias0` are one net of the design"
        ],
        "{all:?}"
    );
}

/// A SPEF names the flat design, so only the top module is looked up: the net `inner` of the
/// module below the top is not a net of the design, and a net with the name of a net of both
/// modules is the one of the top.
#[test]
fn read_spef_looks_up_the_top_module_only() {
    let dir = tempfile::tempdir().unwrap();
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let v = dir.path().join("h.v");
    std::fs::write(
        &v,
        "module sub (input a, output y);\n  wire inner;\n  \
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(inner));\n  \
         sky130_fd_sc_hd__buf_1 c (.A(inner), .X(y));\nendmodule\n\
         module top (input a, output y);\n  sub u (.a(a), .y(y));\nendmodule\n",
    )
    .unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let f = dir.path().join("x.spef");
    std::fs::write(
        &f,
        format!(
            "{HEAD}*D_NET inner 1\n*CONN\n*I b:X O\n*CAP\n1 b:X 1\n*END\n\
             *D_NET a 1\n*CONN\n*P a I\n*CAP\n1 a:1 1\n*END\n"
        ),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = read_spef(&mut ctx, &f);
    let all = diags(&mut ctx);
    assert_eq!(
        (out["stored"].as_u64(), out["skipped"].as_u64()),
        (Some(1), Some(1)),
        "{out} {all:?}"
    );
    assert_eq!(
        of(&all, "APP1429"),
        ["1 nets of the file are not in the design; the first: `inner`"],
        "{all:?}"
    );
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let p = d.parasitics.iter().find(|p| p.rc_corner == "tt").unwrap();
    let (net, _) = p.iter().next().unwrap();
    assert_eq!(Some(*d.nets.parent.get(net.raw())), d.top);
}

/// A netlist with scalars whose names hold brackets (escaped identifiers) next to buses: a
/// scalar net `x[1][req][10]`, a bus `w`, a bus `amb` and a scalar `amb[1]`, a bus `z[1][req]`
/// of one bit, a bus port `c` and a scalar port `c[0]`, a scalar port `p[2]` and an instance
/// `u[3].g`.
const BRACKETS_V: &str =
    "module top (input a, input [1:0] c, input \\c[0] , input \\p[2] , output y);
  wire \\x[1][req][10] ;
  wire [3:0] w;
  wire [3:0] amb;
  wire \\amb[1] ;
  wire [10:10] \\z[1][req] ;
  wire o6, o7;
  sky130_fd_sc_hd__buf_1 g0 (.A(a), .X(\\x[1][req][10] ));
  sky130_fd_sc_hd__buf_1 g1 (.A(\\x[1][req][10] ), .X(w[1]));
  sky130_fd_sc_hd__buf_1 g2 (.A(w[1]), .X(amb[1]));
  sky130_fd_sc_hd__buf_1 g3 (.A(amb[1]), .X(\\amb[1] ));
  sky130_fd_sc_hd__buf_1 g4 (.A(\\amb[1] ), .X(\\z[1][req] [10]));
  sky130_fd_sc_hd__buf_1 \\u[3].g (.A(\\z[1][req] [10]), .X(y));
  sky130_fd_sc_hd__buf_1 g5 (.A(c[0]), .X(o6));
  sky130_fd_sc_hd__buf_1 g6 (.A(\\c[0] ), .X(o7));
  sky130_fd_sc_hd__buf_1 g7 (.A(\\p[2] ), .X());
endmodule
";

/// The design of [`BRACKETS_V`] with a library, and the file `x.spef` with `body` after a
/// header with the bus delimiter `bus`.
fn brackets(dir: &Path, bus: &str, body: &str) -> (Ctx, std::path::PathBuf) {
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let v = dir.join("b.v");
    std::fs::write(&v, BRACKETS_V).unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let f = dir.join("x.spef");
    let head = HEAD.replace("*BUS_DELIMITER [ ]", &format!("*BUS_DELIMITER {bus}"));
    std::fs::write(&f, format!("{head}{body}")).unwrap();
    let _ = ctx.env.events.take_sorted();
    (ctx, f)
}

/// The nets of the design with a stored network in `tt`, as name and bit, sorted.
fn stored_nets(ctx: &Ctx) -> Vec<(String, Option<i32>)> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let p = d.parasitics.iter().find(|p| p.rc_corner == "tt").unwrap();
    let mut v: Vec<_> = p
        .iter()
        .map(|(n, _)| (d.net_name(n).into_owned(), d.nets.bit_of(n)))
        .collect();
    v.sort();
    v
}

/// A net the file writes as a bus bit is the scalar of the whole text when the design has no
/// such bit, and a net the file writes as a scalar with brackets is the bus bit when the design
/// has no such scalar. When the design has both, the spelling of the file decides: `amb[1]` is
/// the bus bit and `amb\[1\]` the scalar, for nets, and a port is the one on the net. Each net
/// found in the other reading is counted by one note. Instance names are compared without
/// escapes, so `u\[3\]\.g` and `u[3].g` name the same instance.
#[test]
fn read_spef_finds_a_net_by_the_bus_bit_and_by_the_scalar_of_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let body = r"*D_NET x[1][req][10] 1
*CONN
*I g0:X O
*I g1:A I
*CAP
1 g0:X 1
*END
*D_NET w\[1\] 1
*CONN
*I g1:X O
*I g2:A I
*CAP
1 g1:X 1
*END
*D_NET amb[1] 1
*CONN
*I g2:X O
*I g3:A I
*CAP
1 g2:X 1
*END
*D_NET amb\[1\] 1
*CONN
*I g3:X O
*I g4:A I
*CAP
1 g3:X 1
*END
*D_NET z\[1\]\[req\][10] 1
*CONN
*I g4:X O
*I u\[3\]\.g:A I
*CAP
1 g4:X 1
*END
*D_NET y 1
*CONN
*P y O
*I u[3].g:X O
*CAP
1 u[3].g:X 1
*END
*D_NET c[0] 1
*CONN
*P c[0] I
*I g5:A I
*CAP
1 g5:A 1
*END
*D_NET c\[0\] 1
*CONN
*P c\[0\] I
*I g6:A I
*CAP
1 g6:A 1
*END
*D_NET p[2] 1
*CONN
*P p[2] I
*I g7:A I
*CAP
1 g7:A 1
*END
";
    let (mut ctx, f) = brackets(dir.path(), "[ ]", body);
    let out = read_spef(&mut ctx, &f);
    let all = diags(&mut ctx);
    assert_eq!(
        (out["stored"].as_u64(), out["skipped"].as_u64()),
        (Some(9), Some(0)),
        "{out} {all:?}"
    );
    assert!(of(&all, "APP1429").is_empty(), "{all:?}");
    assert!(of(&all, "APP1430").is_empty(), "{all:?}");
    assert_eq!(
        of(&all, "APP1469"),
        [
            "3 nets of the file are nets of the design in the other reading of their name; \
             the first: `x[1][req][10]`, bit 10 of `x[1][req]` in the file, is the scalar net \
             `x[1][req][10]`"
        ],
        "{all:?}"
    );
    // `amb[1]` is the bus bit and `amb\[1\]` the scalar; `c[0]` is the bit of the bus `c` with
    // the bit of the bus port, `c\[0\]` the scalar `c[0]` with the scalar port.
    let s = |n: &str, b: Option<i32>| (n.to_owned(), b);
    assert_eq!(
        stored_nets(&ctx),
        [
            s("amb", Some(1)),
            s("amb[1]", None),
            s("c", Some(0)),
            s("c[0]", None),
            s("p[2]", None),
            s("w", Some(1)),
            s("x[1][req][10]", None),
            s("y", None),
            s("z[1][req]", Some(10)),
        ]
    );
}

/// The second reading of a scalar: the file writes `w\[1\]`, the design has the bus bit.
#[test]
fn read_spef_names_a_scalar_of_the_file_that_is_a_bus_bit() {
    let dir = tempfile::tempdir().unwrap();
    let body = "*D_NET w\\[1\\] 1\n*CONN\n*I g1:X O\n*CAP\n1 g1:X 1\n*END\n";
    let (mut ctx, f) = brackets(dir.path(), "[ ]", body);
    let out = read_spef(&mut ctx, &f);
    let all = diags(&mut ctx);
    assert_eq!(out["stored"].as_u64(), Some(1), "{out} {all:?}");
    assert_eq!(
        of(&all, "APP1469"),
        [
            "1 nets of the file are nets of the design in the other reading of their name; \
             the first: `w[1]`, a scalar in the file, is bit 1 of the bus `w` (read with `[]`)"
        ],
        "{all:?}"
    );
}

/// The readings take the bus delimiter of the header and then the brackets of the design: with
/// `< >`, `w<1>` is bit 1 of `w` and the port `c<1>` bit 1 of the bus port `c`, with no note;
/// bit 10 of `x[1][req]` is the scalar `x[1][req][10]` of the design, and `c[0]` (net and
/// port) is bit 0 of the bus `c` by the brackets of the design, each with the note.
#[test]
fn read_spef_reads_bus_bits_with_the_bus_delimiter_of_the_header() {
    let dir = tempfile::tempdir().unwrap();
    let body = "*D_NET w<1> 1\n*CONN\n*I g1:X O\n*CAP\n1 g1:X 1\n*END\n\
                *D_NET c<1> 1\n*CONN\n*P c<1> I\n*CAP\n1 c<1> 1\n*END\n\
                *D_NET x[1][req]<10> 1\n*CONN\n*I g0:X O\n*CAP\n1 g0:X 1\n*END\n\
                *D_NET c[0] 1\n*CONN\n*P c[0] I\n*I g5:A I\n*CAP\n1 g5:A 1\n*END\n";
    let (mut ctx, f) = brackets(dir.path(), "< >", body);
    let out = read_spef(&mut ctx, &f);
    let all = diags(&mut ctx);
    assert_eq!(
        (out["stored"].as_u64(), out["skipped"].as_u64()),
        (Some(4), Some(0)),
        "{out} {all:?}"
    );
    assert!(of(&all, "APP1429").is_empty(), "{all:?}");
    assert!(of(&all, "APP1430").is_empty(), "{all:?}");
    assert_eq!(
        of(&all, "APP1469"),
        [
            "2 nets of the file are nets of the design in the other reading of their name; \
             the first: `x[1][req]<10>`, bit 10 of `x[1][req]` in the file, is the scalar net \
             `x[1][req][10]`"
        ],
        "{all:?}"
    );
    let s = |n: &str, b: Option<i32>| (n.to_owned(), b);
    assert_eq!(
        stored_nets(&ctx),
        [
            s("c", Some(0)),
            s("c", Some(1)),
            s("w", Some(1)),
            s("x[1][req][10]", None)
        ]
    );
}

/// A port of a stored net that no single node without a pin stands for is in `*CONN` and
/// names no node; the output counts it. The net of a clock port is not timed (the clock network
/// is ideal), so the timer does not reject it and the file has the stored network.
#[test]
fn write_spef_counts_a_port_without_a_node() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    let sdc = dir.path().join("clk.sdc");
    std::fs::write(&sdc, "create_clock -name clk -period 10 [get_ports clk]\n").unwrap();
    run(
        &standard(),
        "io.read_sdc",
        &mut ctx,
        json!({"files": [sdc]}),
    )
    .unwrap();
    extract(&mut ctx);
    let first = write(&mut ctx, &dir.path().join("a.spef"));
    assert_eq!(first["ports_without_node"], 0, "{first}");
    let port_named = |file: &Path| {
        let (s, _) = sc_spef::read(&std::fs::read(file).unwrap(), "f").unwrap();
        let n = s.nets.iter().find(|n| n.name == "clk").unwrap();
        n.caps
            .iter()
            .map(|c| &c.a)
            .chain(n.res.iter().flat_map(|(a, b, _)| [a, b]))
            .any(|x| matches!(x, sc_spef::SpefNode::Port(p) if p == "clk"))
    };
    assert!(port_named(&dir.path().join("a.spef")));
    let net = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let p = d.parasitics.iter().find(|p| p.rc_corner == "tt").unwrap();
        let (n, rc) = p.iter().find(|(n, _)| &*d.net_name(n) == "clk").unwrap();
        // A second node without a pin at the place of every node without a pin, so that no
        // port is told from the node next to it.
        let mut two = (**rc).clone();
        let copies: Vec<_> = two
            .nodes
            .iter()
            .filter(|x| x.pin.is_none())
            .copied()
            .collect();
        for c in copies {
            two.nodes.push(c);
            two.gnd.push(0.0);
        }
        (n, two)
    };
    let mut t = ctx.db.begin();
    t.set_parasitics("tt", vec![net]).unwrap();
    let _ = t.commit("ambiguous port");
    let out = write(&mut ctx, &dir.path().join("b.spef"));
    assert_eq!(out["ports_without_node"], 1, "{out}");
    assert_eq!(out["unusable"], 0, "{out}");
    assert!(!port_named(&dir.path().join("b.spef")));
}

/// The SPEF file of `io.write_spef`, with the estimate and the stored networks mixed, and
/// the networks `io.read_spef` stores are the same at one thread and at four.
#[test]
fn the_spef_commands_give_the_same_result_at_one_and_four_threads() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    extract(&mut ctx);
    // Break one network, so that both sources are in the file.
    {
        let snap = ctx.db.snapshot();
        let p = snap
            .design
            .parasitics
            .iter()
            .find(|p| p.rc_corner == "tt")
            .unwrap();
        let (n, rc) = p.iter().find(|(_, rc)| rc.res.len() >= 2).unwrap();
        let mut broken = (**rc).clone();
        broken.res.push(broken.res[0]);
        let mut t = ctx.db.begin();
        t.set_parasitics("tt", vec![(n, broken)]).unwrap();
        let _ = t.commit("break");
    }
    let files: Vec<Vec<u8>> = [1, 4]
        .map(|n| {
            let f = dir.path().join(format!("t{n}.spef"));
            craft_kernel::run_at(n, || write(&mut ctx, &f)).unwrap();
            std::fs::read(&f).unwrap()
        })
        .into();
    assert_eq!(files[0], files[1]);
    let first = dir.path().join("t1.spef");
    let stored: Vec<String> = [1, 4]
        .map(|n| {
            let other = tempfile::tempdir().unwrap();
            let mut fresh = placed(other.path());
            craft_kernel::run_at(n, || read_spef(&mut fresh, &first)).unwrap();
            let snap = fresh.db.snapshot();
            let p = snap
                .design
                .parasitics
                .iter()
                .find(|p| p.rc_corner == "tt")
                .unwrap();
            format!("{:?}", p.iter().collect::<Vec<_>>())
        })
        .into();
    assert_eq!(stored[0], stored[1]);
}

/// A wire model that answers the same everywhere but for the gaps.
struct Flat;

impl sc_extract::WireModel for Flat {
    fn reach_um(&self, _: u8) -> f64 {
        2.0
    }
    fn next_reach(&self, _: &sc_extract::Line, _: &mut sc_extract::Scratch) -> [[f64; 2]; 2] {
        [[0.0; 2]; 2]
    }
    fn capacitance(
        &self,
        line: &sc_extract::Line,
        _: &sc_extract::Around<'_>,
        _: &mut sc_extract::Scratch,
    ) -> Result<sc_extract::WireCap, sc_extract::NoAnswer> {
        let side = |n: Option<sc_extract::Neighbour>| n.map_or(0.0, |n| 0.01 / n.gap_um);
        Ok(sc_extract::WireCap {
            nearest: [false; 2],
            left: side(line.left),
            right: side(line.right),
            below: sc_extract::LayerCap {
                ground: 0.05,
                ..sc_extract::LayerCap::default()
            },
            above: sc_extract::LayerCap::default(),
        })
    }
    fn tip(
        &self,
        _: &sc_extract::Line,
        _: &sc_extract::Tip<'_>,
        _: &mut sc_extract::Scratch,
    ) -> Result<sc_extract::WireCap, sc_extract::NoAnswer> {
        Ok(sc_extract::WireCap {
            below: sc_extract::LayerCap {
                ground: 0.004,
                ..sc_extract::LayerCap::default()
            },
            ..sc_extract::WireCap::default()
        })
    }
    fn wire_res(&self, _: &sc_extract::Line, _: f64) -> Result<f64, sc_extract::NoAnswer> {
        Ok(0.001)
    }
    fn past(&self, _: u8) -> Result<sc_extract::Past, sc_extract::NoAnswer> {
        Ok(sc_extract::Past {
            reach_um: 0.05,
            least_gap_um: 0.0,
        })
    }
    fn via_res(&self, _: &sc_extract::ViaCut, _: f64) -> Result<f64, sc_extract::NoAnswer> {
        Ok(0.01)
    }
}

/// The extraction with [`Flat`], with the couplings by node.
fn flat(snap: &craft_db::Snapshot) -> sc_extract::Extraction {
    let layers = snap.design.libs.as_ref().unwrap().layers();
    let metal_of = |l: craft_core::id::LayerId| {
        let routing = |l: &craft_db::library::model::Layer| {
            l.kind == craft_db::library::model::LayerKind::Routing
        };
        let below = layers[..l.index()].iter().filter(|l| routing(l)).count();
        routing(&layers[l.index()]).then(|| u8::try_from(below + 1).unwrap())
    };
    let job = craft_kernel::Job::new(None);
    sc_extract::extract_model(
        snap,
        &sc_extract::ModelOf::new(&Flat, 25.0),
        &metal_of,
        &|_| None,
        sc_extract::Keep::Nodes,
        &job,
    )
    .unwrap()
}

/// The networks of a wire model with their coupling capacitors go through the SPEF writer: the
/// file has each capacitor in both nets, with the value and the node of the other net.
#[test]
fn coupled_networks_are_written_as_spef() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = routed(dir.path());
    let snap = ctx.db.snapshot();
    let e = flat(&snap);
    assert!(
        e.coverage.iter().all(|c| c.no_cap_um == 0.0),
        "{:?}",
        e.coverage
    );
    let nets = e.coupled().unwrap();
    let refs: Vec<_> = nets.iter().map(|(n, rc)| (*n, rc)).collect();
    let written = sc_cmd_io::spef_nets(&snap.design, &refs).unwrap();
    let ports = written.iter().flat_map(|w| w.ports.clone()).collect();
    let written: Vec<sc_spef::SpefNet> = written.into_iter().map(|w| w.net).collect();
    let header = sc_spef::SpefHeader {
        design: "top".to_owned(),
        name_map: false,
        ports,
    };
    let text = sc_spef::write_spef_string(&header, &written).unwrap();
    let (read, notes) = sc_spef::read(text.as_bytes(), "coupled").unwrap();
    assert!(
        notes
            .iter()
            .all(|n| n.severity() != craft_api::diag::Severity::Error),
        "{notes:?}"
    );
    let coupled = |s: &[sc_spef::SpefNet]| -> Vec<u64> {
        let mut v: Vec<u64> = s
            .iter()
            .flat_map(|n| &n.caps)
            .filter(|c| c.b.is_some())
            .map(|c| c.ff.to_bits())
            .collect();
        v.sort_unstable();
        v
    };
    let caps = coupled(&read.nets);
    assert!(caps.len() > 20, "{}", caps.len());
    assert_eq!(caps, coupled(&written));
    // Each value is there for both nets, and they add up to the pairs of signal nets.
    assert!(caps.chunks(2).all(|c| c[0] == c[1]), "{caps:?}");
    let sum: f64 = caps.iter().map(|&b| f64::from_bits(b)).sum();
    let signal = |n| nets.binary_search_by_key(&n, |x| x.0).is_ok();
    let want: f64 = e
        .pairs()
        .unwrap()
        .iter()
        .filter(|p| signal(p.a) && signal(p.b))
        .map(|p| p.ff)
        .sum();
    assert!((sum - 2.0 * want).abs() < 1e-6, "{sum} {want}");

    // A partner that is not among the networks to write is an error, not a lost capacitor.
    let one = refs.iter().find(|(_, rc)| !rc.couple.is_empty()).unwrap();
    let e = sc_cmd_io::spef_nets(&snap.design, &[*one]).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert!(
        e.message.contains("a node that is not in the networks"),
        "{}",
        e.message
    );
}

/// Net by net the file has the bytes of all networks at once, at any number of threads and whatever the nets count, and an
/// error in the middle names its net and leaves no file.
#[test]
fn a_spef_file_is_written_net_by_net() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = routed(dir.path());
    let snap = ctx.db.snapshot();
    let (d, e) = (&snap.design, flat(&snap));
    let all = e.coupled().unwrap();
    let refs: Vec<_> = all.iter().map(|(n, rc)| (*n, rc)).collect();
    let written = sc_cmd_io::spef_nets(d, &refs).unwrap();
    let ports: BTreeMap<_, _> = written.iter().flat_map(|w| w.ports.clone()).collect();
    let header = sc_spef::SpefHeader {
        design: "top".to_owned(),
        name_map: false,
        ports: ports.into_iter().collect(),
    };
    let written: Vec<sc_spef::SpefNet> = written.into_iter().map(|w| w.net).collect();
    let want = sc_spef::write_spef_string(&header, &written).unwrap();
    assert!(!header.ports.is_empty() && written.len() > 10);

    let coupled = e.coupled_nets().unwrap();
    let nodes: Vec<_> = e.nets.iter().map(|n| (n.net, &n.rc.nodes[..])).collect();
    let names = sc_cmd_io::SpefNets::new(d, &nodes).unwrap();
    let job = craft_kernel::Job::new(None);
    let out = tempfile::tempdir().unwrap();
    let path = out.path().join("a.spef");
    let to = path.to_str().unwrap();
    for threads in [1, 3, 8] {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        // All nets in one batch, a few in each, and each by itself with its capacitors in parts.
        for cost in [1, 1 << 16, u64::MAX / 2] {
            let rc = |i| coupled.net(i);
            pool.install(|| sc_cmd_io::write_spef_nets(to, "top", &names, |_| cost, rc, &job))
                .unwrap();
            let got = std::fs::read_to_string(&path).unwrap();
            assert!(got == want, "{threads} threads, cost {cost}");
        }
    }
    std::fs::remove_file(&path).unwrap();

    // A number that is none, in the middle: with each net by itself the file has a part by then.
    let bad = written.len() / 2;
    let rc = |i| {
        let mut rc = coupled.net(i);
        if i == bad {
            rc.gnd[0] = f64::NAN;
        }
        rc
    };
    let d = sc_cmd_io::write_spef_nets(to, "top", &names, |_| u64::MAX / 2, rc, &job).unwrap_err();
    assert_eq!(d.code().as_str(), "SPF0002");
    let name = &written[bad].name;
    assert!(d.message.contains(&format!("net {name:?}")), "{d:?}");
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);

    // A disk without space.
    let rc = |i| coupled.net(i);
    let d = sc_cmd_io::write_spef_nets("/dev/full", "top", &names, |_| 1, rc, &job).unwrap_err();
    assert_eq!(d.code().as_str(), "IO0002");
    assert!(
        d.message.starts_with("cannot write /dev/full at net "),
        "{d:?}"
    );
}

/// What the file has no value for is counted, and a warning says it. The made-up file has cuts of other sizes than those of
/// the vias here.
fn lacks_are_counted(out: &serde_json::Value, told: &str) {
    let lacks = |key: &str| out["model"][key].as_u64().unwrap();
    for (key, code) in [
        ("no_cap_ends", "EXT0124"),
        ("no_past_ends", "EXT0138"),
        ("no_ahead_ends", "EXT0133"),
        ("no_cap_cuts", "EXT0131"),
        ("too_small_nets", "EXT0137"),
    ] {
        assert_eq!(lacks(key) > 0, told.contains(code), "{key}: {out} {told}");
    }
    assert!(lacks("no_cap_cuts") > 0, "{out}");
    assert!(lacks("too_small_nets") > 0, "{out}");
}

/// `route.extract` with a model file: the stored networks are the folded ones, and the files have
/// the couplings that the database does not store.
#[test]
fn route_extract_takes_a_model_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    let reg = standard();
    let file = |n: &str| dir.path().join(n).display().to_string();
    // The layers of the file have other names than those of the library.
    let names: Vec<String> = {
        let snap = ctx.db.snapshot();
        let layers = snap.design.libs.as_ref().unwrap().layers();
        layers
            .iter()
            .filter(|l| l.kind == craft_db::library::model::LayerKind::Routing)
            .map(|l| l.name.clone())
            .collect()
    };
    let other: Vec<String> = names.iter().map(|n| format!("{n}_x")).collect();
    let refs: Vec<&str> = other.iter().map(String::as_str).collect();
    let mut content = sc_rckit::testing::content(&refs, sc_rckit::testing::Second::Plates);
    content.incomplete = Some("one layer has no ends".to_owned());
    let bytes = sc_rckit::testing::bytes(content);
    std::fs::write(file("m.json"), bytes).unwrap();
    let map: Vec<String> = names.iter().map(|n| format!("{n}={n}_x")).collect();

    let good =
        json!({"model": file("m.json"), "model_corner": "test", "temp_c": 25.0, "layer_map": map});
    let mut all = good.clone();
    for (key, name) in [("nets", "n.tsv"), ("coupling", "c.tsv"), ("spef", "c.spef")] {
        all[key] = json!(file(name));
    }
    let out = run(&reg, "route.extract", &mut ctx, all).unwrap();
    let told = format!("{:?}", ctx.env.events.take_sorted());
    // What the reader says about the file is told here too, not only when a library is built with it.
    assert!(
        told.contains("RCM0203") && told.contains("one layer has no ends"),
        "{told}"
    );
    let number = |v: &serde_json::Value| v.as_f64().unwrap();
    let (total, coupling) = (
        number(&out["ground_ff"]),
        number(&out["model"]["coupling_ff"]),
    );
    assert!(coupling > 0.0 && total > coupling, "{out}");
    assert!(number(&out["model"]["length_um"]) > 100.0, "{out}");
    lacks_are_counted(&out, &told);

    // One line per net, whose sums are those of the output, and the stored network has the total.
    let snap = ctx.db.snapshot();
    let stored = snap
        .design
        .parasitics
        .iter()
        .find(|p| p.rc_corner == "tt")
        .unwrap();
    let text = std::fs::read_to_string(file("n.tsv")).unwrap();
    let mut lines = text.lines();
    assert_eq!(
        lines.next(),
        Some("net\tground_ff\tcoupling_ff\ttotal_ff\tres_kohm")
    );
    let rows: Vec<Vec<f64>> = lines
        .map(|l| l.split('\t').skip(1).map(|v| v.parse().unwrap()).collect())
        .collect();
    assert_eq!(rows.len(), stored.len());
    let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-6 * b.abs().max(1.0), "{a} {b}");
    for (row, (_, rc)) in rows.iter().zip(stored.iter()) {
        close(row[0] + row[1], row[2]);
        close(rc.gnd.iter().sum(), row[2]);
        close(rc.res.iter().map(|r| r.2).sum(), row[3]);
    }
    close(rows.iter().map(|r| r[1]).sum(), coupling);
    close(rows.iter().map(|r| r[2]).sum(), total);

    // The SPEF file has each capacitor of a pair in both nets. A net without a network, such as the
    // supply that the pins of the cells are on, is ground there.
    let extracted: std::collections::BTreeSet<&str> = text
        .lines()
        .skip(1)
        .filter_map(|l| l.split('\t').next())
        .collect();
    let pairs = std::fs::read_to_string(file("c.tsv")).unwrap();
    let want: f64 = pairs
        .lines()
        .skip(1)
        .filter(|l| l.split('\t').take(2).all(|n| extracted.contains(n)))
        .map(|l| l.rsplit('\t').next().unwrap().parse::<f64>().unwrap())
        .sum();
    let (spef, _) = sc_spef::read(&std::fs::read(file("c.spef")).unwrap(), "c").unwrap();
    assert_eq!(spef.nets.len(), rows.len());
    let caps = spef
        .nets
        .iter()
        .flat_map(|n| &n.caps)
        .filter(|c| c.b.is_some());
    let sum: f64 = caps.map(|c| c.ff).sum();
    assert!(sum > 0.0);
    close(sum, 2.0 * want);

    // Without the map no layer has its name, and a damaged file is refused.
    let mut bad = good.clone();
    bad.as_object_mut().unwrap().remove("layer_map");
    let e = run(&reg, "route.extract", &mut ctx, bad).unwrap_err();
    assert_eq!(e.code().as_str(), "EXT0004");
    assert!(e.message.contains(&names[0]), "{}", e.message);
    std::fs::write(file("m.json"), b"{").unwrap();
    let e = run(&reg, "route.extract", &mut ctx, good).unwrap_err();
    assert_eq!(e.code().as_str(), "RCM0101", "{e:?}");
}

/// The library of the tests built again with the made-up model as the source of its wire data.
fn sclib_with_model(dir: &Path, temp_c: f64) -> String {
    let (lib, _, _) =
        craft_db::library::decode(&std::fs::read(sclib(&standard())).unwrap()).unwrap();
    let names: Vec<&str> = lib
        .layers
        .iter()
        .filter(|l| l.kind == craft_db::library::model::LayerKind::Routing)
        .map(|l| l.name.as_str())
        .collect();
    let content = sc_rckit::testing::content(&names, sc_rckit::testing::Second::Plates);
    let bytes = sc_rckit::testing::bytes(content);
    std::fs::write(dir.join("kit.json"), bytes).unwrap();
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let out = dir
        .join(format!("with_model_{temp_c}.sclib"))
        .display()
        .to_string();
    run(
        &standard(),
        "lib.build",
        &mut new_ctx(),
        json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "rc_model": {
                "file": dir.join("kit.json"), "corner": "test", "temp_c": temp_c, "track_fill": 0.5
            },
            "out": out,
        }),
    )
    .unwrap();
    out
}

/// The rates of the global route are those of the model at the fill of each tile.
fn rates_are_those_of_the_model(ctx: &Ctx) {
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let rc = libs.rc_model().unwrap();
    let g = snap
        .design
        .ext::<sc_route::groute::Groute>(&sc_route::groute::GROUTE)
        .unwrap();
    let data = sc_app::wire_table::WireData::Model(rc);
    let inp = sc_app::wire_table::inputs(&snap, g, data, &ctx.env.job).unwrap();
    let field = inp.field();
    let dbu = f64::from(libs.dbu_per_micron());
    let stack = rc.stack(libs.layers(), dbu).unwrap();
    let design = stack.design(rc);
    let mut seen = 0;
    for (l, lr) in inp.layers.iter().enumerate() {
        let (o, m) = (&inp.occ[l], lr.metal - 1);
        assert!(
            (lr.r_kohm_per_um - libs.layers()[inp.positions[l]].r_kohm_per_um.unwrap()).abs()
                < 1e-15
        );
        for t in 0..o.tracks.len() {
            let n = f64::from(o.tracks[t]);
            if o.signal[t] == 0.0 || n <= 1.0 {
                continue;
            }
            let cover = [m.checked_sub(1), Some(m + 1)].map(|k| {
                let at = k.and_then(|k| inp.layers.iter().position(|x| x.metal == k + 1));
                at.map_or(0.0, |j| {
                    let o = &inp.occ[j];
                    let n = f64::from(o.tracks[t]).max(1.0);
                    let share = |x: f32| (f64::from(x) / n).clamp(0.0, 1.0);
                    1.0 - (1.0 - share(o.signal[t])) * (1.0 - share(o.supply[t]))
                })
            });
            let others = f64::from(o.supply[t]) + (f64::from(o.signal[t]) - 1.0).max(0.0);
            let want = design.capacitance(m, others / (n - 1.0), cover).unwrap();
            let got = field.c_per_um(l, u32::try_from(t).unwrap());
            assert!((got / want - 1.0).abs() < 0.01, "{l} {t}: {got} {want}");
            seen += 1;
        }
    }
    assert!(seen > 10, "{seen}");
}

/// A library with a model is the one source: the extraction, the estimate from the global route and
/// that from the Steiner trees take it, and another source is refused.
///
/// Breaks when a command reads another value, or the temperature or the layers of the build are lost
/// on the way.
#[test]
fn every_reader_takes_the_model_of_the_library() {
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib_with_model(dir.path(), 35.0);
    let reg = standard();
    let file = |n: &str| dir.path().join(n).display().to_string();
    let mut ctx = placed_with(dir.path(), &lib);

    // The estimate of a placed design has the values of two layers of the library, which are those
    // of the model.
    let out = write(&mut ctx, &dir.path().join("steiner.spef"));
    let unit = |ctx: &Ctx, n: &str| {
        let snap = ctx.db.snapshot();
        let layers = snap.design.libs.as_ref().unwrap().layers();
        let l = layers.iter().find(|l| l.name == n).unwrap();
        (l.r_kohm_per_um.unwrap(), l.c_ff_per_um.unwrap())
    };
    // BULK over the width of met1 and the thickness, ten degrees above the nominal temperature.
    let (r, c) = unit(&ctx, "met1");
    assert!((r / (1.1 * 0.002 / (0.14 * 0.2)) - 1.0).abs() < 1e-9, "{r}");
    assert!(c > 0.0, "{out}");
    let (wk, tk) = (
        sc_timing::WireKnobs::default(),
        sc_timing::TimingKnobs::default(),
    );
    {
        let snap = ctx.db.snapshot();
        let libs = snap.design.libs.as_deref().unwrap();
        let w = sc_timing::para::wire_ctx(libs, &tk, &wk).unwrap();
        assert_eq!(w.unit.h, (r, c));
    }

    let mut ctx = routed_in(ctx);
    rates_are_those_of_the_model(&ctx);

    // The extraction is that of the file with the same choices.
    let text = |p: &str| std::fs::read_to_string(p).unwrap();
    let all = |tag: &str| json!({"nets": file(&format!("{tag}.tsv")), "spef": file(&format!("{tag}.spef"))});
    let out = run(&reg, "route.extract", &mut ctx, all("lib")).unwrap();
    assert!(out["ground_ff"].as_f64().unwrap() > 0.0, "{out}");
    assert_eq!(out["model"]["no_cap_um"].as_f64(), Some(0.0), "{out}");
    // The same library without its model, so that the route is the same.
    let (mut stripped, hash, meta) =
        craft_db::library::decode(&std::fs::read(&lib).unwrap()).unwrap();
    stripped.rc_model = None;
    let bytes = craft_db::library::encode(&stripped, hash, &meta).unwrap();
    std::fs::write(file("stripped.sclib"), bytes).unwrap();
    let mut plain = routed_in(placed_with(dir.path(), &file("stripped.sclib")));
    let mut p = all("file");
    for (k, v) in [
        ("model", json!(file("kit.json"))),
        ("model_corner", json!("test")),
        ("temp_c", json!(35.0)),
    ] {
        p[k] = v;
    }
    run(&reg, "route.extract", &mut plain, p).unwrap();
    assert_eq!(text(&file("lib.tsv")), text(&file("file.tsv")));
    assert_eq!(text(&file("lib.spef")), text(&file("file.spef")));

    // Another corner that reads the same parasitics, with a library that has no model.
    let libs = json!({"corner": "tt", "sclib": [lib], "corners": [
        {"name": "hot", "sclib": [file("stripped.sclib")], "rc": "tt"}
    ]});
    let mut two = placed_on(dir.path(), libs);
    let e = run(&reg, "route.extract", &mut two, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1494", "{}", e.message);
    assert!(
        e.message.contains("`tt` and `hot` read the parasitics"),
        "{}",
        e.message
    );

    // No second source.
    for (id, p, named) in [
        ("route.extract", json!({"rules": path(RULES)}), "rules"),
        (
            "route.extract",
            json!({"model": file("kit.json"), "temp_c": 25.0}),
            "model, temp_c",
        ),
        (
            "route.repair_setup",
            json!({"rules": path(RULES), "max_rounds": 1}),
            "rules",
        ),
    ] {
        let e = run(&reg, id, &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1493", "{id}: {}", e.message);
        assert!(
            e.message.ends_with(&format!("refused: {named}")),
            "{}",
            e.message
        );
    }
}

/// Libraries of one model at two temperatures are two corners of a design. Breaks when the second one is refused,
/// or its networks have the resistance of the first.
#[test]
fn two_temperatures_of_a_model_are_two_corners() {
    let dir = tempfile::tempdir().unwrap();
    let [cold, hot] = [35.0, 85.0].map(|t| sclib_with_model(dir.path(), t));
    let libs = json!({"corner": "cold", "sclib": [cold], "corners": [
        {"name": "hot", "sclib": [hot], "rc": "hot"}
    ]});
    let mut ctx = routed_in(placed_on(dir.path(), libs));
    let mut sums = |rc_corner: &str| {
        let file = dir.path().join(format!("{rc_corner}.tsv"));
        let p = json!({"rc_corner": rc_corner, "nets": file});
        run(&standard(), "route.extract", &mut ctx, p).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let of = |column: usize| -> f64 {
            let rows = text.lines().skip(1);
            rows.map(|l| l.split('\t').nth(column).unwrap().parse::<f64>().unwrap())
                .sum()
        };
        [of(3), of(4)]
    };
    let [cold, hot] = ["cold", "hot"].map(&mut sums);
    assert!(cold[1] > 0.0);
    assert!((hot[0] / cold[0] - 1.0).abs() < 1e-9, "{cold:?} {hot:?}");
    // A hundredth more per degree from 25 degrees on.
    assert!(
        (hot[1] / cold[1] - 1.6 / 1.1).abs() < 1e-6,
        "{cold:?} {hot:?}"
    );
}
