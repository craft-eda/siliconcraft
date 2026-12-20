//! The stage harness of `bench ispd2008`: the contest metrics of a set of routes computed in
//! this process (the definitions of `eval2008.pl`), the saved state at a stage boundary and the
//! TSV rows of the stage table.
//!
//! The metrics follow the script: a capacity per edge and layer in the units of the file (the
//! layer capacity, replaced by an adjustment), each straight segment takes `width + spacing`
//! of the layer from every edge it crosses, an edge below zero is overflowed and its deficit
//! counts. The wire length counts tiles, a via level one tile. The script itself decides the
//! numbers of the final routes; the test and the run check this evaluator against it.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use sc_route::{GVia, GridRun, MazeStore};
use sc_routefmt::ispd08::{Problem, RouteNet};

/// A stage of the global route, in order. The layer handling the plan names is part of the maze
/// (a 3D search per net), so it has no stage of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// The pattern routes: first pass, then the rip-up pass of the estimate.
    Initial,
    /// The main stage of rip-up and reroute.
    Main,
    /// The refinement stage.
    Refine,
}

impl Stage {
    /// The stages in order.
    pub const ALL: [Stage; 3] = [Stage::Initial, Stage::Main, Stage::Refine];

    /// The name on the command line and in files.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Stage::Initial => "initial",
            Stage::Main => "main",
            Stage::Refine => "refine",
        }
    }

    /// The stage named `s`.
    ///
    /// # Errors
    /// An unknown name.
    pub fn parse(s: &str) -> Result<Stage> {
        Stage::ALL
            .into_iter()
            .find(|x| x.name() == s)
            .with_context(|| format!("unknown stage `{s}` (initial, main or refine)"))
    }

    /// The stage before this one.
    #[must_use]
    pub fn before(self) -> Option<Stage> {
        match self {
            Stage::Initial => None,
            Stage::Main => Some(Stage::Initial),
            Stage::Refine => Some(Stage::Main),
        }
    }
}

/// The contest figures of a set of routes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    /// Edges (per layer) with demand above capacity.
    pub pairs: u64,
    /// Total overflow in the units of the file (`Tot OF` of the script).
    pub tof: u64,
    /// The largest overflow of one edge (`Max OF`).
    pub mof: u64,
    /// Wire length in tiles, a via level one tile (`WL`).
    pub wl: u64,
    /// Via levels.
    pub vias: u64,
}

/// The capacity of every edge and layer in the units of the file: `h[l][y * nx + x]` is the edge
/// from tile `(x, y)` to `(x + 1, y)` on layer `l`, `v[l][y * nx + x]` the edge up from `(x, y)`.
struct Edges {
    nx: usize,
    h: Vec<Vec<i64>>,
    v: Vec<Vec<i64>>,
}

impl Edges {
    fn new(p: &Problem<'_>) -> Result<Edges> {
        let (nx, ny) = (p.tiles_x as usize, p.tiles_y as usize);
        let n = p.layers();
        let mut h: Vec<Vec<i64>> = (0..n)
            .map(|l| vec![i64::from(p.horizontal_capacity[l]); nx * ny])
            .collect();
        let mut v: Vec<Vec<i64>> = (0..n)
            .map(|l| vec![i64::from(p.vertical_capacity[l]); nx * ny])
            .collect();
        for a in &p.adjustments {
            let l = a.from.2 as usize;
            if l == 0 || l > n {
                bail!("an adjustment is on layer {l} of {n}");
            }
            let l = l - 1;
            let c = i64::from(a.capacity);
            if a.from.1 == a.to.1 {
                let x = a.from.0.min(a.to.0) as usize;
                h[l][a.from.1 as usize * nx + x] = c;
            } else {
                let y = a.from.1.min(a.to.1) as usize;
                v[l][y * nx + a.from.0 as usize] = c;
            }
        }
        Ok(Edges { nx, h, v })
    }
}

