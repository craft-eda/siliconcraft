//! Tests of the routability score: hand grids, hand files, hand numbers.

#![allow(clippy::unwrap_used, reason = "test code")]

use super::run::{Inputs, RouteOptions, assemble, kept_rows, kept_toml, parse_region};
use super::*;

fn place(nx: usize, ny: usize, tile: i64) -> Place {
    Place {
        nx,
        ny,
        tile_dbu: tile,
        dbu_per_um: 1000,
        area: vec![0.0; nx * ny],
        pins: vec![0.0; nx * ny],
        rudy: vec![0.0; nx * ny],
    }
}

/// One layer, every `GCell` with `free` DBU of free track and `dem(x, y)` DBU of wire.
fn provider(nx: usize, ny: usize, free: f64, dem: impl Fn(usize, usize) -> f64) -> Provider {
    let mut d = Vec::new();
    for y in 0..ny {
        for x in 0..nx {
            d.push(dem(x, y));
        }
    }
    Provider {
        id: "route.global".to_owned(),
        layers: vec!["met1".to_owned()],
        free: vec![vec![free; nx * ny]],
        dem: vec![d],
    }
}

fn band_counts(pl: &Place, p: &Provider, k: usize) -> [u64; 5] {
    let s = WinSums::new(pl, p);
    let u = window_use(pl, &s, k);
    by_band(&u, &vec![0.0; u.len()], &vec![true; u.len()]).0
}

/// A 34 x 34 grid: columns 0 to 16 use 0.9, the others 0.1. The window of radius 8 is clipped at
/// the die; the use of a column x is worked out by hand from the columns it covers:
/// x = 0 to 9 at least 0.85 (x = 9 covers 16 columns of 0.9 and one of 0.1: 0.853), x = 10 0.806,
/// x = 11 and 12 0.759 and 0.712, x = 13 and 14 0.665 and 0.618, x = 15 up to 33 below 0.6.
#[test]
fn bands_on_a_hand_grid_for_both_windows() {
    let pl = place(34, 34, 1000);
    let p = provider(34, 34, 100.0, |x, _| if x < 17 { 90.0 } else { 10.0 });
    assert_eq!(
        band_counts(&pl, &p, 8),
        [19 * 34, 2 * 34, 2 * 34, 34, 10 * 34]
    );
    // 3 x 3: x = 0 to 15 see only 0.9, x = 16 sees two columns of 0.9 and one of 0.1 (0.633),
    // x = 17 on at most 0.367.
    assert_eq!(band_counts(&pl, &p, 1), [17 * 34, 34, 0, 0, 16 * 34]);
}

/// The control of the test above: with every window shifted by one `GCell` the counts differ, so
/// the test sees a shift.
#[test]
fn a_shifted_window_changes_the_counts() {
    let pl = place(34, 34, 1000);
    let p = provider(34, 34, 100.0, |x, _| if x < 17 { 90.0 } else { 10.0 });
    let s = WinSums::new(&pl, &p);
    let mut shifted = [0_u64; 5];
    for y in 0..34 {
        for x in 0..34 {
            let (d, _) = s.dem.win((x + 1).min(33), y, 8);
            let (f, _) = s.free.win((x + 1).min(33), y, 8);
            shifted[band_of(d / f)] += 1;
        }
    }
    assert_ne!(shifted, band_counts(&pl, &p, 8));
}

#[test]
fn the_window_sum_is_clipped_at_the_die() {
    let v: Vec<f64> = (0..9).map(f64::from).collect();
    let s = Psum::new(3, 3, &v);
    assert_eq!(s.win(0, 0, 1), (0.0 + 1.0 + 3.0 + 4.0, 4));
    assert_eq!(s.win(1, 1, 1), (36.0, 9));
    assert_eq!(s.win(2, 1, 0), (5.0, 1));
}

#[test]
fn use_per_layer_and_ace_on_a_hand_distribution() {
    // 200 GCells with use i / 200 (free 200, demand i).
    let n = 200;
    let p = Provider {
        id: "t".to_owned(),
        layers: vec!["met1".to_owned()],
        free: vec![vec![200.0; n]],
        dem: vec![(0..n).map(|i| i as f64).collect()],
    };
    let s = provider_score(&p, n);
    let l = &s.layers[0];
    assert!((l.mean - 19900.0 / 40000.0).abs() < 1e-12);
    assert_eq!(l.p95, 189.0 / 200.0);
    assert_eq!(l.peak, 199.0 / 200.0);
    // The top 0.5 % of 200 is one GCell, 1 % two, 2 % four, 5 % ten.
    let top = |k: usize| (0..k).map(|j| (199 - j) as f64 / 200.0).sum::<f64>() / k as f64;
    for (got, k) in s.ace.iter().zip([1, 2, 4, 10]) {
        assert!((got - top(k)).abs() < 1e-12, "{got} {k}");
    }
}

