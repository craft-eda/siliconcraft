//! The reference checker (`drt::check_drc`) over a whole die, tile by tile.
//!
//! Its report holds at most 10000 markers per type, so one run on a large die shows a part of
//! them. The die is cut into tiles; a tile whose report reaches the cap is cut into four and
//! checked again, until no tile is at the cap. A marker belongs to the tile that holds its
//! lower-left corner (tiles are half-open, so they partition the die), so a marker on the edge of
//! two tiles is counted once. Used by `bench route-detailed` and `bench drc-compare`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sc_core::geom::{Point, Rect};

/// The most markers per type the report of the checker holds.
pub(crate) const CAP: u64 = 10_000;
/// The tiles per axis of the first round.
pub(crate) const TILES: i64 = 8;
/// The smallest side of a tile, in DBU: a tile at the cap below it is an error.
const MIN_SIDE: i64 = 2;

/// A violation of the reference checker: kind, layer, rectangle in DBU.
pub(crate) type Marker = (String, String, Rect);

/// A half-open box `[x0, x1) x [y0, y1)` in DBU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tile {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
}

impl Tile {
    /// Whether the lower-left corner `(x, y)` of a marker is in the tile.
    pub(crate) fn owns(&self, x: i64, y: i64) -> bool {
        self.x0 <= x && x < self.x1 && self.y0 <= y && y < self.y1
    }

    /// The four quarters of the tile; they partition it.
    pub(crate) fn split(&self) -> [Tile; 4] {
        let mx = self.x0 + (self.x1 - self.x0) / 2;
        let my = self.y0 + (self.y1 - self.y0) / 2;
        let t = |x0, y0, x1, y1| Tile { x0, y0, x1, y1 };
        [
            t(self.x0, self.y0, mx, my),
            t(mx, self.y0, self.x1, my),
            t(self.x0, my, mx, self.y1),
            t(mx, my, self.x1, self.y1),
        ]
    }

    fn splittable(&self) -> bool {
        self.x1 - self.x0 >= 2 * MIN_SIDE && self.y1 - self.y0 >= 2 * MIN_SIDE
    }
}

/// `n` by `n` tiles that partition the die `(x0, y0, x1, y1)`, the die edge included.
pub(crate) fn grid(die: (i64, i64, i64, i64), n: i64) -> Vec<Tile> {
    let (x0, y0, x1, y1) = die;
    let w = (x1 - x0) / n + 1;
    let h = (y1 - y0) / n + 1;
    let mut out = Vec::new();
    for i in 0..n {
        for j in 0..n {
            out.push(Tile {
                x0: x0 + i * w,
                y0: y0 + j * h,
                x1: (x0 + (i + 1) * w).min(x1 + 1),
                y1: (y0 + (j + 1) * h).min(y1 + 1),
            });
        }
    }
    out.retain(|t| t.x0 < t.x1 && t.y0 < t.y1);
    out
}

/// The `DIEAREA` of a DEF as (x0, y0, x1, y1).
pub(crate) fn die_area(text: &str) -> Result<(i64, i64, i64, i64)> {
    let s = text.find("DIEAREA").context("no DIEAREA")?;
    let e = s + text[s..].find(';').context("bad DIEAREA")?;
    let nums: Vec<i64> = text[s + 7..e]
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect();
    if nums.len() < 4 {
        bail!("DIEAREA is not a rectangle");
    }
    let (xs, ys): (Vec<i64>, Vec<i64>) = nums.chunks(2).map(|c| (c[0], c[1])).unzip();
    Ok((
        *xs.iter().min().unwrap_or(&0),
        *ys.iter().min().unwrap_or(&0),
        *xs.iter().max().unwrap_or(&0),
        *ys.iter().max().unwrap_or(&0),
    ))
}