/// The metrics of `nets` on `p`, as `eval2008.pl` computes them.
///
/// # Errors
/// A segment that is neither straight along an axis nor a via, or outside the grid.
pub fn evaluate(p: &Problem<'_>, nets: &[RouteNet<'_>]) -> Result<Metrics> {
    let mut e = Edges::new(p)?;
    let (nx, ny) = (p.tiles_x as usize, p.tiles_y as usize);
    let mut m = Metrics::default();
    for net in nets {
        for s in &net.segments {
            let (a, b) = (s.from, s.to);
            let l = a.2 as usize;
            if l == 0 || l > p.layers() || b.2 as usize > p.layers() {
                bail!("net `{}`: a segment is off the layers", net.name);
            }
            let (ta, tb) = (p.tile_of(a.0, a.1), p.tile_of(b.0, b.1));
            if ta.0 as usize >= nx
                || tb.0 as usize >= nx
                || ta.1 as usize >= ny
                || tb.1 as usize >= ny
            {
                bail!("net `{}`: a segment is off the grid", net.name);
            }
            let l = l - 1;
            let take = i64::from(p.minimum_width[l]) + i64::from(p.minimum_spacing[l]);
            if ta.0 != tb.0 {
                if ta.1 != tb.1 || a.2 != b.2 {
                    bail!("net `{}`: a diagonal segment", net.name);
                }
                let (x0, x1) = (ta.0.min(tb.0) as usize, ta.0.max(tb.0) as usize);
                for x in x0..x1 {
                    e.h[l][ta.1 as usize * e.nx + x] -= take;
                }
                m.wl += (x1 - x0) as u64;
            } else if ta.1 != tb.1 {
                if a.2 != b.2 {
                    bail!("net `{}`: a diagonal segment", net.name);
                }
                let (y0, y1) = (ta.1.min(tb.1) as usize, ta.1.max(tb.1) as usize);
                for y in y0..y1 {
                    e.v[l][y * e.nx + ta.0 as usize] -= take;
                }
                m.wl += (y1 - y0) as u64;
            } else if a.2 != b.2 {
                let levels = u64::from(a.2.abs_diff(b.2));
                m.wl += levels;
                m.vias += levels;
            } else {
                bail!("net `{}`: a segment of length zero", net.name);
            }
        }
    }
    for c in e.h.iter().chain(&e.v).flatten().filter(|c| **c < 0) {
        let over = c.unsigned_abs();
        m.pairs += 1;
        m.tof += over;
        m.mof = m.mof.max(over);
    }
    Ok(m)
}

/// The routes at a stage boundary: what a later stage needs to start from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Saved {
    /// The stage that ended.
    pub stage: Option<Stage>,
    /// Per net of the view the margin count of its search box (`PatternRouter::tries`).
    pub tries: Vec<u8>,
    /// The nets with a route, ascending: net of the view, runs, vias.
    pub routes: Vec<(u32, Vec<GridRun>, Vec<GVia>)>,
}

const MAGIC: &[u8; 4] = b"SC8S";

fn put32(out: &mut Vec<u8>, v: usize) {
    out.extend_from_slice(&u32::try_from(v).unwrap_or(u32::MAX).to_le_bytes());
}

impl Saved {
    /// The store the router takes.
    #[must_use]
    pub fn store(&self) -> MazeStore {
        MazeStore::from_routes(
            self.routes
                .iter()
                .map(|(n, r, v)| (*n, r.as_slice(), v.as_slice())),
        )
    }

