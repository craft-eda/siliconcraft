//! The hierarchy index of a view: the instance tree of the recorded hierarchy
//! (`sc_db::HierRecord`) with, per node, the cells, macros and area of its subtree, and the
//! node of every placed cell.
//!
//! Built once per content id by the first query that needs it. The rows of the record are in depth
//! first order, so the subtree of node `i` is the run `i..end[i]`. The cells are read in parallel in
//! chunks of [`CHUNK`] instance rows; a chunk gives its cells in row order and its counts as runs
//! sorted by node, and the chunks merge in chunk order, so the numbers do not depend on the thread
//! count. Serial parts: the merge of the runs (one entry per node a chunk touches, a small part of
//! the cells it read) and the passes over the nodes (sizes, subtree sums, child order), which cost
//! the nodes of the hierarchy, not its cells. Peak memory is the index plus one chunk of cells per
//! thread.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::needless_range_loop,
    reason = "passes over the nodes by row index: the nodes and the cells are counted in u32 and a design has far fewer than 2^32 of them"
)]

use std::cmp::Ordering;

use sc_api::diag::Diagnostic;
use sc_db::hierarchy::NONE;
use sc_db::library::MasterClass;
use sc_db::{Design, HIER, HierRecord, MasterRef, PlaceStatus};

use crate::codes::{INSPECT_INVALID, INSPECT_NOT_FOUND};
use crate::grid::ItemGrid;

/// Instance rows per task.
const CHUNK: usize = 16 * 1024;

/// What a node holds: counts, area in square microns by function, and the box of its placed cells.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stats {
    /// Cells, macros included.
    pub cells: u32,
    /// Cells of the class block.
    pub macros: u32,
    /// Area in square microns.
    pub area: f64,
    /// Area of cells with state.
    pub seq: f64,
    /// Area of buffers and inverters.
    pub buf: f64,
    /// The box of the placed cells, `[x0, y0, x1, y1]` in DBU; empty when `x0 > x1`.
    pub bbox: [i32; 4],
}

impl Default for Stats {
    fn default() -> Self {
        Stats {
            cells: 0,
            macros: 0,
            area: 0.0,
            seq: 0.0,
            buf: 0.0,
            bbox: [i32::MAX, i32::MAX, i32::MIN, i32::MIN],
        }
    }
}

impl Stats {
    /// The area of the other cells (what is not state and not a buffer).
    #[must_use]
    pub fn comb(&self) -> f64 {
        (self.area - self.seq - self.buf).max(0.0)
    }

    /// Adds `o` (the box is the union).
    pub fn add(&mut self, o: &Stats) {
        self.cells += o.cells;
        self.macros += o.macros;
        self.area += o.area;
        self.seq += o.seq;
        self.buf += o.buf;
        self.bbox = [
            self.bbox[0].min(o.bbox[0]),
            self.bbox[1].min(o.bbox[1]),
            self.bbox[2].max(o.bbox[2]),
            self.bbox[3].max(o.bbox[3]),
        ];
    }

    /// Whether the box holds a placed cell.
    #[must_use]
    pub fn placed(&self) -> bool {
        self.bbox[0] <= self.bbox[2]
    }
}

/// A placed cell of the design.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// The rectangle in DBU.
    pub rect: [i32; 4],
    /// The node the cell is in.
    pub node: u32,
    /// Whether it is a macro.
    pub is_macro: bool,
}

/// The index of the hierarchy of one design.
#[derive(Debug)]
pub struct HierIndex {
    parent: Vec<u32>,
    depth: Vec<u16>,
    end: Vec<u32>,
    name: Vec<Box<str>>,
    module: Vec<Box<str>>,
    path: Vec<Box<str>>,
    /// Lower-case name and module of each node for the filter.
    hay: Vec<Box<str>>,
    own: Vec<Stats>,
    sub: Vec<Stats>,
    kid_start: Vec<u32>,
    by_name: Vec<u32>,
    by_area: Vec<u32>,
    /// The node of each instance row; [`NONE`] for a row that is no live cell of a library master.
    paths: std::collections::HashMap<String, u32>,
    row_node: Vec<u32>,
    cells: Vec<Cell>,
    grid: ItemGrid,
    dbu_per_um: f64,
    levels: u32,
}

/// How a page of children is ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    /// By instance name, digit runs as numbers.
    Name,
    /// By area of the subtree, the largest first.
    Area,
}

fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    loop {
        match (x.first(), y.first()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let run = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
                let (i, j) = (run(x), run(y));
                let (da, db) = (
                    x[..i]
                        .iter()
                        .skip_while(|c| **c == b'0')
                        .copied()
                        .collect::<Vec<_>>(),
                    y[..j]
                        .iter()
                        .skip_while(|c| **c == b'0')
                        .copied()
                        .collect::<Vec<_>>(),
                );
                let o = da.len().cmp(&db.len()).then_with(|| da.cmp(&db));
                if o != Ordering::Equal {
                    return o;
                }
                x = &x[i..];
                y = &y[j..];
            }
            (Some(p), Some(q)) => {
                if p != q {
                    return p.cmp(q);
                }
                x = &x[1..];
                y = &y[1..];
            }
        }
    }
}

/// Whether `text` matches the glob `pat` (`*` any run, `?` one character), both lower case.
#[must_use]
pub fn glob(pat: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pat.chars().collect(), text.chars().collect());
    let (mut i, mut j, mut star, mut mark) = (0, 0, usize::MAX, 0);
    while j < t.len() {
        if i < p.len() && (p[i] == '?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = i;
            mark = j;
            i += 1;
        } else if star != usize::MAX {
            i = star + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == '*' {
        i += 1;
    }
    i == p.len()
}

struct Chunk {
    cells: Vec<Cell>,
    row_node: Vec<u32>,
    runs: Vec<(u32, Stats)>,
}

fn read_chunk(
    d: &Design,
    index: &std::collections::HashMap<String, u32>,
    lo: usize,
    hi: usize,
) -> Chunk {
    let mut out = Chunk {
        cells: Vec::new(),
        row_node: Vec::with_capacity(hi - lo),
        runs: Vec::new(),
    };
    let mut counted: Vec<(u32, Stats)> = Vec::new();
    for i in lo..hi {
        let row = u32::try_from(i).unwrap_or(u32::MAX);
        let (true, MasterRef::LibCell(cell)) = (*d.insts.alive.get(row), *d.insts.master.get(row))
        else {
            out.row_node.push(NONE);
            continue;
        };
        let Some(libs) = d.libs.as_ref().filter(|l| cell.raw() < l.cell_count()) else {
            out.row_node.push(NONE);
            continue;
        };
        let m = libs.master(cell);
        let name: &str = d.names.get(d.insts.name.get(row).raw());
        let (node, _) = HierRecord::scope_of(index, name);
        out.row_node.push(node);
        let dbu = f64::from(libs.dbu_per_micron().max(1));
        let area = m
            .area_um2
            .unwrap_or_else(|| f64::from(m.size.x) * f64::from(m.size.y) / (dbu * dbu));
        let is_macro = matches!(m.class, MasterClass::Block);
        let mut s = Stats {
            cells: 1,
            macros: u32::from(is_macro),
            area,
            ..Stats::default()
        };
        if m.seq.is_some() {
            s.seq = area;
        } else if sc_synth::is_buffer(m) {
            s.buf = area;
        }
        if let Some(rect) = crate::inspect::instance_rect(d, row)
            && *d.insts.status.get(row) != PlaceStatus::Unplaced
        {
            s.bbox = rect;
            out.cells.push(Cell {
                rect,
                node,
                is_macro,
            });
        }
        counted.push((node, s));
    }
    counted.sort_by_key(|c| c.0);
    for (n, s) in counted {
        match out.runs.last_mut() {
            Some((k, acc)) if *k == n => acc.add(&s),
            _ => out.runs.push((n, s)),
        }
    }
    out
}

impl HierIndex {
    /// The index of `d`.
    ///
    /// # Errors
    /// `APP1416` when the design has no recorded hierarchy (it was not flattened), `APP1415` when
    /// the record is not a tree.
    #[allow(
        clippy::too_many_lines,
        reason = "one build: the nodes, the cells, the sums and the orders"
    )]
    pub fn build(d: &Design) -> Result<HierIndex, Diagnostic> {
        let rec = d
            .ext::<HierRecord>(&HIER)
            .filter(|r| r.is_flat())
            .ok_or_else(|| {
                Diagnostic::new(
                    INSPECT_NOT_FOUND,
                    "the design has no recorded hierarchy; run design.flatten first",
                )
            })?;
        let insts = rec.insts();
        let n = insts.len();
        let bad = || Diagnostic::new(INSPECT_INVALID, "the recorded hierarchy is not a tree");
        let mut parent = Vec::with_capacity(n);
        let mut depth: Vec<u16> = Vec::with_capacity(n);
        for (i, h) in insts.iter().enumerate() {
            parent.push(h.parent);
            if i == 0 {
                if h.parent != NONE {
                    return Err(bad());
                }
                depth.push(0);
            } else {
                let p = h.parent as usize;
                if p >= i {
                    return Err(bad());
                }
                depth.push(depth[p].saturating_add(1));
            }
        }
        let top: &str = d
            .top
            .map_or("", |m| d.names.get(d.modules.name.get(m.raw()).raw()));
        let name: Vec<Box<str>> = insts
            .iter()
            .enumerate()
            .map(|(i, h)| {
                if i == 0 {
                    Box::from(top)
                } else {
                    Box::from(rec.str(h.name))
                }
            })
            .collect();
        let module: Vec<Box<str>> = insts.iter().map(|h| Box::from(rec.str(h.module))).collect();
        let path: Vec<Box<str>> = insts.iter().map(|h| Box::from(rec.str(h.path))).collect();
        let hay: Vec<Box<str>> = (0..n)
            .map(|i| format!("{}\n{}", name[i].to_lowercase(), module[i].to_lowercase()).into())
            .collect();
        // Subtree sizes: a node is after its parent, so one backward pass.
        let mut end: Vec<u32> = (1..=n as u32).collect();
        for i in (1..n).rev() {
            let p = parent[i] as usize;
            end[p] = end[p].max(end[i]);
        }
        // The cells.
        let path_index = rec.path_index();
        let rows = d.insts.len() as usize;
        let starts: Vec<usize> = (0..rows).step_by(CHUNK).collect();
        let chunks = sc_kernel::try_map(&starts, |_, &lo| {
            Ok(read_chunk(d, &path_index, lo, rows.min(lo + CHUNK)))
        })?;
        let mut own = vec![Stats::default(); n];
        let mut row_node = Vec::with_capacity(rows);
        let mut cells = Vec::new();
        for c in chunks {
            row_node.extend(c.row_node);
            cells.extend(c.cells);
            for (node, s) in c.runs {
                own[node as usize].add(&s);
            }
        }
        let mut sub = own.clone();
        for i in (1..n).rev() {
            let s = sub[i];
            sub[parent[i] as usize].add(&s);
        }
        // Children in the two orders.
        let mut kid_start = vec![0u32; n + 1];
        for i in 1..n {
            kid_start[parent[i] as usize + 1] += 1;
        }
        for i in 0..n {
            kid_start[i + 1] += kid_start[i];
        }
        let mut fill = kid_start.clone();
        let mut by_name = vec![0u32; n.saturating_sub(1)];
        for i in 1..n {
            let p = parent[i] as usize;
            by_name[fill[p] as usize] = i as u32;
            fill[p] += 1;
        }
        let mut by_area = by_name.clone();
        let nodes: Vec<usize> = (0..n).collect();
        let sorted = sc_kernel::try_map(&nodes, |_, &p| {
            let r = kid_start[p] as usize..kid_start[p + 1] as usize;
            let mut a = by_name[r.clone()].to_vec();
            a.sort_by(|&x, &y| natural(&name[x as usize], &name[y as usize]).then(x.cmp(&y)));
            let mut b = a.clone();
            b.sort_by(|&x, &y| {
                sub[y as usize]
                    .area
                    .total_cmp(&sub[x as usize].area)
                    .then_with(|| natural(&name[x as usize], &name[y as usize]))
                    .then(x.cmp(&y))
            });
            Ok((a, b))
        })?;
        for (p, (a, b)) in sorted.into_iter().enumerate() {
            let r = kid_start[p] as usize..kid_start[p + 1] as usize;
            by_name[r.clone()].copy_from_slice(&a);
            by_area[r].copy_from_slice(&b);
        }
        let grid = ItemGrid::new(
            u32::try_from(cells.len()).map_err(|_| bad())?,
            0,
            |i| {
                let r = cells[i as usize].rect;
                [i64::from(r[0]), i64::from(r[1])]
            },
            |i| {
                let r = cells[i as usize].rect;
                [
                    i64::from(r[2]) - i64::from(r[0]),
                    i64::from(r[3]) - i64::from(r[1]),
                ]
            },
        )?;
        let dbu_per_um = d
            .libs
            .as_ref()
            .map_or(1.0, |l| f64::from(l.dbu_per_micron().max(1)));
        let levels = u32::from(depth.iter().copied().max().unwrap_or(0)) + 1;
        Ok(HierIndex {
            parent,
            depth,
            end,
            name,
            module,
            path,
            hay,
            own,
            sub,
            kid_start,
            by_name,
            by_area,
            paths: path_index,
            row_node,
            cells,
            grid,
            dbu_per_um,
            levels,
        })
    }

    /// The nodes: instances of the record, the top first.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.parent.len() as u32
    }

    /// Whether there are no nodes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    /// The levels of the tree: the depth of the deepest node plus one.
    #[must_use]
    pub fn levels(&self) -> u32 {
        self.levels
    }

    /// The parent of `n`, none for the top.
    #[must_use]
    pub fn parent(&self, n: u32) -> Option<u32> {
        let p = self.parent[n as usize];
        (p != NONE).then_some(p)
    }

    /// The depth of `n`: 0 for the top.
    #[must_use]
    pub fn depth(&self, n: u32) -> u32 {
        u32::from(self.depth[n as usize])
    }

    /// The end of the subtree of `n`: its nodes are `n..end`.
    #[must_use]
    pub fn end(&self, n: u32) -> u32 {
        self.end[n as usize]
    }

    /// The instance name of `n` (the top module name for the top).
    #[must_use]
    pub fn name(&self, n: u32) -> &str {
        &self.name[n as usize]
    }

    /// The module of `n`.
    #[must_use]
    pub fn module(&self, n: u32) -> &str {
        &self.module[n as usize]
    }

    /// The path of `n`: empty for the top.
    #[must_use]
    pub fn path(&self, n: u32) -> &str {
        &self.path[n as usize]
    }

    /// The cells and area of the cells directly in `n`.
    #[must_use]
    pub fn own(&self, n: u32) -> &Stats {
        &self.own[n as usize]
    }

    /// The cells and area of the subtree of `n`.
    #[must_use]
    pub fn sub(&self, n: u32) -> &Stats {
        &self.sub[n as usize]
    }

    /// The number of children of `n`.
    #[must_use]
    pub fn child_count(&self, n: u32) -> u32 {
        self.kid_start[n as usize + 1] - self.kid_start[n as usize]
    }

    /// The children of `n` in order `sort`.
    #[must_use]
    pub fn children(&self, n: u32, sort: Sort) -> &[u32] {
        let r = self.kid_start[n as usize] as usize..self.kid_start[n as usize + 1] as usize;
        match sort {
            Sort::Name => &self.by_name[r],
            Sort::Area => &self.by_area[r],
        }
    }

    /// The nodes from the top to `n`, the top first.
    #[must_use]
    pub fn chain(&self, n: u32) -> Vec<u32> {
        let mut v = vec![n];
        let mut at = n;
        while let Some(p) = self.parent(at) {
            v.push(p);
            at = p;
        }
        v.reverse();
        v
    }

    /// The node of instance row `row`, none for a row that is no cell of a library master.
    #[must_use]
    pub fn node_of_row(&self, row: u32) -> Option<u32> {
        self.row_node
            .get(row as usize)
            .copied()
            .filter(|n| *n != NONE)
    }

    /// The nodes whose instance or module name matches the glob `pat` (lower case), in tree order,
    /// from node `from`.
    pub fn matches<'a>(&'a self, pat: &'a str, from: u32) -> impl Iterator<Item = u32> + 'a {
        (from..self.len()).filter(move |&i| {
            let (a, b) = self.hay[i as usize].split_once('\n').unwrap_or_default();
            glob(pat, a) || glob(pat, b)
        })
    }

    /// The area of the whole design in square microns.
    #[must_use]
    pub fn total_area(&self) -> f64 {
        self.sub[0].area
    }

    /// The area of `n` as a share of the design, in percent.
    #[must_use]
    pub fn share(&self, n: u32) -> f64 {
        let t = self.total_area();
        if t > 0.0 {
            100.0 * self.sub[n as usize].area / t
        } else {
            0.0
        }
    }

    /// The utilisation of `n`: the area of its cells over the area of their box, in percent.
    #[must_use]
    pub fn utilisation(&self, n: u32) -> Option<f64> {
        let s = &self.sub[n as usize];
        if !s.placed() {
            return None;
        }
        let w = (f64::from(s.bbox[2]) - f64::from(s.bbox[0])) / self.dbu_per_um;
        let h = (f64::from(s.bbox[3]) - f64::from(s.bbox[1])) / self.dbu_per_um;
        (w * h > 0.0).then(|| 100.0 * s.area / (w * h))
    }

    /// The node of the flat object `name` (a cell, a pin as `cell/pin`, a port): the instance whose
    /// path is the longest prefix of the name ending in `/`, or the top.
    #[must_use]
    pub fn node_of_name(&self, name: &str) -> u32 {
        HierRecord::scope_of(&self.paths, name).0
    }

    /// The placed cells, in instance row order.
    #[must_use]
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// The cells that may meet `b`: a superset of the cells whose rectangle touches it.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn candidates(&self, b: [i64; 4]) -> Result<Vec<u32>, Diagnostic> {
        self.grid.candidates(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digit_runs_order_as_numbers() {
        let mut v = vec!["gen[10]", "gen[2]", "gen[1]", "a", "gen[02]"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["a", "gen[1]", "gen[2]", "gen[02]", "gen[10]"]);
    }

    #[test]
    fn a_glob_reads_star_and_question_mark() {
        assert!(glob("*cache*", "wt_cache_subsystem"));
        assert!(glob("i_?lu", "i_alu"));
        assert!(!glob("i_?lu", "i_aalu"));
        assert!(glob("*", ""));
        assert!(!glob("cache", "wt_cache"));
    }
}