/// The database units per micron of a DEF.
pub(crate) fn def_dbu(text: &str) -> Result<f64> {
    let s = text.find("UNITS DISTANCE MICRONS").context("no UNITS")?;
    text[s + 22..]
        .split_whitespace()
        .next()
        .map(|t| t.trim_end_matches(';'))
        .and_then(|t| t.parse().ok())
        .context("bad UNITS")
}

/// The markers of a report, rectangles in DBU.
pub(crate) fn parse_report(text: &str, dbu: f64) -> Result<Vec<Marker>> {
    let mut out = Vec::new();
    let mut kind = String::new();
    for line in text.lines() {
        let l = line.trim();
        if let Some(k) = l.strip_prefix("violation type:") {
            k.trim().clone_into(&mut kind);
        } else if let Some(b) = l.strip_prefix("bbox =") {
            let (coords, layer) = b.split_once(" on Layer ").context("bad bbox line")?;
            let nums: Vec<f64> = coords
                .replace(['(', ')', ','], " ")
                .replace(" - ", " ")
                .split_whitespace()
                .map(str::parse)
                .collect::<Result<_, _>>()
                .with_context(|| format!("bad bbox `{l}`"))?;
            if nums.len() != 4 {
                bail!("bad bbox `{l}`");
            }
            #[allow(clippy::cast_possible_truncation, reason = "a coordinate in DBU")]
            let d = |v: f64| (v * dbu).round() as i32;
            out.push((
                kind.clone(),
                layer.trim().to_owned(),
                Rect::new(
                    Point {
                        x: d(nums[0]),
                        y: d(nums[1]),
                    },
                    Point {
                        x: d(nums[2]),
                        y: d(nums[3]),
                    },
                ),
            ));
        }
    }
    Ok(out)
}

/// What one tile's report says: the markers the tile owns and whether a type reached the cap.
pub(crate) fn read_tile(tile: &Tile, markers: Vec<Marker>) -> (Vec<Marker>, bool) {
    let mut per: BTreeMap<&str, u64> = BTreeMap::new();
    for m in &markers {
        *per.entry(m.0.as_str()).or_default() += 1;
    }
    let capped = per.values().any(|&v| v >= CAP);
    let owned = markers
        .into_iter()
        .filter(|m| tile.owns(i64::from(m.2.lo.x), i64::from(m.2.lo.y)))
        .collect();
    (owned, capped)
}

/// The Tcl of one round: the reads, then one check per tile into `prefix-<i>.rpt`.
pub(crate) fn round_tcl(
    lefs: &[PathBuf],
    def: &Path,
    threads: u32,
    tiles: &[Tile],
    prefix: &Path,
) -> String {
    let mut t = String::new();
    for l in lefs {
        let _ = writeln!(t, "read_lef {{{}}}", l.display());
    }
    let _ = writeln!(
        t,
        "read_def {{{}}}\nset_thread_count {threads}",
        def.display()
    );
    for (i, b) in tiles.iter().enumerate() {
        let _ = writeln!(
            t,
            "drt::check_drc -box {{{} {} {} {}}} -output_file \"{}-{i}.rpt\"",
            b.x0,
            b.y0,
            b.x1,
            b.y1,
            prefix.display()
        );
    }
    t.push_str("exit\n");
    t
}

/// What a whole-die check found.
pub(crate) struct Checked {
    pub markers: Vec<Marker>,
    /// The runs of the reference tool.
    pub rounds: u32,
    /// The wall time of all runs, in seconds.
    pub wall_s: f64,
}

