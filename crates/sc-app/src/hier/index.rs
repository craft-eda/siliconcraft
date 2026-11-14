//! The hierarchy index of a view: the instance tree of the recorded hierarchy
//! (`sc_db::HierRecord`) with, per node, the cells, macros and area of its subtree, and the
//! node of every placed cell.
//!
//! Built once per content id by the first query that needs it. The rows of the record are in depth
//! first order, so the subtree of node `i` is the run `i..end[i]`. The cells are read in parallel in
//! chunks of `CHUNK` instance rows; a chunk gives its cells in row order and its counts as runs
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
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use sc_api::diag::Diagnostic;
use sc_db::hierarchy::NONE;
use sc_db::library::MasterClass;
use sc_db::{Design, HIER, HierRecord, MasterRef, PlaceStatus};

use super::cover::{Cover, Far};
use crate::codes::{HIER_MALFORMED, HIER_NONE};
use crate::grid::ItemGrid;
use crate::inspect::Mode;

/// Instance rows per task.
const CHUNK: usize = 16 * 1024;
/// Nodes per task of a match.
const MATCH_CHUNK: usize = 4096;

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
    /// The sums of the centre of each placed cell times its area, in DBU times square microns.
    pub wx: f64,
    /// As `wx` along y.
    pub wy: f64,
    /// The area of the placed cells in square microns.
    pub placed_area: f64,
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
            wx: 0.0,
            wy: 0.0,
            placed_area: 0.0,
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
        self.wx += o.wx;
        self.wy += o.wy;
        self.placed_area += o.placed_area;
        self.bbox = [
            self.bbox[0].min(o.bbox[0]),
            self.bbox[1].min(o.bbox[1]),
            self.bbox[2].max(o.bbox[2]),
            self.bbox[3].max(o.bbox[3]),
        ];
    }

    /// The area-weighted centre of the placed cells, in DBU.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a coordinate inside the die"
    )]
    pub fn centre(&self) -> Option<[i32; 2]> {
        (self.placed_area > 0.0).then(|| {
            [
                (self.wx / self.placed_area) as i32,
                (self.wy / self.placed_area) as i32,
            ]
        })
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
    /// The instance name, module, path and lower-case instance name and module of each node, as
    /// numbers of `strs` (a module is stored once; a lower-case form is the name itself when
    /// lower casing changes nothing).
    text: Vec<[u32; 5]>,
    strs: Strs,
    /// The trigrams of the lower-case names and modules: the filter reads its candidates from
    /// them.
    trigrams: super::trigram::Trigrams,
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
    /// The cells that are macros, as rows of `cells`.
    macros: Vec<u32>,
    dbu_per_um: f64,
    levels: u32,
    /// The raster levels and their pyramid for the world of the view; the lock is held only to
    /// find or add the slot, never while they are built.
    far: Mutex<Option<(sc_tiles::World, Arc<FarSlot>)>>,
    /// The most cells of a tile of a vector level: [`super::tile::VECTOR_MAX`], less in tests.
    vector_max: std::sync::atomic::AtomicUsize,
    found: Mutex<Vec<FoundEntry>>,
}

/// A cached answer of the filter: the mode and the pattern, and the matches.
type FoundEntry = ((Mode, String), Arc<Matches>);

/// The raster levels of one world and their pyramid, each made once: the levels first (the counts
/// of [`super::cover::densest`]), the pyramid after them. A tile of a vector level waits only for
/// the levels, never for the pyramid.
#[derive(Debug, Default)]
pub struct FarSlot {
    vector_from: OnceLock<Result<u8, Diagnostic>>,
    cover: OnceLock<Result<Option<Arc<Cover>>, Diagnostic>>,
}

/// The fields of `HierIndex::text`.
const NAME: usize = 0;
const MODULE: usize = 1;
const PATH: usize = 2;
const NAME_LC: usize = 3;
const MODULE_LC: usize = 4;