    /// The binary form: little endian, counts then records.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        o.extend_from_slice(MAGIC);
        o.push(match self.stage {
            None => 255,
            Some(s) => s as u8,
        });
        put32(&mut o, self.tries.len());
        o.extend_from_slice(&self.tries);
        put32(&mut o, self.routes.len());
        for (n, runs, vias) in &self.routes {
            put32(&mut o, *n as usize);
            put32(&mut o, runs.len());
            for r in runs {
                o.push(r.layer);
                for v in [r.line, r.lo, r.hi] {
                    o.extend_from_slice(&v.to_le_bytes());
                }
            }
            put32(&mut o, vias.len());
            for g in vias {
                o.push(g.layer);
                o.extend_from_slice(&g.x.to_le_bytes());
                o.extend_from_slice(&g.y.to_le_bytes());
            }
        }
        o
    }

    /// Reads the binary form. A count is checked against the bytes left before anything is
    /// reserved for it.
    ///
    /// # Errors
    /// A file that is not one, or is cut short, or whose nets are not ascending.
    pub fn decode(b: &[u8]) -> Result<Saved> {
        struct Rd<'a>(&'a [u8]);
        impl Rd<'_> {
            fn take(&mut self, n: usize) -> Result<&[u8]> {
                if self.0.len() < n {
                    bail!("the state file is cut short");
                }
                let (a, rest) = self.0.split_at(n);
                self.0 = rest;
                Ok(a)
            }
            fn u8(&mut self) -> Result<u8> {
                Ok(self.take(1)?[0])
            }
            fn u16(&mut self) -> Result<u16> {
                let t = self.take(2)?;
                Ok(u16::from_le_bytes([t[0], t[1]]))
            }
            fn u32(&mut self) -> Result<u32> {
                let t = self.take(4)?;
                Ok(u32::from_le_bytes([t[0], t[1], t[2], t[3]]))
            }
            /// A count of records of `size` bytes that the rest of the file can hold.
            fn count(&mut self, size: usize) -> Result<usize> {
                let n = self.u32()? as usize;
                if n.checked_mul(size).is_none_or(|t| t > self.0.len()) {
                    bail!("the state file holds a count beyond its size");
                }
                Ok(n)
            }
        }
        let mut r = Rd(b);
        if r.take(4)? != MAGIC {
            bail!("not a stage state file");
        }
        let stage = match r.u8()? {
            255 => None,
            k => Some(
                *Stage::ALL
                    .get(usize::from(k))
                    .context("the state file names an unknown stage")?,
            ),
        };
        let nt = r.count(1)?;
        let tries = r.take(nt)?.to_vec();
        let nr = r.count(12)?;
        let mut routes: Vec<(u32, Vec<GridRun>, Vec<GVia>)> = Vec::new();
        for _ in 0..nr {
            let net = r.u32()?;
            if routes.last().is_some_and(|l| l.0 >= net) {
                bail!("the nets of the state file are not ascending");
            }
            let n = r.count(7)?;
            let mut runs = Vec::new();
            for _ in 0..n {
                runs.push(GridRun {
                    layer: r.u8()?,
                    line: r.u16()?,
                    lo: r.u16()?,
                    hi: r.u16()?,
                });
            }
            let n = r.count(5)?;
            let mut vias = Vec::new();
            for _ in 0..n {
                vias.push(GVia {
                    layer: r.u8()?,
                    x: r.u16()?,
                    y: r.u16()?,
                });
            }
            routes.push((net, runs, vias));
        }
        if !r.0.is_empty() {
            bail!("the state file has bytes after its last net");
        }
        Ok(Saved {
            stage,
            tries,
            routes,
        })
    }

    /// Writes the state to `path`.
    ///
    /// # Errors
    /// The error of the write.
    pub fn save(&self, path: &Path) -> Result<()> {
        std::fs::write(path, self.encode()).with_context(|| path.display().to_string())
    }

    /// Reads a state from `path`.
    ///
    /// # Errors
    /// The error of the read or of [`Saved::decode`].
    pub fn load(path: &Path) -> Result<Saved> {
        let b = std::fs::read(path).with_context(|| path.display().to_string())?;
        Saved::decode(&b).with_context(|| path.display().to_string())
    }
}

/// The path of the state of `design` at the end of `stage` in `dir`.
#[must_use]
pub fn state_path(dir: &Path, design: &str, stage: Stage) -> std::path::PathBuf {
    dir.join(format!("{design}.{}.state", stage.name()))
}

/// One row of the stage table: a stage of a design, at its end.
#[derive(Clone, Debug, PartialEq)]
pub struct StageRow {
    /// The stage.
    pub stage: Stage,
    /// The contest metrics at the end of the stage.
    pub metrics: Metrics,
    /// The iterations the stage ran.
    pub iterations: u32,
    /// The wall time of the stage in seconds.
    pub wall_s: f64,
}

/// The header of the stage TSV.
pub const ROW_HEADER: &str = "stage\tpairs\ttof\tmof\twl\tvias\titerations\twall_s";