/// The markers of the checker on `def`, each once, none lost to the cap. `run(name, tcl)` runs
/// the reference tool on a script and gives its wall time.
///
/// # Errors
/// A failed run, an unreadable report, or a tile at the cap too small to cut.
pub(crate) fn check(
    lefs: &[PathBuf],
    def: &Path,
    threads: u32,
    work: &Path,
    name: &str,
    run: &mut dyn FnMut(&str, &str) -> Result<f64>,
) -> Result<Checked> {
    let text = std::fs::read_to_string(def).with_context(|| def.display().to_string())?;
    let dbu = def_dbu(&text)?;
    let mut pending = grid(die_area(&text)?, TILES);
    let mut out = Checked {
        markers: Vec::new(),
        rounds: 0,
        wall_s: 0.0,
    };
    while !pending.is_empty() {
        let round = format!("{name}-r{}", out.rounds);
        let prefix = work.join(&round);
        out.wall_s += run(&round, &round_tcl(lefs, def, threads, &pending, &prefix))?;
        out.rounds += 1;
        let mut next = Vec::new();
        for (i, tile) in pending.iter().enumerate() {
            let rpt = work.join(format!("{round}-{i}.rpt"));
            let body = std::fs::read_to_string(&rpt).with_context(|| rpt.display().to_string())?;
            let (owned, capped) = read_tile(tile, parse_report(&body, dbu)?);
            if capped {
                if !tile.splittable() {
                    bail!(
                        "{round}-{i}: the tile {tile:?} is at the cap of the report and cannot be cut"
                    );
                }
                next.extend(tile.split());
            } else {
                out.markers.extend(owned);
            }
        }
        pending = next;
    }
    out.markers.sort_by_key(|a| {
        (
            a.0.clone(),
            a.1.clone(),
            a.2.lo.x,
            a.2.lo.y,
            a.2.hi.x,
            a.2.hi.y,
        )
    });
    Ok(out)
}

/// The most candidates one run of the reference tool re-checks.
const CONFIRM_BATCH: usize = 250;
/// The most candidates re-checked in all; the rest stay confirmed (the bound of the extra work).
pub(crate) const CONFIRM_MAX: usize = 5000;

/// What a re-check of reference markers found.
pub(crate) struct Recheck {
    /// The markers the reference reports again when its check box is the marker itself.
    pub confirmed: Vec<Marker>,
    /// The markers that vanish: the check box of a worker cut a shape, the polygon is whole.
    pub artifacts: Vec<Marker>,
    /// The runs of the reference tool.
    pub rounds: u32,
    /// The wall time of all runs, in seconds.
    pub wall_s: f64,
}

/// Whether a report holds the same kind on the same layer over the rectangle `c`.
fn reported(c: &Marker, report: &[Marker]) -> bool {
    report.iter().any(|m| {
        m.0 == c.0
            && m.1 == c.1
            && m.2.lo.x <= c.2.hi.x
            && c.2.lo.x <= m.2.hi.x
            && m.2.lo.y <= c.2.hi.y
            && c.2.lo.y <= m.2.hi.y
    })
}

/// Splits `candidates` by their reports (`reports[i]` is the check with the box of
/// `candidates[i]`): a candidate the report does not show again is an artifact.
pub(crate) fn classify(
    candidates: &[Marker],
    reports: &[Vec<Marker>],
) -> (Vec<Marker>, Vec<Marker>) {
    let (mut confirmed, mut artifacts) = (Vec::new(), Vec::new());
    for (c, r) in candidates.iter().zip(reports) {
        if reported(c, r) {
            confirmed.push(c.clone());
        } else {
            artifacts.push(c.clone());
        }
    }
    (confirmed, artifacts)
}

/// The Tcl that checks each candidate with its own rectangle as the box, report `prefix-<i>.rpt`.
fn confirm_tcl(lefs: &[PathBuf], def: &Path, threads: u32, c: &[Marker], prefix: &Path) -> String {
    let tiles: Vec<Tile> = c
        .iter()
        .map(|m| {
            // The reference takes a box of zero area for the whole die, so a line marker gets
            // one more unit on each zero axis.
            let (x0, y0) = (i64::from(m.2.lo.x), i64::from(m.2.lo.y));
            let (x1, y1) = (i64::from(m.2.hi.x), i64::from(m.2.hi.y));
            Tile {
                x0,
                y0,
                x1: x1 + i64::from(x1 == x0),
                y1: y1 + i64::from(y1 == y0),
            }
        })
        .collect();
    round_tcl(lefs, def, threads, &tiles, prefix)
}