const VIOL: &str = "code\trule\tlayer\txlo\tylo\txhi\tyhi\towners\n\
DRC0001\tshort\tmet1\t900\t900\t1100\t1100\ta b\n\
DRC0006\tmetal_spacing\tmet2\t3100\t50\t3200\t90\tVPWR n7\n\
DRC0001\tshort\tmet1\t3999\t3999\t4000\t4000\tc d\n";
const ANAT: &str =
    "pin_gap\tcell\n0\tsky130_fd_sc_hd__nand2_1\n\t\n250\tsky130_fd_sc_hd__a21oi_1\n";

/// Markers land in the `GCell` of their lower-left corner, whatever their centre: the first has
/// its centre at (1000, 1000), in `GCell` (1, 1), and its corner in (0, 0). The third lies at the
/// last unit of the die, in `GCell` (3, 3).
#[test]
fn markers_are_binned_by_their_lower_left_corner() {
    let pl = place(4, 4, 1000);
    let v = parse_violations(VIOL, Some(ANAT)).unwrap();
    assert_eq!(v.len(), 3);
    assert_eq!(
        (
            v[0].rule.as_str(),
            v[0].layer.as_str(),
            v[0].pin_gap,
            v[0].power
        ),
        ("short", "met1", Some(0), false)
    );
    assert_eq!(v[1].cell, None);
    assert!(v[1].power, "VPWR among the owners");
    assert_eq!(v[2].cell.as_deref(), Some("sky130_fd_sc_hd__a21oi_1"));
    let g = per_gcell(&pl, &v);
    let mut want = vec![0.0; 16];
    want[0] = 1.0; // (0, 0)
    want[3] = 1.0; // (3, 0)
    want[15] = 1.0; // (3, 3)
    assert_eq!(g, want);
    // The class and the layer stay with the count.
    let c = by_class_layer(&pl, &v, &[true; 16], 200);
    assert_eq!(
        c.iter()
            .map(|x| (x.rule.as_str(), x.layer.as_str(), x.count))
            .collect::<Vec<_>>(),
        [("short", "met1", 2), ("metal_spacing", "met2", 1)]
    );
}

#[test]
fn the_anatomy_file_must_match_the_violations() {
    assert!(parse_violations(VIOL, Some("pin_gap\tcell\n0\tx\n")).is_err());
    assert!(parse_violations(VIOL, Some("gap\tcell\n")).is_err());
    let long = format!("{ANAT}1\ty\n");
    assert!(parse_violations(VIOL, Some(&long)).is_err());
    assert!(parse_violations("rule\n", None).is_err());
}

fn short_at(gap: Option<i64>) -> Viol {
    Viol {
        rule: "short".to_owned(),
        layer: "met1".to_owned(),
        lo: [0, 0],
        hi: [10, 10],
        power: false,
        pin_gap: gap,
        cell: None,
    }
}

/// A short that touches a pin shape is "on pin"; one 0.2 um away is "near" and one 0.25 um away
/// is neither (the constant is `NEAR_PIN_UM`, 0.2 um of the notes, at 1000 DBU per um).
#[test]
fn anatomy_counts_touching_and_near_pins() {
    let pl = place(1, 1, 1000);
    let v = [
        short_at(Some(0)),
        short_at(Some(200)),
        short_at(Some(250)),
        short_at(None),
    ];
    let near = (NEAR_PIN_UM * 1000.0).round() as i64;
    assert_eq!(near, 200);
    let c = by_class_layer(&pl, &v, &[true], near);
    assert_eq!(c.len(), 1);
    assert_eq!((c[0].touch_pin, c[0].near_pin), (0.25, 0.5));
}

fn row(band: &str, kept: f64) -> String {
    format!(
        "[[row]]\nband = \"{band}\"\nkept = {kept}\ndesign = \"d\"\ncommit = \"c\"\niterations = 5\nsource = \"s\"\n"
    )
}