/// Interned strings: one text and the start of each string in it, so a node costs a few numbers
/// and not a box per string.
#[derive(Debug, Default)]
struct Strs {
    text: String,
    start: Vec<u32>,
    /// The strings stored once (the modules), only while the index is built.
    once: std::collections::HashMap<Box<str>, u32>,
}

impl Strs {
    fn push(&mut self, s: &str) -> u32 {
        if self.start.is_empty() {
            self.start.push(0);
        }
        self.text.push_str(s);
        self.start
            .push(u32::try_from(self.text.len()).unwrap_or(u32::MAX));
        (self.start.len() - 2) as u32
    }

    fn push_once(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.once.get(s) {
            return i;
        }
        let i = self.push(s);
        self.once.insert(Box::from(s), i);
        i
    }

    fn get(&self, i: u32) -> &str {
        let i = i as usize;
        &self.text[self.start[i] as usize..self.start[i + 1] as usize]
    }

    fn bytes(&self) -> usize {
        self.text.len() + 4 * self.start.len()
    }
}

/// The nodes whose name or module matches a pattern, in rank order (tree order outside `fuzzy`;
/// with `fuzzy` the best score first, then tree order), and how they group by parent.
#[derive(Debug, Default)]
pub struct Matches {
    /// Every match, in rank order.
    pub list: Vec<u32>,
    /// The matches of each parent in rank order (the top has none: it is under the key
    /// `u32::MAX`).
    pub by_parent: BTreeMap<u32, Vec<u32>>,
    /// The first [`GROUP_FIRST`] matches of every parent, in rank order.
    pub eligible: Vec<u32>,
    /// For the last eligible match of a parent with more: how many more it has.
    pub more: BTreeMap<u32, u32>,
    /// Where each eligible match is in `eligible`: a cursor is the match before the page.
    pub eligible_at: BTreeMap<u32, usize>,
    /// Where each match is in the matches of its parent.
    pub group_at: BTreeMap<u32, usize>,
    /// With `fuzzy`: the score of each match.
    pub scores: BTreeMap<u32, u32>,
}