/// Re-checks `candidates` (reference markers) one by one with the box set to the marker's
/// rectangle, which makes the worker that owns the shape the only one that sees it. The reference
/// checker loads pin rectangles by intersection with the box of a worker and routed vias whole, so
/// a worker edge that cuts a pin can show a via pad next to a cut-off pin rectangle. At most
/// `CONFIRM_MAX` candidates are checked, `CONFIRM_BATCH` per run; the rest stay confirmed.
///
/// # Errors
/// A failed run or an unreadable report.
pub(crate) fn confirm(
    lefs: &[PathBuf],
    def: &Path,
    threads: u32,
    work: &Path,
    name: &str,
    candidates: &[Marker],
    run: &mut dyn FnMut(&str, &str) -> Result<f64>,
) -> Result<Recheck> {
    let text = std::fs::read_to_string(def).with_context(|| def.display().to_string())?;
    let dbu = def_dbu(&text)?;
    let mut out = Recheck {
        confirmed: Vec::new(),
        artifacts: Vec::new(),
        rounds: 0,
        wall_s: 0.0,
    };
    let n = candidates.len().min(CONFIRM_MAX);
    out.confirmed.extend_from_slice(&candidates[n..]);
    for chunk in candidates[..n].chunks(CONFIRM_BATCH) {
        let round = format!("{name}-{}", out.rounds);
        let prefix = work.join(&round);
        out.wall_s += run(&round, &confirm_tcl(lefs, def, threads, chunk, &prefix))?;
        out.rounds += 1;
        let mut reports = Vec::new();
        for i in 0..chunk.len() {
            let rpt = work.join(format!("{round}-{i}.rpt"));
            let body = std::fs::read_to_string(&rpt).with_context(|| rpt.display().to_string())?;
            reports.push(parse_report(&body, dbu)?);
        }
        let (c, a) = classify(chunk, &reports);
        out.confirmed.extend(c);
        out.artifacts.extend(a);
    }
    Ok(out)
}

/// The markers per kind.
pub(crate) fn per_kind(markers: &[Marker]) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for m in markers {
        *out.entry(m.0.clone()).or_default() += 1;
    }
    out
}

#[cfg(test)]
#[allow(
    clippy::cast_precision_loss,
    reason = "small coordinates of a fake report"
)]
mod tests {
    use super::*;

    fn marker(kind: &str, x: i32, y: i32) -> Marker {
        (
            kind.to_owned(),
            "met1".to_owned(),
            Rect::new(
                Point { x, y },
                Point {
                    x: x + 10,
                    y: y + 10,
                },
            ),
        )
    }

