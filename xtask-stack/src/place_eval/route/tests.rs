//! Tests of the routability score: hand grids, hand files, hand numbers.

#![allow(clippy::unwrap_used, reason = "test code")]

use super::run::{Inputs, RouteOptions, assemble, kept_rows, kept_toml, parse_region};
use super::*;

fn place(nx: usize, ny: usize, tile: i64) -> Place {
    Place {
        nx,
        ny,
        tile_dbu: tile,
        origin: [0, 0],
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

/// Spearman's rho: 1 for the same order, -1 for the reverse, ties take mean ranks, and a mask
/// leaves `GCell`s out. With a tie, x = 1, 2, 2, 4 has ranks 1, 2.5, 2.5, 4 against 1 to 4 for
/// y = 1, 2, 3, 4: rho = 0.9486833 (the square root of 0.9).
#[test]
fn spearman_on_hand_series() {
    let all = [true; 4];
    let x = [1.0, 2.0, 3.0, 4.0];
    assert!((spearman(&x, &x, &all) - 1.0).abs() < 1e-12);
    assert!((spearman(&x, &[4.0, 3.0, 2.0, 1.0], &all) + 1.0).abs() < 1e-12);
    let t = spearman(&[1.0, 2.0, 2.0, 4.0], &x, &all);
    assert!((t - 0.948_683_298_050_513_8).abs() < 1e-12, "{t}");
    assert_eq!(spearman(&[1.0; 4], &x, &all), 0.0);
    // The mask leaves the odd one out: the other three agree.
    assert!((spearman(&[1.0, 9.0, 2.0, 3.0], &x, &[true, false, true, true]) - 1.0).abs() < 1e-12);
}

/// The band error: with two bands of use, the violations 1 and 3 in the low band (mean 2) and 10
/// in the high one: errors 1 + 1 + 0 over 14 violations.
#[test]
fn the_band_error_is_the_misses_of_the_band_means() {
    let use_w = [0.1, 0.1, 0.9];
    let viol = [1.0, 3.0, 10.0];
    assert!((band_error(&use_w, &viol, &[true; 3]) - 2.0 / 14.0).abs() < 1e-12);
    assert_eq!(band_error(&use_w, &[0.0; 3], &[true; 3]), 0.0);
}

/// Each provider bins the violations by its own window use: a provider that sees the use of
/// the left half as 0.9 and the right as 0.1 has the violations of the left half in its top band.
#[test]
fn the_violations_are_binned_by_each_providers_own_use() {
    let v0 = vec![short_at(Some(0)); 4];
    let opts = RouteOptions {
        level: 2,
        ..RouteOptions::default()
    };
    let r0 = assemble(&inputs(Some(v0), None), &opts, &envelope(), None)
        .unwrap()
        .row0
        .unwrap();
    let g = &r0.groups["all"];
    // `place.congestion` has no demand in these inputs (use 0): every GCell in the lowest
    // band; `route.global` has 0.8 everywhere: the band 0.8-0.85.
    let rudy = &g.by_provider["place.rudy"];
    assert_eq!(rudy.bands[0].violations, 4);
    assert_eq!(rudy.bands[3].gcells, 0);
    let global = &g.by_provider["route.global"];
    assert_eq!(
        (global.bands[3].gcells, global.bands[3].violations),
        (1600, 4)
    );
    // The estimate has 0.4 everywhere: the lowest band.
    assert_eq!(g.by_provider["route.estimate"].bands[0].violations, 4);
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
DRC0006\tmetal_spacing\tmet2\t3100\t50\t3200\t90\t(unconnected power pins) n7\n\
DRC0001\tshort\tmet1\t3999\t3999\t4000\t4000\tc d\n";
const ANAT: &str = "pin_gap\tsupply\tcell\n0\t0\tsky130_fd_sc_hd__nand2_1\n\t1\t\n250\t0\tsky130_fd_sc_hd__a21oi_1\n";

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
    assert!(v[1].power, "the supply flag of the anatomy file");
    assert!(!v[0].power && !v[2].power);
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
    assert!(parse_violations(VIOL, Some("pin_gap\tsupply\tcell\n0\t0\tx\n")).is_err());
    assert!(parse_violations(VIOL, Some("gap\tsupply\tcell\n")).is_err());
    // The supply flag is 0 or 1, and a line has three fields.
    let bad = ANAT.replacen("\t1\t\n", "\t2\t\n", 1);
    assert!(parse_violations(VIOL, Some(&bad)).is_err());
    let long = format!("{ANAT}1\t0\ty\n");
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
        "[[row]]\nband = \"{band}\"\nkept = {kept}\ndesign = \"d\"\ncommit = \"c\"\niterations = 5\nkit = \"sky130\"\ntile_um = 6.9\nsource = \"s\"\n"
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
    let pl = Place::new(&r, 10, [0, 0], 1000);
    assert_eq!(pl.rudy[0], 2.0);
    assert!(parse_rudy_map("column\trow\n").is_err());
}

#[test]
fn the_instance_file_is_read() {
    let t = "master\txlo\tylo\txhi\tyhi\na\t1000\t2000\t2000\t4000\nb\t0\t0\t3000\t1000\n";
    let i = parse_instances(t).unwrap();
    assert_eq!(i.len(), 2);
    assert_eq!(
        (i[0].master.as_str(), i[0].centre, i[0].area),
        ("a", [1500, 3000], 2_000_000.0)
    );
    assert_eq!(i[1].centre, [1500, 500]);
    assert!(parse_instances("master\n").is_err());
    assert!(parse_instances("master\txlo\tylo\txhi\tyhi\na\t1\n").is_err());
}

#[test]
fn a_region_is_four_integers() {
    assert_eq!(parse_region("0,10,20,30").unwrap(), [0, 10, 20, 30]);
    assert!(parse_region("0,10,20").is_err());
    assert!(parse_region("5,0,5,9").is_err());
}

/// A uniform case: every tile of a 3 x 3 grid has 4 located violations (two of each master) and
/// two instances that fill it (600,000 and 400,000 square DBU of a tile of 1,000,000). The
/// violations per area are the same everywhere, so the expected counts add up to the observed
/// ones: the ratios average 1 by area. Violations over no cell (5 of them in one tile) are in
/// neither count and change nothing.
#[test]
fn the_observed_over_expected_ratios_average_one_on_a_uniform_case() {
    let pl = place(3, 3, 1000);
    let mut v = Vec::new();
    let mut insts = Vec::new();
    for ty in 0..3_i64 {
        for tx in 0..3_i64 {
            for (k, cell) in ["a", "b", "a", "b"].iter().enumerate() {
                let mut x = short_at(None);
                x.lo = [tx * 1000 + 10 * k as i64, ty * 1000];
                x.hi = [x.lo[0] + 5, x.lo[1] + 5];
                x.cell = Some((*cell).to_owned());
                v.push(x);
            }
            for (cell, area) in [("a", 600_000.0), ("b", 400_000.0)] {
                insts.push(Inst {
                    master: cell.to_owned(),
                    centre: [tx * 1000 + 500, ty * 1000 + 500],
                    area,
                });
            }
        }
    }
    for _ in 0..5 {
        let mut x = short_at(None);
        x.lo = [10, 10];
        x.hi = [15, 15];
        v.push(x);
    }
    let r = by_master(&pl, &v, &insts, &[false; 9]);
    let obs: f64 = r.iter().map(|m| m.violations as f64).sum();
    let exp: f64 = r
        .iter()
        .map(|m| m.violations as f64 / m.observed_over_expected)
        .sum();
    assert_eq!(obs, 36.0);
    assert!((obs / exp - 1.0).abs() < 1e-12, "{obs} {exp}");
    // By master: 18 observed against 21.6 and 14.4 expected.
    assert_eq!(r.len(), 2);
    let ratio = |m: &str| {
        r.iter()
            .find(|x| x.master == m)
            .unwrap()
            .observed_over_expected
    };
    assert!((ratio("a") - 18.0 / 21.6).abs() < 1e-12);
    assert!((ratio("b") - 18.0 / 14.4).abs() < 1e-12);
}

/// The grid does not start at the origin: a die with its lower-left corner at (1,000,000,
/// 2,000,000) DBU has its `GCell`s from there, in the bins, the region and the masters.
#[test]
fn a_grid_with_another_origin_bins_from_its_own_corner() {
    let mut pl = place(4, 4, 1000);
    pl.origin = [1_000_000, 2_000_000];
    let mut x = short_at(None);
    x.lo = [1_000_900, 2_001_100];
    x.hi = [1_000_950, 2_001_150];
    // The `GCell` (0, 1): column 0, row 1.
    assert_eq!(gcell_of(&pl, &x), 4);
    // A region in the same coordinates holds the `GCell`s by their centres.
    let m = group_mask(&pl, &[[1_000_000, 2_000_000, 1_002_000, 2_001_000]]);
    let held: Vec<usize> = (0..16).filter(|&i| m[i]).collect();
    assert_eq!(held, [0, 1]);
    // An instance at the corner of the second column is in that column.
    let insts = [Inst {
        master: "a".to_owned(),
        centre: [1_001_500, 2_000_500],
        area: 1.0,
    }];
    let mut v = short_at(None);
    v.lo = [1_001_100, 2_000_100];
    v.hi = [1_001_150, 2_000_150];
    v.cell = Some("a".to_owned());
    let r = by_master(&pl, &[v], &insts, &[false; 16]);
    // One violation in the tile of the instance, a window of 3 x 2 tiles at the die edge:
    // expected 1 / (6 * 1e6) * 1, so the ratio is 6e6.
    assert!(
        (r[0].observed_over_expected - 6e6).abs() < 1e-3,
        "{}",
        r[0].observed_over_expected
    );
}

/// The map keeps its origin: the corner of tile (0, 0).
#[test]
fn the_tile_map_keeps_its_origin() {
    let t = "column\trow\tx\ty\tdemand\tcapacity\tmet1\n0\t0\t500\t700\t0\t0\t0\n1\t0\t600\t700\t0\t0\t0\n";
    let m = parse_tile_map(t).unwrap();
    assert_eq!((m.origin, m.tile_dbu), ([500, 700], 100));
}

/// One quantile rule for the whole report: the smallest value that a share of the values does
/// not exceed. Over 1 to 10: the median is 5, the 90th 9, the 95th 10 (the same as the layer's
/// 95th percentile).
#[test]
fn one_quantile_rule() {
    let s: Vec<f64> = (1..=10).map(f64::from).collect();
    assert_eq!(
        [
            percentile(&s, 0.5),
            percentile(&s, 0.9),
            percentile(&s, 0.95),
            percentile(&s, 0.99)
        ],
        [5.0, 9.0, 10.0, 10.0]
    );
    let n = 200;
    let p = Provider {
        id: "t".to_owned(),
        layers: vec!["met1".to_owned()],
        free: vec![vec![200.0; n]],
        dem: vec![(0..n).map(|i| i as f64).collect()],
    };
    let u: Vec<f64> = (0..n).map(|i| i as f64 / 200.0).collect();
    assert_eq!(provider_score(&p, n).layers[0].p95, percentile(&u, 0.95));
}

#[test]
fn the_data_files_must_match_the_kit_the_grid_and_the_iterations() {
    let mut e = envelope();
    e.check("sky130", 6.9).unwrap();
    let err = format!("{:#}", e.check("asap7", 6.9).unwrap_err());
    assert!(err.contains("sky130") && err.contains("asap7"), "{err}");
    let err = format!("{:#}", e.check("sky130", 0.57).unwrap_err());
    assert!(err.contains("6.9") && err.contains("0.57"), "{err}");
    assert!(e.of("w999").is_err());
    e.kit = "asap7".to_owned();
    assert!(e.check("asap7", 6.9).is_ok());
    let t = KeptTable::parse(&row("lt0.6", 0.1)).unwrap();
    t.check("sky130", 6.9, 5).unwrap();
    let err = format!("{:#}", t.check("sky130", 6.9, 3).unwrap_err());
    assert!(err.contains('5') && err.contains('3'), "{err}");
    assert!(t.check("asap7", 6.9, 5).is_err());
    assert!(t.check("sky130", 4.0, 5).is_err());
}

fn inputs(viol0: Option<Vec<Viol>>, viol_n: Option<(u32, Vec<Viol>)>) -> Inputs {
    let (nx, ny) = (40, 40);
    let n = nx * ny;
    let layered = |dem: i64| TileMap {
        nx,
        ny,
        tile_dbu: 1000,
        origin: [0, 0],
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
        kit: "sky130".to_owned(),
        tile_um: 6.9,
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
    let rows = kept_rows(&a, "d", "c", "sky130", "s").unwrap();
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
    let g = &g.by_provider["route.global"];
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

#[test]
fn the_level_flow_gives_the_kit_reserve_to_the_capacity_steps_only() {
    use crate::pulp::kit_wire::{ReserveKit, RouteGrid};
    let grid = |reserve| RouteGrid {
        tile_um: 6.9,
        min_layer: "met1".to_owned(),
        max_layer: "met5".to_owned(),
        reserve,
    };
    let flow = |g: &RouteGrid| {
        let t = super::run::level_flow(&[], std::path::Path::new("p.def"), g, true, true).unwrap();
        toml::from_str::<toml::Table>(&t).unwrap()
    };
    let kit = ReserveKit {
        max: Some(0.85),
        min: Some(0.85),
        mid: None,
        slope: None,
        rudy_weight: None,
        layers: vec![],
    };
    let f = flow(&grid(Some(kit)));
    let steps = f["step"].as_array().unwrap();
    for s in steps {
        let path = s["path"].as_str().unwrap();
        let want = matches!(path, "estimate" | "global");
        let knobs = s.get("knobs");
        assert_eq!(knobs.is_some(), want, "step {path}");
        if want {
            let k = knobs.unwrap();
            assert_eq!(
                k["route.estimate.reserve_max"].as_float(),
                Some(0.85),
                "{path}"
            );
            assert_eq!(
                k["route.estimate.reserve_min"].as_float(),
                Some(0.85),
                "{path}"
            );
        }
    }
    // A kit without a reserve leaves the knobs at their registered values.
    let f = flow(&grid(None));
    assert!(
        f["step"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s.get("knobs").is_none())
    );
}