/// Matches of each parent shown before the row that offers more.
pub const GROUP_FIRST: usize = 10;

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
                let da = &x[..i][x[..i].iter().take_while(|c| **c == b'0').count()..];
                let db = &y[..j][y[..j].iter().take_while(|c| **c == b'0').count()..];
                let o = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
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
            s.placed_area = area;
            s.wx = area * (f64::from(rect[0]) + f64::from(rect[2])) / 2.0;
            s.wy = area * (f64::from(rect[1]) + f64::from(rect[3])) / 2.0;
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
    /// `APP1423` when the design has no recorded hierarchy (it was not flattened), `APP1424` when
    /// the record is not a tree.
    #[allow(
        clippy::too_many_lines,
        reason = "one build: the nodes, the cells, the sums and the orders"
    )]
    pub fn build(d: &Design) -> Result<HierIndex, Diagnostic> {
        Self::build_with(d, CHUNK)
    }

    /// [`HierIndex::build`] with `chunk` instance rows per task.
    ///
    /// # Errors
    /// As [`HierIndex::build`].
    #[allow(
        clippy::too_many_lines,
        reason = "one build: the nodes, the cells, the sums and the orders"
    )]
    pub fn build_with(d: &Design, chunk: usize) -> Result<HierIndex, Diagnostic> {
        let chunk = chunk.max(1);
        let rec = d
            .ext::<HierRecord>(&HIER)
            .filter(|r| r.is_flat())
            .ok_or_else(|| {
                Diagnostic::new(
                    HIER_NONE,
                    "the design has no recorded hierarchy; run design.flatten first",
                )
            })?;
        let insts = rec.insts();
        let n = insts.len();
        let bad = || Diagnostic::new(HIER_MALFORMED, "the recorded hierarchy is not a tree");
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
        // The strings of the nodes, in one interned table (serial: one pass over the nodes that
        // copies their names, small next to the cells).
        let mut strs = Strs::default();
        let mut text: Vec<[u32; 5]> = Vec::with_capacity(n);
        for (i, h) in insts.iter().enumerate() {
            let nm = if i == 0 { top } else { rec.str(h.name) };
            let md = rec.str(h.module);
            let a = strs.push(nm);
            let b = strs.push_once(md);
            let c = strs.push(rec.str(h.path));
            let nl = nm.to_lowercase();
            let a_lc = if nl == nm { a } else { strs.push(&nl) };
            let ml = md.to_lowercase();
            let b_lc = if ml == md { b } else { strs.push_once(&ml) };
            text.push([a, b, c, a_lc, b_lc]);
        }
        strs.once = std::collections::HashMap::new();
        strs.text.shrink_to_fit();
        strs.start.shrink_to_fit();
        let trigrams = {
            let pairs: Vec<[&str; 2]> = text
                .iter()
                .map(|t| [strs.get(t[NAME_LC]), strs.get(t[MODULE_LC])])
                .collect();
            super::trigram::Trigrams::build(&pairs)
        };
        let name = |i: u32| strs.get(text[i as usize][NAME]);
        // Subtree sizes: a node is after its parent, so one backward pass.
        let mut end: Vec<u32> = (1..=n as u32).collect();
        for i in (1..n).rev() {
            let p = parent[i] as usize;
            end[p] = end[p].max(end[i]);
        }
        // The cells.
        let path_index = rec.path_index();
        let rows = d.insts.len() as usize;
        let starts: Vec<usize> = (0..rows).step_by(chunk).collect();
        let chunks = sc_kernel::try_map(&starts, |_, &lo| {
            Ok(read_chunk(d, &path_index, lo, rows.min(lo + chunk)))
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
            a.sort_by(|&x, &y| natural(name(x), name(y)).then(x.cmp(&y)));
            let mut b = a.clone();
            b.sort_by(|&x, &y| {
                sub[y as usize]
                    .area
                    .total_cmp(&sub[x as usize].area)
                    .then_with(|| natural(name(x), name(y)))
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
        let macros: Vec<u32> = (0..cells.len())
            .filter(|&i| cells[i].is_macro)
            .map(|i| i as u32)
            .collect();
        let dbu_per_um = d
            .libs
            .as_ref()
            .map_or(1.0, |l| f64::from(l.dbu_per_micron().max(1)));
        let levels = u32::from(depth.iter().copied().max().unwrap_or(0)) + 1;
        Ok(HierIndex {
            parent,
            depth,
            end,
            text,
            strs,
            trigrams,
            own,
            sub,
            kid_start,
            by_name,
            by_area,
            paths: path_index,
            row_node,
            cells,
            grid,
            macros,
            dbu_per_um,
            levels,
            far: Mutex::new(None),
            vector_max: std::sync::atomic::AtomicUsize::new(super::tile::VECTOR_MAX),
            found: Mutex::new(Vec::new()),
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
        self.strs.get(self.text[n as usize][NAME])
    }

    /// The module of `n`.
    #[must_use]
    pub fn module(&self, n: u32) -> &str {
        self.strs.get(self.text[n as usize][MODULE])
    }

    /// The path of `n`: empty for the top.
    #[must_use]
    pub fn path(&self, n: u32) -> &str {
        self.strs.get(self.text[n as usize][PATH])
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

    /// The nodes whose instance or module name matches `pat` read as `mode` (the meanings of
    /// `design.find`), cached for the last few patterns: a page, a count and the pages of each group
    /// are slices of one list. `glob` ignores case (the pattern is taken in lower case); `exact` is
    /// the whole instance or module name; `fuzzy` is the one matcher of names
    /// (`sc_core::fuzzy`), and a node scores the better of its instance and module name. The
    /// trigram index only narrows the candidates (a glob or an exact name: the nodes that hold the
    /// trigrams of its literal runs); what it cannot narrow (a fuzzy pattern, a glob without a
    /// trigram) is every node. The candidates are matched in parallel chunks that join in order;
    /// the cache is locked only to look up and to store, never while matching.
    #[must_use]
    pub fn matched(&self, mode: Mode, pat: &str) -> Arc<Matches> {
        let pat = if mode == Mode::Glob {
            pat.to_lowercase()
        } else {
            pat.to_owned()
        };
        let key = (mode, pat);
        {
            let mut cache = self
                .found
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(i) = cache.iter().position(|(p, _)| *p == key) {
                let hit = cache.remove(i);
                let m = Arc::clone(&hit.1);
                cache.push(hit);
                return m;
            }
        }
        let pat = key.1.as_str();
        let cands: Option<Vec<u32>> = match mode {
            Mode::Glob => self.trigrams.candidates(pat),
            Mode::Exact => self.trigrams.candidates(&pat.to_lowercase()),
            Mode::Fuzzy => None,
        };
        let n = cands.as_ref().map_or(self.len() as usize, Vec::len);
        let at = |i: usize| cands.as_ref().map_or(i as u32, |c| c[i]);
        let fuzzy = sc_core::fuzzy::Fuzzy::new(pat);
        // Per chunk the matches and their scores (a score of 0 outside `fuzzy`), in node order.
        let parts = sc_kernel::map_range(n.div_ceil(MATCH_CHUNK), |c| {
            let mut fz = fuzzy.clone();
            let mut out: Vec<(u32, u32)> = Vec::new();
            for i in c * MATCH_CHUNK..n.min((c + 1) * MATCH_CHUNK) {
                let node = at(i);
                let t = &self.text[node as usize];
                let hit = match mode {
                    Mode::Glob => [t[NAME_LC], t[MODULE_LC]]
                        .iter()
                        .any(|&s| sc_core::names::glob(pat, self.strs.get(s)))
                        .then_some(0),
                    Mode::Exact => [t[NAME], t[MODULE]]
                        .iter()
                        .any(|&s| self.strs.get(s) == pat)
                        .then_some(0),
                    Mode::Fuzzy => fz.as_mut().and_then(|f| {
                        let a = f.score(self.strs.get(t[NAME]));
                        let b = f.score(self.strs.get(t[MODULE]));
                        a.max(b)
                    }),
                };
                if let Some(s) = hit {
                    out.push((node, s));
                }
            }
            out
        });
        let mut ranked: Vec<(u32, u32)> = parts.into_iter().flatten().collect();
        // Best first: the score, then the node (tree order); a total order, so the same at any
        // thread count. Outside `fuzzy` every score is 0 and this is tree order.
        sc_kernel::sort_by_key(&mut ranked, |&(node, s)| (u32::MAX - s, node));
        let m = Arc::new(self.group(&ranked, mode == Mode::Fuzzy));
        let mut cache = self
            .found
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !cache.iter().any(|(p, _)| *p == key) {
            if cache.len() == 4 {
                cache.remove(0);
            }
            cache.push((key, Arc::clone(&m)));
        }
        m
    }

    /// The matches `ranked` (node and score, best first) laid out for the pages: by parent, the first
    /// [`GROUP_FIRST`] of each in rank order with the count of the rest, and where each is; the
    /// scores with `fuzzy`. Serial: it costs the matches, not the hierarchy.
    fn group(&self, ranked: &[(u32, u32)], fuzzy: bool) -> Matches {
        let list: Vec<u32> = ranked.iter().map(|r| r.0).collect();
        let mut by_parent: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &m in &list {
            by_parent
                .entry(self.parent[m as usize])
                .or_default()
                .push(m);
        }
        let rank: BTreeMap<u32, usize> = list.iter().enumerate().map(|(i, &m)| (m, i)).collect();
        let mut eligible = Vec::new();
        let mut rest = BTreeMap::new();
        for g in by_parent.values() {
            eligible.extend(g.iter().take(GROUP_FIRST).copied());
            if g.len() > GROUP_FIRST {
                rest.insert(g[GROUP_FIRST - 1], (g.len() - GROUP_FIRST) as u32);
            }
        }
        eligible.sort_unstable_by_key(|m| rank[m]);
        let eligible_at = eligible.iter().enumerate().map(|(i, &m)| (m, i)).collect();
        let group_at = by_parent
            .values()
            .flat_map(|g| g.iter().enumerate().map(|(i, &m)| (m, i)))
            .collect();
        let scores = if fuzzy {
            ranked.iter().copied().collect()
        } else {
            BTreeMap::new()
        };
        Matches {
            list,
            by_parent,
            eligible,
            more: rest,
            eligible_at,
            group_at,
            scores,
        }
    }

    /// The bytes of the strings of the nodes (names, modules, paths and their lower-case forms)
    /// and of their numbers.
    #[must_use]
    pub fn string_bytes(&self) -> usize {
        self.strs.bytes() + 20 * self.text.len()
    }

    /// The bytes of the trigram index of the filter.
    #[must_use]
    pub fn trigram_bytes(&self) -> usize {
        self.trigrams.bytes()
    }

    /// The slot of the raster levels of `world`: the lock is held only to find or add it. The world
    /// of a content id does not change; another world starts a new slot.
    fn far_slot(&self, world: &sc_tiles::World) -> Arc<FarSlot> {
        let mut held = self
            .far
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match held.as_ref() {
            Some((w, s)) if w == world => Arc::clone(s),
            _ => {
                let s = Arc::new(FarSlot::default());
                *held = Some((*world, Arc::clone(&s)));
                s
            }
        }
    }

    /// Tiles of vector levels of at most `n` cells, for the tests (before the first tile).
    #[cfg(test)]
    pub(crate) fn set_vector_max(&self, n: usize) {
        self.vector_max
            .store(n, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the pyramid of `world` is built (for the tests of who builds it).
    #[must_use]
    pub fn cover_built(&self, world: &sc_tiles::World) -> bool {
        self.far_slot(world).cover.get().is_some()
    }

    /// The first vector level of the colour layer over `world` ([`Far::vector_from`]), decided
    /// once; a second caller waits for the first.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn vector_from(&self, world: &sc_tiles::World) -> Result<u8, Diagnostic> {
        self.far_slot(world)
            .vector_from
            .get_or_init(|| {
                let most = self.vector_max.load(std::sync::atomic::Ordering::Relaxed);
                Far::vector_from(&self.cells, world, most)
            })
            .clone()
    }

    /// The coverage pyramid of the raster levels over `world` (its base from [`Far::base`]), built
    /// once: by the background build that starts after the index ([`super::ViewHier`]), or by the
    /// first raster tile, which then waits for it. None without a raster level.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn cover(&self, world: &sc_tiles::World) -> Result<Option<Arc<Cover>>, Diagnostic> {
        let vector_from = self.vector_from(world)?;
        self.far_slot(world)
            .cover
            .get_or_init(|| match vector_from.checked_sub(1) {
                Some(finest) => {
                    let base = Far::base(&self.cells, world, finest);
                    Cover::build(&self.cells, world, base).map(|c| c.map(Arc::new))
                }
                None => Ok(None),
            })
            .clone()
    }

    /// The cells that are macros, as rows of [`HierIndex::cells`].
    #[must_use]
    pub fn macros(&self) -> &[u32] {
        &self.macros
    }

    /// The first child of `node` in tree order that is past `n`: the end of `n`'s subtree.
    #[must_use]
    pub fn is_ancestor(&self, a: u32, n: u32) -> bool {
        n > a && n < self.end[a as usize]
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
}