    #[test]
    fn a_line_marker_is_checked_with_a_box_of_non_zero_area() {
        let line = |x0, y0, x1, y1| {
            (
                "EolKeepOut".to_owned(),
                "M2".to_owned(),
                Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 }),
            )
        };
        let c = [
            line(100, 50, 100, 90),
            line(10, 20, 40, 20),
            line(7, 8, 7, 8),
        ];
        let tcl = confirm_tcl(&[], Path::new("a.def"), 1, &c, Path::new("p"));
        let boxes: Vec<Vec<i64>> = tcl
            .lines()
            .filter_map(|l| l.split("-box {").nth(1))
            .map(|r| {
                let r = r.split('}').next().unwrap_or("");
                r.split_whitespace().map(|v| v.parse().unwrap()).collect()
            })
            .collect();
        assert_eq!(boxes.len(), 3, "{tcl}");
        for (b, m) in boxes.iter().zip(&c) {
            assert!((b[2] - b[0]) * (b[3] - b[1]) > 0, "{b:?}");
            assert!(
                b[0] <= i64::from(m.2.lo.x) && b[1] <= i64::from(m.2.lo.y),
                "{b:?}"
            );
            assert!(
                b[2] >= i64::from(m.2.hi.x) && b[3] >= i64::from(m.2.hi.y),
                "{b:?}"
            );
        }
        assert_eq!(boxes[0], [100, 50, 101, 90]);
    }

    #[test]
    fn the_grid_partitions_the_die_edge_included() {
        let tiles = grid((0, 0, 1000, 600), 8);
        for (x, y) in [
            (0, 0),
            (1000, 600),
            (1000, 0),
            (0, 600),
            (499, 300),
            (500, 300),
        ] {
            assert_eq!(
                tiles.iter().filter(|t| t.owns(x, y)).count(),
                1,
                "({x}, {y})"
            );
        }
    }

    #[test]
    fn a_split_tile_is_partitioned_by_its_quarters() {
        let t = Tile {
            x0: 3,
            y0: 5,
            x1: 40,
            y1: 27,
        };
        let q = t.split();
        for x in t.x0..t.x1 {
            for y in t.y0..t.y1 {
                assert_eq!(q.iter().filter(|c| c.owns(x, y)).count(), 1);
            }
        }
        assert!(!q.iter().any(|c| c.owns(t.x1, t.y0)));
    }

    #[test]
    fn a_marker_on_a_tile_edge_is_counted_in_one_tile_only() {
        let tiles = grid((0, 0, 1000, 1000), 2);
        let w = tiles[0].x1 - tiles[0].x0;
        // A marker at the edge, seen in the report of the tiles on both sides.
        let m = marker("Short", i32::try_from(w).unwrap(), 10);
        let total: usize = tiles
            .iter()
            .map(|t| read_tile(t, vec![m.clone()]).0.len())
            .sum();
        assert_eq!(total, 1);
        // One that starts left of the edge and reaches over it belongs to the left tile.
        let m = marker("Short", i32::try_from(w).unwrap() - 5, 10);
        let owners: Vec<bool> = tiles
            .iter()
            .map(|t| !read_tile(t, vec![m.clone()]).0.is_empty())
            .collect();
        assert_eq!(owners.iter().filter(|b| **b).count(), 1);
        assert!(owners[0]);
    }

    #[test]
    fn a_tile_at_the_cap_is_flagged_and_one_below_it_is_not() {
        let t = Tile {
            x0: 0,
            y0: 0,
            x1: 100,
            y1: 100,
        };
        let many = |n: u64| -> Vec<Marker> { (0..n).map(|_| marker("Short", 1, 1)).collect() };
        assert!(read_tile(&t, many(CAP)).1);
        assert!(!read_tile(&t, many(CAP - 1)).1);
        // The cap is per type.
        let mut mixed = many(CAP - 1);
        mixed.extend((0..CAP - 1).map(|_| marker("Metal Spacing", 1, 1)));
        assert!(!read_tile(&t, mixed).1);
    }

    #[test]
    fn the_check_cuts_a_capped_tile_and_counts_each_marker_once() {
        // A fake tool: a tile reports every marker with a lower-left corner in `[x0, x1]` (the
        // edge twice), 12000 markers on a line, so the first round is at the cap.
        let dir = std::env::temp_dir().join(format!("drc-tiles-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let def = dir.join("a.def");
        std::fs::write(
            &def,
            "UNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 64000 64000 ) ;\n",
        )
        .unwrap();
        let mut run = |name: &str, tcl: &str| -> Result<f64> {
            for (i, line) in tcl.lines().filter(|l| l.contains("-box")).enumerate() {
                let b: Vec<i64> = line
                    .split(['{', '}'])
                    .nth(1)
                    .unwrap()
                    .split_whitespace()
                    .map(|v| v.parse().unwrap())
                    .collect();
                let mut s = String::new();
                for k in 0..12_000_i64 {
                    let (p, y) = (k % 4000, 100 + (k / 4000) * 20);
                    if (b[0]..=b[2]).contains(&p) && (b[1]..b[3]).contains(&y) {
                        let _ = writeln!(
                            s,
                            "violation type: Short\n\tbbox = ({:.3}, {:.3}) - ({:.3}, {:.3}) on Layer met1",
                            p as f64 / 1000.0,
                            y as f64 / 1000.0,
                            (p + 10) as f64 / 1000.0,
                            (y + 10) as f64 / 1000.0
                        );
                    }
                }
                std::fs::write(dir.join(format!("{name}-{i}.rpt")), s).unwrap();
            }
            Ok(1.0)
        };
        let c = check(&[], &def, 1, &dir, "t", &mut run).unwrap();
        assert_eq!(c.markers.len(), 12_000);
        assert!(c.rounds >= 2, "rounds {}", c.rounds);
        assert_eq!(per_kind(&c.markers)["Short"], 12_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_marker_the_box_run_does_not_show_again_is_an_artifact() {
        let a = marker("Metal Spacing", 100, 100);
        let b = marker("Metal Spacing", 500, 500);
        // The box run of `a` shows it, the box run of `b` is empty.
        let (c, x) = classify(&[a.clone(), b.clone()], &[vec![a.clone()], vec![]]);
        assert_eq!((c, x), (vec![a.clone()], vec![b.clone()]));
        // Another kind or layer over the same place does not confirm.
        let mut other = marker("Short", 500, 500);
        let (c, x) = classify(std::slice::from_ref(&b), &[vec![other.clone()]]);
        assert_eq!((c.len(), x.len()), (0, 1));
        other = marker("Metal Spacing", 500, 500);
        other.1 = "met2".to_owned();
        assert_eq!(classify(&[b], &[vec![other]]).1.len(), 1);
    }

    #[test]
    fn the_confirm_run_boxes_each_candidate_and_splits_by_its_report() {
        let dir = std::env::temp_dir().join(format!("drc-confirm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let def = dir.join("a.def");
        std::fs::write(
            &def,
            "UNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 9000 9000 ) ;\n",
        )
        .unwrap();
        let cands = vec![
            marker("Metal Spacing", 1000, 1000),
            marker("Metal Spacing", 5000, 5000),
        ];
        // A fake tool: the box of the first candidate shows its marker, the second shows none.
        let mut run = |name: &str, tcl: &str| -> Result<f64> {
            let boxes: Vec<&str> = tcl.lines().filter(|l| l.contains("-box")).collect();
            assert_eq!(boxes.len(), 2);
            assert!(boxes[1].contains("{5000 5000 5010 5010}"), "{}", boxes[1]);
            std::fs::write(
                dir.join(format!("{name}-0.rpt")),
                "violation type: Metal Spacing\n\tbbox = (1.000, 1.000) - (1.010, 1.010) on Layer met1\n",
            )
            .unwrap();
            std::fs::write(dir.join(format!("{name}-1.rpt")), "").unwrap();
            Ok(0.5)
        };
        let c = confirm(&[], &def, 1, &dir, "c", &cands, &mut run).unwrap();
        assert_eq!(c.confirmed, vec![cands[0].clone()]);
        assert_eq!(c.artifacts, vec![cands[1].clone()]);
        assert_eq!(c.rounds, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_report_is_read_in_dbu() {
        let t = "violation type: Short\n\tsrcs: net:a net:b\n\tbbox = (4.2300, 21.9150) - (4.2700, 22.2850) on Layer met2\n";
        let r = parse_report(t, 1000.0).unwrap();
        assert_eq!(
            r,
            vec![(
                "Short".to_owned(),
                "met2".to_owned(),
                Rect::new(Point { x: 4230, y: 21915 }, Point { x: 4270, y: 22285 })
            )]
        );
    }
}