#[test]
fn the_predicted_residual_is_the_rate_per_band_times_the_kept_share() {
    let t = KeptTable::parse(&(row("lt0.6", 0.01) + &row("0.6-0.7", 0.2))).unwrap();
    let (by, total) = predicted_residual(&[100.0, 50.0, 0.0, 0.0, 0.0], &t).unwrap();
    assert_eq!(by, [1.0, 10.0, 0.0, 0.0, 0.0]);
    assert_eq!(total, 11.0);
    // A band with violations and no row is an error that names the band.
    let e = predicted_residual(&[100.0, 50.0, 3.0, 0.0, 0.0], &t).unwrap_err();
    assert!(format!("{e:#}").contains("0.7-0.8"), "{e:#}");
    assert!(KeptTable::parse(&row("x", 0.1)).is_err());
}

#[test]
fn the_committed_data_files_parse() {
    let env = include_str!("../../../../bench/reference/route-envelope.toml");
    let e = Envelope::parse(env).unwrap();
    assert!(e.w117["rudy"] > 3.0 && e.w3["rudy"] > e.w117["rudy"]);
    let kept = include_str!("../../../../bench/reference/route-kept-share.toml");
    let t = KeptTable::parse(kept).unwrap();
    for b in 0..5 {
        assert!(t.kept(b).unwrap() > 0.0, "{b}");
    }
}

const MAP: &str = "# a comment\n# another\ncolumn\trow\tx\ty\tdemand\tcapacity\tmet1\tmet2\tmet1.demand\tmet2.demand\n\
0\t0\t0\t0\t70\t900\t256\t512\t30\t40\n\
1\t0\t100\t0\t0\t900\t0\t256\t0\t0\n";

#[test]
fn a_tile_map_with_layer_demand_is_read() {
    let m = parse_tile_map(MAP).unwrap();
    assert_eq!((m.nx, m.ny, m.tile_dbu), (2, 1, 100));
    assert_eq!(m.layers, ["met1", "met2"]);
    assert_eq!(m.free, vec![vec![256, 0], vec![512, 256]]);
    assert_eq!(m.dem, vec![vec![30, 0], vec![40, 0]]);
    let p = Provider::of_layers("t", &m).unwrap();
    // One track of 100 DBU on met1 in the first tile.
    assert_eq!(p.free[0], [100.0, 0.0]);
    assert_eq!(p.free[1], [200.0, 100.0]);
}

#[test]
fn a_congestion_map_has_no_layer_demand() {
    let text = "column\trow\tx\ty\tdemand\tcapacity\tmet1\tmet2\n0\t0\t0\t0\t65536\t5\t256\t256\n1\t0\t100\t0\t0\t0\t0\t0\n";
    let m = parse_tile_map(text).unwrap();
    assert_eq!(m.dem.len(), 0);
    assert!(Provider::of_layers("t", &m).is_err());
    let p = Provider::of_rudy("place.rudy", &m);
    assert_eq!(p.dem[0], [1.0, 0.0]);
    assert_eq!(p.free[0], [200.0, 0.0]);
    assert!(parse_tile_map("column\trow\n").is_err());
    assert!(parse_tile_map("column\trow\tx\ty\tdemand\tcapacity\tm\n0\t0\t0\t0\t1\t1\n").is_err());
}

#[test]
fn a_rudy_map_is_read() {
    let t = "# c\ncolumn\trow\tx\ty\tdemand\tcell_area\tpins\n0\t0\t0\t0\t131072\t50\t3\n1\t0\t10\t0\t0\t7\t1\n";
    let r = parse_rudy_map(t).unwrap();
    assert_eq!((r.nx, r.ny), (2, 1));
    assert_eq!((r.rudy[0], r.area[1], r.pins[0]), (131_072, 7, 3));
    let pl = Place::new(&r, 10, 1000);
    assert_eq!(pl.rudy[0], 2.0);
    assert!(parse_rudy_map("column\trow\n").is_err());
}

#[test]
fn lef_sizes_and_def_components_are_read() {
    let lef = "MACRO a\n  SIZE 1 BY 2 ;\nEND a\nMACRO b\n  SIZE 3 BY 4 ;\nEND b\n";
    let sizes = lef_sizes(lef);
    assert_eq!(sizes["a"], [1.0, 2.0]);
    let def = "UNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 3 ;\n - u1 a + PLACED ( 1000 2000 ) N ;\n - u2 b + FIXED ( 0 0 ) E ;\n - u3 zz + PLACED ( 0 0 ) N ;\nEND COMPONENTS\n";
    assert_eq!(def_units(def).unwrap(), 1000);
    let (i, skipped) = def_components(def, &sizes, 1000);
    assert_eq!(skipped, 1);
    assert_eq!(i[0].centre, [1500, 3000]);
    assert_eq!(i[0].area, 2_000_000.0);
    // A sideways instance swaps width and height.
    assert_eq!(i[1].centre, [2000, 1500]);
}