impl StageRow {
    /// The TSV line.
    #[must_use]
    pub fn tsv(&self) -> String {
        let m = &self.metrics;
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.1}",
            self.stage.name(),
            m.pairs,
            m.tof,
            m.mof,
            m.wl,
            m.vias,
            self.iterations,
            self.wall_s
        )
    }

    /// Reads a TSV line.
    ///
    /// # Errors
    /// A line that is not a row.
    pub fn parse(line: &str) -> Result<StageRow> {
        let t: Vec<&str> = line.split('\t').collect();
        if t.len() != 8 {
            bail!("a stage row has 8 fields: `{line}`");
        }
        let n = |s: &str| -> Result<u64> { s.parse().with_context(|| format!("`{s}`")) };
        Ok(StageRow {
            stage: Stage::parse(t[0])?,
            metrics: Metrics {
                pairs: n(t[1])?,
                tof: n(t[2])?,
                mof: n(t[3])?,
                wl: n(t[4])?,
                vias: n(t[5])?,
            },
            iterations: u32::try_from(n(t[6])?)?,
            wall_s: t[7].parse()?,
        })
    }
}

/// The rows of the TSV text of a design, by stage.
///
/// # Errors
/// A line that is not a row.
pub fn read_rows(text: &str) -> Result<BTreeMap<Stage, StageRow>> {
    let mut out = BTreeMap::new();
    for l in text.lines().skip(1).filter(|l| !l.trim().is_empty()) {
        let r = StageRow::parse(l)?;
        out.insert(r.stage, r);
    }
    Ok(out)
}

/// Puts `rows` into the stage file `path` of a design: rows of the stages it holds are
/// replaced, the others stay, so a run of one stage keeps the earlier ones.
///
/// # Errors
/// The error of the read or write, or an unreadable earlier file.
pub fn merge_rows(path: &Path, rows: &[StageRow]) -> Result<()> {
    let mut all = match std::fs::read_to_string(path) {
        Ok(t) => read_rows(&t).with_context(|| path.display().to_string())?,
        Err(_) => BTreeMap::new(),
    };
    for r in rows {
        all.insert(r.stage, r.clone());
    }
    let mut text = format!("{ROW_HEADER}\n");
    for r in all.values() {
        text.push_str(&r.tsv());
        text.push('\n');
    }
    std::fs::write(path, text).with_context(|| path.display().to_string())
}

