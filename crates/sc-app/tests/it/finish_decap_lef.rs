//! The M1 obstructions of the ASAP7 decap cells that `finish.fillers` adds after the routing
//! (the pinned LEF of `SC_ASAP7`): every one lies inside its cell and is at least the M1
//! spacing from the cell edge on both sides and from the power rails of the cell, so neither a
//! neighbouring cell nor the rails of the row can make a spacing violation with it, whatever
//! cell stands next to a decap.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test code; a LEF length of at most three decimals"
)]

/// A rectangle in database units (1000 per micron).
type Rect = (i64, i64, i64, i64);

fn dbu(s: &str) -> i64 {
    // Exact: the LEF has at most three decimals.
    (s.parse::<f64>().unwrap() * 1000.0).round() as i64
}

fn rect(line: &str) -> Rect {
    let t: Vec<&str> = line.split_whitespace().collect();
    (dbu(t[1]), dbu(t[2]), dbu(t[3]), dbu(t[4]))
}

/// The distance between two rectangles (0 when they touch or overlap).
fn gap(a: Rect, b: Rect) -> i64 {
    let dx = (a.0 - b.2).max(b.0 - a.2).max(0);
    let dy = (a.1 - b.3).max(b.1 - a.3).max(0);
    dx.max(dy)
}

struct Decap {
    name: String,
    size: (i64, i64),
    rails: Vec<Rect>,
    obs: Vec<Rect>,
}

fn decaps(text: &str) -> Vec<Decap> {
    let mut out = Vec::new();
    let mut cur: Option<Decap> = None;
    let (mut in_obs, mut layer_m1) = (false, false);
    for line in text.lines().map(str::trim) {
        if let Some(n) = line.strip_prefix("MACRO ") {
            cur = n.starts_with("DECAP").then(|| Decap {
                name: n.to_owned(),
                size: (0, 0),
                rails: Vec::new(),
                obs: Vec::new(),
            });
            in_obs = false;
            continue;
        }
        let Some(d) = cur.as_mut() else { continue };
        if line.starts_with("SIZE ") {
            let t: Vec<&str> = line.split_whitespace().collect();
            d.size = (dbu(t[1]), dbu(t[3]));
        } else if line == "OBS" {
            in_obs = true;
        } else if line == format!("END {}", d.name) {
            out.push(cur.take().unwrap());
        } else if line.starts_with("LAYER ") {
            layer_m1 = line == "LAYER M1 ;";
        } else if line.starts_with("RECT ") && layer_m1 {
            if in_obs {
                d.obs.push(rect(line));
            } else {
                d.rails.push(rect(line));
            }
        }
    }
    out
}

/// The M1 spacing of the tech LEF, in database units.
fn m1_spacing(tech: &str) -> i64 {
    let from = tech.find("\nLAYER M1\n").unwrap();
    let line = tech[from..]
        .lines()
        .find(|l| l.trim_start().starts_with("SPACING "))
        .unwrap();
    dbu(line.split_whitespace().nth(1).unwrap())
}

#[test]
fn decap_m1_obstructions_keep_the_m1_spacing_from_the_edge_and_the_rails() {
    let dir = sc_io::testdata::asap7();
    let cells = std::fs::read_to_string(dir.join("asap7sc7p5t_28_R_1x_220121a.lef")).unwrap();
    let tech = std::fs::read_to_string(dir.join("asap7_tech_1x_201209.lef")).unwrap();
    let spacing = m1_spacing(&tech);
    assert_eq!(spacing, 18);
    let all = decaps(&cells);
    assert!(all.len() >= 6, "{} decap masters", all.len());
    for d in &all {
        assert!(!d.obs.is_empty() && d.rails.len() == 2, "{}", d.name);
        for &o in &d.obs {
            let n = &d.name;
            assert!(
                o.0 >= 0 && o.1 >= 0 && o.2 <= d.size.0 && o.3 <= d.size.1,
                "{n} {o:?}"
            );
            assert!(o.0 >= spacing, "{n}: {o:?} is {} from the left edge", o.0);
            assert!(
                d.size.0 - o.2 >= spacing,
                "{n}: {o:?} is too near the right edge"
            );
            for &r in &d.rails {
                assert!(
                    gap(o, r) >= spacing,
                    "{n}: {o:?} is {} from a rail",
                    gap(o, r)
                );
            }
        }
    }
}

#[test]
fn the_check_sees_an_obstruction_too_near_the_edge() {
    // The same rules on a made-up cell: an obstruction 10 from the edge is refused.
    let text = "MACRO DECAPx\nSIZE 0.216 BY 0.27 ;\nPIN VDD\nLAYER M1 ;\nRECT 0 0.261 0.216 0.279 ;\nPIN VSS\nLAYER M1 ;\nRECT 0 -0.009 0.216 0.009 ;\nOBS\nLAYER M1 ;\nRECT 0.01 0.045 0.09 0.063 ;\nEND DECAPx\n";
    let d = decaps(text);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].obs, vec![(10, 45, 90, 63)]);
    assert!(d[0].obs[0].0 < 18);
}