#[test]
fn a_region_is_four_integers() {
    assert_eq!(parse_region("0,10,20,30").unwrap(), [0, 10, 20, 30]);
    assert!(parse_region("0,10,20").is_err());
    assert!(parse_region("5,0,5,9").is_err());
}

/// Two masters with instances in the middle `GCell`, which holds all 6 violations around them:
/// the expected count of each is 6 / (3 tiles of 1e6) times 5e5 = 1; one master saw 5, the other 1.
#[test]
fn a_master_with_more_violations_than_its_place_predicts_is_above_one() {
    let pl = place(3, 1, 1000);
    let vg = vec![0.0, 6.0, 0.0];
    let at = |m: &str| Inst {
        master: m.to_owned(),
        centre: [1500, 500],
        area: 1_000_000.0 / 2.0,
    };
    let insts = [at("a"), at("b")];
    let mut v = Vec::new();
    for (cell, n) in [("a", 5), ("b", 1)] {
        for _ in 0..n {
            let mut x = short_at(None);
            x.cell = Some(cell.to_owned());
            v.push(x);
        }
    }
    let r = by_master(&pl, &v, &insts, &vg, &[false, true, false]);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].master, "a");
    assert_eq!(r[0].observed_over_expected, 5.0);
    assert_eq!(r[1].observed_over_expected, 1.0);
    assert_eq!(r[0].in_region, 1.0);
}

fn inputs(viol0: Option<Vec<Viol>>, viol_n: Option<(u32, Vec<Viol>)>) -> Inputs {
    let (nx, ny) = (40, 40);
    let n = nx * ny;
    let layered = |dem: i64| TileMap {
        nx,
        ny,
        tile_dbu: 1000,
        layers: vec!["met1".to_owned()],
        free: vec![vec![256 * 10; n]],
        dem: vec![vec![dem; n]],
        demand: vec![dem; n],
    };
    Inputs {
        rudy: RudyMap {
            nx,
            ny,
            rudy: vec![65536 * 1000; n],
            area: vec![500_000; n],
            pins: vec![2; n],
        },
        congestion: layered(0),
        estimate: layered(4000),
        global: layered(8000),
        dbu_per_um: 1000,
        site_um2: 1.0,
        viol0,
        viol_n,
        insts: None,
    }
}

fn envelope() -> Envelope {
    let m = |v: f64| {
        WINDOW_METRICS
            .iter()
            .map(|k| ((*k).to_owned(), v))
            .collect::<BTreeMap<_, _>>()
    };
    Envelope {
        w117: m(0.1),
        w3: m(0.1),
        source: "test".to_owned(),
    }
}

#[test]
fn the_score_is_the_same_twice_and_reports_the_levels() {
    let v0 = vec![short_at(Some(0)); 4];
    let vn = vec![short_at(None)];
    let opts = RouteOptions {
        level: 3,
        regions: vec![[0, 0, 10_000, 20_000]],
        iterations: 5,
        place_logs: BTreeMap::new(),
    };
    let kept =
        KeptTable::parse(&BAND_NAMES.iter().map(|b| row(b, 0.5)).collect::<String>()).unwrap();
    let a = assemble(
        &inputs(Some(v0.clone()), Some((5, vn.clone()))),
        &opts,
        &envelope(),
        Some(&kept),
    )
    .unwrap();
    let b = assemble(
        &inputs(Some(v0), Some((5, vn))),
        &opts,
        &envelope(),
        Some(&kept),
    )
    .unwrap();
    assert_eq!(a, b);
    assert_eq!(
        super::run::digest(&a).unwrap(),
        super::run::digest(&b).unwrap()
    );
    // Use 0.8 everywhere (8000 over 10 * 1000): every window in the band 0.8 to 0.85.
    assert_eq!(a.providers["route.global"].all.mean, 0.8);
    let g = &a.groups["region"];
    assert_eq!(g.w117.bands["route.global"], [0, 0, 0, g.gcells, 0]);
    // The violations sit in GCell (0, 0), in the region; four of them, 0.5 kept: 2.
    let r0 = a.row0.as_ref().unwrap();
    assert_eq!(r0.violations, 4);
    assert_eq!(r0.groups["region"].predicted_residual, Some(2.0));
    assert_eq!(r0.groups["rest"].violations, 0);
    let rep = a.repair.as_ref().unwrap();
    assert_eq!(
        (rep.violations, rep.groups["region"].bands[3].kept),
        (1, 0.25)
    );
    // The kept-share rows of the run: the band with violations only.
    let rows = kept_rows(&a, "d", "c", "s").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].band.as_str(), rows[0].kept), ("0.8-0.85", 0.25));
    let back = KeptTable::parse(&kept_toml(&rows).unwrap()).unwrap();
    assert_eq!(back.row, rows);
}