/// The header of the iteration TSV.
pub const ITER_HEADER: &str =
    "stage\titeration\tpairs\toverflow_wires\tmax_overflow_wires\twl_est\tvias\trerouted";

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use sc_routefmt::ispd08::Segment;

    /// 3 x 2 tiles of 10, 2 layers (1 horizontal, 2 vertical), capacity 2 wires of width 1 and
    /// spacing 0 per edge; the edge (1,0)-(2,0) on layer 1 has capacity 1.
    const GR: &str = "grid 3 2 2\nvertical capacity 0 2\nhorizontal capacity 2 0\n\
minimum width 1 1\nminimum spacing 0 0\nvia spacing 0 0\n0 0 10 10\nnum net 1\n\
A 0 2 1\n 5  5 1\n25  5 1\n1\n1 0 1   2 0 1   1\n";

    fn seg(a: (u32, u32, u32), b: (u32, u32, u32)) -> Segment {
        Segment { from: a, to: b }
    }

    fn net(segments: Vec<Segment>) -> RouteNet<'static> {
        RouteNet {
            name: "A",
            id: 0,
            segments,
        }
    }

    #[test]
    fn overflow_wire_and_vias_are_counted_as_the_script_counts_them() {
        let (p, _) = sc_routefmt::ispd08::read(GR, "p").unwrap();
        // Three wires of the same net run along row 0 from tile 0 to tile 2: the edge
        // (0,0)-(1,0) has 2 and takes 3 (deficit 1); the edge (1,0)-(2,0) has 1 and takes 3
        // (deficit 2). A via stack of two levels at tile 2 and a vertical wire on layer 2.
        let seg3 = vec![
            seg((5, 5, 1), (25, 5, 1)),
            seg((5, 5, 1), (25, 5, 1)),
            seg((5, 5, 1), (25, 5, 1)),
            seg((25, 5, 1), (25, 5, 2)),
            seg((25, 5, 2), (25, 15, 2)),
        ];
        let m = evaluate(&p, &[net(seg3)]).unwrap();
        assert_eq!(
            m,
            Metrics {
                pairs: 2,
                tof: 3,
                mof: 2,
                wl: 3 * 2 + 1 + 1,
                vias: 1
            }
        );
        // The same route once: edge (1,0)-(2,0) is exactly full, nothing overflows.
        let m = evaluate(&p, &[net(vec![seg((5, 5, 1), (25, 5, 1))])]).unwrap();
        assert_eq!((m.pairs, m.tof, m.mof, m.wl, m.vias), (0, 0, 0, 2, 0));
        // A wire on the wrong-way layer has no capacity: layer 2 horizontal.
        let m = evaluate(&p, &[net(vec![seg((5, 5, 2), (15, 5, 2))])]).unwrap();
        assert_eq!((m.pairs, m.tof), (1, 1));
    }

    #[test]
    fn a_diagonal_or_empty_segment_is_an_error() {
        let (p, _) = sc_routefmt::ispd08::read(GR, "p").unwrap();
        assert!(evaluate(&p, &[net(vec![seg((5, 5, 1), (15, 15, 1))])]).is_err());
        assert!(evaluate(&p, &[net(vec![seg((5, 5, 1), (5, 5, 1))])]).is_err());
        assert!(evaluate(&p, &[net(vec![seg((5, 5, 1), (95, 5, 1))])]).is_err());
    }

    fn saved() -> Saved {
        Saved {
            stage: Some(Stage::Main),
            tries: vec![0, 3, 1],
            routes: vec![
                (
                    0,
                    vec![GridRun {
                        layer: 0,
                        line: 4,
                        lo: 2,
                        hi: 9,
                    }],
                    vec![GVia {
                        layer: 0,
                        x: 2,
                        y: 4,
                    }],
                ),
                (
                    2,
                    vec![],
                    vec![GVia {
                        layer: 1,
                        x: 7,
                        y: 1,
                    }],
                ),
            ],
        }
    }

    #[test]
    fn a_saved_state_reloads_equal_and_a_damaged_one_is_refused() {
        let s = saved();
        let b = s.encode();
        assert_eq!(Saved::decode(&b).unwrap(), s);
        assert_eq!(s.store().nets(), &[0, 2]);
        // Cut short, a wrong magic, trailing bytes, a count beyond the file, nets out of order.
        assert!(Saved::decode(&b[..b.len() - 1]).is_err());
        let mut bad = b.clone();
        bad[0] = b'X';
        assert!(Saved::decode(&bad).is_err());
        let mut more = b.clone();
        more.push(0);
        assert!(Saved::decode(&more).is_err());
        let mut huge = b.clone();
        huge[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(
            Saved::decode(&huge)
                .unwrap_err()
                .to_string()
                .contains("beyond its size")
        );
        let mut order = s.clone();
        order.routes.reverse();
        assert!(
            Saved::decode(&order.encode())
                .unwrap_err()
                .to_string()
                .contains("ascending")
        );
    }

    #[test]
    fn a_stage_file_keeps_the_stages_a_run_did_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("d.stages.tsv");
        let row = |stage, tof| StageRow {
            stage,
            metrics: Metrics {
                pairs: 5,
                tof,
                mof: 2,
                wl: 100,
                vias: 7,
            },
            iterations: 3,
            wall_s: 1.5,
        };
        merge_rows(&f, &[row(Stage::Initial, 40), row(Stage::Main, 9)]).unwrap();
        merge_rows(&f, &[row(Stage::Main, 4), row(Stage::Refine, 1)]).unwrap();
        let rows = read_rows(&std::fs::read_to_string(&f).unwrap()).unwrap();
        let tofs: Vec<(Stage, u64)> = rows.values().map(|r| (r.stage, r.metrics.tof)).collect();
        assert_eq!(
            tofs,
            [(Stage::Initial, 40), (Stage::Main, 4), (Stage::Refine, 1)]
        );
        assert_eq!(rows[&Stage::Main], row(Stage::Main, 4));
    }

    #[test]
    fn stages_are_named_and_ordered() {
        for s in Stage::ALL {
            assert_eq!(Stage::parse(s.name()).unwrap(), s);
        }
        assert!(Stage::parse("layers").is_err());
        assert_eq!(Stage::Refine.before(), Some(Stage::Main));
        assert_eq!(Stage::Initial.before(), None);
    }
}