#[test]
fn a_map_on_another_grid_is_refused() {
    let mut i = inputs(None, None);
    i.estimate.nx = 19;
    let opts = RouteOptions {
        level: 1,
        ..RouteOptions::default()
    };
    let e = assemble(&i, &opts, &envelope(), None).unwrap_err();
    assert!(format!("{e:#}").contains("route.estimate"), "{e:#}");
}

#[test]
fn the_share_outside_the_envelope_counts_windows_above_the_maximum() {
    let opts = RouteOptions {
        level: 1,
        ..RouteOptions::default()
    };
    let mut env = envelope();
    // The use of every window is 0.8: above a maximum of 0.7, within 0.9.
    env.w117.insert("use15".to_owned(), 0.7);
    env.w117.insert("dens".to_owned(), 9.0);
    env.w117.insert("pins".to_owned(), 9e9);
    env.w117.insert("rudy".to_owned(), 9e9);
    env.w117.insert("wpp".to_owned(), 9e9);
    let s = assemble(&inputs(None, None), &opts, &env, None).unwrap();
    let o = &s.groups["all"].w117.outside_envelope;
    assert_eq!((o["use15"], o["dens"], o["any"]), (1.0, 0.0, 1.0));
    env.w117.insert("use15".to_owned(), 0.9);
    let s = assemble(&inputs(None, None), &opts, &env, None).unwrap();
    assert_eq!(s.groups["all"].w117.outside_envelope["any"], 0.0);
}

/// Acceptance, not CI: the score reproduces the tables of the route fundamental study on its
/// own files. `SC_ROUTE_REPRO_RUDY` is the `place.rudy` map of the same placement,
/// `SC_ROUTE_REPRO_GMAP` the global route map of the study (`route-hot/gmap.tsv`) and
/// `SC_ROUTE_REPRO_VIOL` its iteration 0 violations (`droute-ibexfull/map/viol.json`, unpacked).
/// The study's convergence table (`conv.txt`) gives, per band of the 117 um window use over the
/// whole die, the `GCell`s and the iteration 0 violations per `GCell`: 62,289 (the two lowest rows
/// of the study together), 21,257, 11,832, 7,317 and 9,195 `GCell`s, and 2.22, 5.55, 10.23 and
/// 13.16 per `GCell` in the upper four (the study bins a marker by its centre, we by its lower-left
/// corner, as the reference checker counts it: 10.22 in the fourth band, so the limit is 0.015).
#[test]
#[ignore = "needs the files of the route fundamental study"]
fn the_study_tables_are_reproduced() {
    let var = |n: &str| std::fs::read_to_string(std::env::var(n).unwrap()).unwrap();
    let gmap = parse_tile_map(&var("SC_ROUTE_REPRO_GMAP")).unwrap();
    let inp = Inputs {
        rudy: parse_rudy_map(&var("SC_ROUTE_REPRO_RUDY")).unwrap(),
        congestion: gmap.clone(),
        estimate: gmap.clone(),
        global: gmap,
        dbu_per_um: 1000,
        site_um2: 0.46 * 2.72,
        viol0: Some(parse_violations(&var("SC_ROUTE_REPRO_VIOL"), None).unwrap()),
        viol_n: None,
        insts: None,
    };
    let opts = RouteOptions {
        level: 2,
        ..RouteOptions::default()
    };
    let s = assemble(&inp, &opts, &envelope(), None).unwrap();
    println!("{}", super::run::report_text("study", &s));
    let r0 = s.row0.as_ref().unwrap();
    assert_eq!(r0.violations, 365_050);
    let g = &r0.groups["all"];
    let n: Vec<u64> = g.bands.iter().map(|b| b.gcells).collect();
    assert_eq!(n, [62_289, 21_257, 11_832, 7_317, 9_195]);
    // The study's two lowest rows: 0.69 and 1.14 per GCell over 32,323 and 29,966 GCells.
    assert!((g.bands[0].violations as f64 - 56_468.0).abs() < 200.0);
    for (b, want) in [(1, 2.22), (2, 5.55), (3, 10.23), (4, 13.16)] {
        let rate = g.bands[b].violations as f64 / g.bands[b].gcells as f64;
        assert!(
            (rate - want).abs() < 0.015,
            "band {b}: {rate} against {want}"
        );
    }
}
