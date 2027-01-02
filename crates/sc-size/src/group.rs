//! One size group: the discrete sizes of a cell family as one continuous coordinate, with the
//! per-arc fits of the NLDM tables: `env`, a minorant of every size's table (a bound), and `ls`,
//! the least squares estimate (no bound).
//!
//! The coordinate of size `i` is `x_i = C_ref,i / C_ref,min` with `C_ref` the capacitance of the
//! first input pin that has one. The delay and the output slew of each arc and edge are
//! max-monomials in the input slew, the load and `x` ([`crate::fit`]), taken from the tables of
//! all sizes of the group at once, so the size is a variable of the fit and not a table index.
//! Pin capacitance and area are linear in `x`, `env` with the least ratio over the sizes:
//!
//! - pin capacitance `c_pin * x` with `c_pin = min_i C_pin,i / x_i`;
//! - area `a_g * x` with `a_g = min_i area_i / x_i`.
//!
//! Provenance: sizes as a continuous variable with posynomial delay is TILOS (Fishburn and
//! Dunlop) and Boyd et al., "Digital Circuit Optimization via Geometric Programming", 2005; the
//! form of the fits is max-affine on the logarithms (Magnani and Boyd, 2009; Hoburg, Kirschen and
//! Abbeel, 2016), see [`crate::fit`].

use craft_api::diag::Diagnostic;
use craft_db::library::{ArcKind, Master, PinDirection, Sense, Table};

use crate::codes::{
    FIT_FAILED, GROUP_MISMATCH, NO_LIBRARY_DATA, NO_REFERENCE, NO_TRANSITION_LIMIT, TABLE_UNUSABLE,
};
use crate::fit::{
    Grid, PIECES_DELAY, PIECES_SLEW, Pieces, SizeTable, axis_points, estimate_of, minorant_of,
};

/// The two models: `Env` is below the table of every discrete size, `Ls` is the least squares
/// estimate of the same form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// The minorant of the tables.
    Env,
    /// The least squares estimate, no bound.
    Ls,
}

impl Model {
    /// Both models, `Env` first.
    pub const ALL: [Model; 2] = [Model::Env, Model::Ls];

    /// The index into the per-model arrays.
    #[must_use]
    pub fn idx(self) -> usize {
        match self {
            Model::Env => 0,
            Model::Ls => 1,
        }
    }

    /// The name in tables.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Model::Env => "env",
            Model::Ls => "ls",
        }
    }
}

/// One cell of a group: the caller's ID of it and its master.
#[derive(Clone, Copy, Debug)]
pub struct Member<'a> {
    /// The caller's ID of the cell (the raw library cell ID).
    pub id: u32,
    /// The master.
    pub master: &'a Master,
}

/// The model of one arc for one output edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    /// The least input slew of the domain in ps: the largest first slew of the tables.
    pub s_lo: f64,
    /// The greatest input slew of the domain in ps: the smaller of the transition limit and the
    /// smallest last slew of the tables.
    pub s_hi: f64,
    /// The least load of the tables per unit of size, `min_i C_lo,i / x_i`, in fF.
    pub c_lo_ref: f64,
    /// The delay, by [`Model::idx`].
    pub delay: [Pieces; 2],
    /// The output slew, by [`Model::idx`].
    pub slew: [Pieces; 2],
}

impl Edge {
    /// The slew and load a model is taken at. `Env` has no lower clamp (its pieces do not fall
    /// in the slew or the load, so a smaller argument is a smaller value) and clamps the slew
    /// from above to the domain (a larger one is outside the claim); `Ls` clamps the slew to the
    /// domain and the load from below to the tables of the size.
    fn args(&self, m: Model, s_ps: f64, c_ff: f64, x: f64) -> (f64, f64) {
        match m {
            Model::Env => (s_ps.min(self.s_hi), c_ff),
            Model::Ls => (
                s_ps.max(self.s_lo).min(self.s_hi),
                c_ff.max(self.c_lo_ref * x),
            ),
        }
    }

    /// The slew clamped to the domain.
    #[must_use]
    pub fn clamp(&self, s_ps: f64) -> f64 {
        s_ps.max(self.s_lo).min(self.s_hi)
    }

    /// The delay in ps at input slew `s_ps`, load `c_ff` and size coordinate `x`.
    #[must_use]
    pub fn delay_ps(&self, m: Model, s_ps: f64, c_ff: f64, x: f64) -> f64 {
        let (s, c) = self.args(m, s_ps, c_ff, x);
        self.delay[m.idx()].eval(s, c, x)
    }

    /// The output slew in ps at input slew `s_ps`, load `c_ff` and size coordinate `x`.
    #[must_use]
    pub fn slew_ps(&self, m: Model, s_ps: f64, c_ff: f64, x: f64) -> f64 {
        let (s, c) = self.args(m, s_ps, c_ff, x);
        self.slew[m.idx()].eval(s, c, x)
    }
}

/// One timing arc of the group with the model of its output edges (0 rise, 1 fall).
#[derive(Clone, Debug, PartialEq)]
pub struct ArcModel {
    /// Index of the `from` pin of the master.
    pub from: u16,
    /// Index of the `to` pin.
    pub to: u16,
    /// The kind of the arc.
    pub kind: ArcKind,
    /// How the output moves when the input rises.
    pub sense: Sense,
    /// The edge models by output edge; `None` for an edge the arc has no table for.
    pub edge: [Option<Edge>; 2],
}

/// The model minus the table at the nodes of the tables of every size of a group.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableErrors {
    /// Delay: model minus table in ps.
    pub delay_ps: Vec<f64>,
    /// Delay: (model minus table) over the table.
    pub delay_rel: Vec<f64>,
    /// Output slew: model minus table in ps.
    pub slew_ps: Vec<f64>,
    /// Output slew: (model minus table) over the table.
    pub slew_rel: Vec<f64>,
}

impl TableErrors {
    fn extend(&mut self, o: TableErrors) {
        self.delay_ps.extend(o.delay_ps);
        self.delay_rel.extend(o.delay_rel);
        self.slew_ps.extend(o.slew_ps);
        self.slew_rel.extend(o.slew_rel);
    }
}

/// The sizes of one cell family.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// The caller's IDs of the cells, in the order given.
    pub ids: Vec<u32>,
    /// The size coordinate of each cell, at least 1.
    pub x: Vec<f64>,
    /// The greatest coordinate.
    pub x_max: f64,
    /// The area of each cell in um^2.
    pub area_um2: Vec<f64>,
    /// The area coefficient by model: area is `a * x`.
    pub area_per_x: [f64; 2],
    /// The pin capacitance coefficient by model and pin: `c_pin * x` in fF.
    pub pin_cap: [Vec<f64>; 2],
    /// The reference pin of the coordinate, `None` for a group of one cell with no input.
    pub ref_pin: Option<u16>,
    /// The arcs with a delay table of kind combinational or clock edge, in master order.
    pub arcs: Vec<ArcModel>,
    /// The error of each model against the tables, by [`Model::idx`].
    pub table_err: [TableErrors; 2],
}

fn mismatch(m: &Master, what: &str) -> Diagnostic {
    Diagnostic::new(GROUP_MISMATCH, format!("{}: {what}", m.name))
}

/// The delay and transition tables of arc `ai` for output edge `e`.
fn pick(m: &Master, ai: usize, e: usize) -> (Option<&Table>, Option<&Table>) {
    let t = &m.arcs[ai].tables;
    if e == 0 {
        (t.cell_rise.as_ref(), t.rise_transition.as_ref())
    } else {
        (t.cell_fall.as_ref(), t.fall_transition.as_ref())
    }
}

fn grid_of(m: &Master, ai: usize, t: &Table) -> Result<Grid, Diagnostic> {
    Grid::of(t).ok_or_else(|| {
        Diagnostic::new(
            TABLE_UNUSABLE,
            format!("{}: arc {ai} has a table the model cannot read", m.name),
        )
    })
}

/// The model of one edge with its errors at the nodes of the tables.
type EdgeFit = Option<(Edge, [TableErrors; 2])>;

fn edge_model(
    members: &[Member<'_>],
    xs: &[f64],
    arc_idx: &[usize],
    e: usize,
    default_max: Option<f64>,
) -> Result<EdgeFit, Diagnostic> {
    let m0 = members[0].master;
    let present = pick(m0, arc_idx[0], e).0.is_some();
    let mut delay = Vec::with_capacity(members.len());
    let mut slew = Vec::with_capacity(members.len());
    let mut s_max = f64::INFINITY;
    for (i, mem) in members.iter().enumerate() {
        let m = mem.master;
        let (d, s) = pick(m, arc_idx[i], e);
        if d.is_some() != present {
            return Err(mismatch(
                m,
                "the output edges that have a delay table differ",
            ));
        }
        let Some(d) = d else { continue };
        let Some(s) = s else {
            return Err(Diagnostic::new(
                NO_REFERENCE,
                format!("{}: arc {} has no output slew table", m.name, arc_idx[i]),
            ));
        };
        let from = m.arcs[arc_idx[i]].from;
        let limit = m
            .pins
            .get(usize::from(from))
            .and_then(|p| p.max_transition_ps)
            .or(default_max);
        let Some(limit) = limit else {
            return Err(Diagnostic::new(
                NO_TRANSITION_LIMIT,
                format!(
                    "{}: pin {} has no max_transition",
                    m.name,
                    m.pins
                        .get(usize::from(from))
                        .map_or("?", |p| p.name.as_str())
                ),
            ));
        };
        s_max = s_max.min(limit);
        delay.push(SizeTable {
            grid: grid_of(m, arc_idx[i], d)?,
            x: xs[i],
            c_hi: f64::INFINITY,
        });
        slew.push(SizeTable {
            grid: grid_of(m, arc_idx[i], s)?,
            x: xs[i],
            c_hi: f64::INFINITY,
        });
    }
    if !present {
        return Ok(None);
    }
    // The slew domain: the largest first slew to the smaller of the transition limit and the
    // smallest last slew of the tables that have a slew axis.
    let axis: Vec<&Grid> = delay
        .iter()
        .chain(&slew)
        .map(|t| &t.grid)
        .filter(|g| g.has_s)
        .collect();
    let (s_lo, s_hi) = if axis.is_empty() {
        (1.0, 1.0)
    } else {
        let lo = axis
            .iter()
            .map(|g| g.s[0])
            .fold(f64::NEG_INFINITY, f64::max);
        let hi = axis
            .iter()
            .map(|g| g.s[g.s.len() - 1])
            .fold(f64::INFINITY, f64::min)
            .min(s_max);
        // The tables stop rising in the slew: the delay of a slow input can fall below zero.
        let rising = axis
            .iter()
            .map(|g| g.rising_up_to())
            .fold(f64::INFINITY, f64::min);
        (lo, hi.min(rising))
    };
    if s_hi < s_lo || s_lo <= 0.0 {
        return Err(mismatch(
            m0,
            &format!("empty slew domain [{s_lo}, {s_hi}] of arc {}", arc_idx[0]),
        ));
    }
    // The loads of each size up to which its output slew is within the transition limit.
    for (d, sl) in delay.iter_mut().zip(slew.iter_mut()) {
        let lim = sl.grid.load_limit(s_lo, s_max);
        d.c_hi = lim;
        sl.c_hi = lim;
    }
    let c_lo_ref = delay
        .iter()
        .chain(&slew)
        .filter(|t| t.grid.has_c)
        .map(|t| t.grid.c[0] / t.x)
        .fold(f64::INFINITY, f64::min);
    let c_lo_ref = if c_lo_ref.is_finite() { c_lo_ref } else { 1.0 };
    let fail = |what: &str| {
        Diagnostic::new(
            FIT_FAILED,
            format!("{}: arc {} {what} fit", m0.name, arc_idx[0]),
        )
    };
    let d_min = minorant_of(&delay, s_lo, s_hi, PIECES_DELAY)
        .map_err(|e| fail(&format!("delay bound {e:?}")))?;
    let s_min = minorant_of(&slew, s_lo, s_hi, PIECES_SLEW)
        .map_err(|e| fail(&format!("slew bound {e:?}")))?;
    // The estimate is fitted on the region of the library's own fitted lines (gains and slews of
    // `lib.fit.*`, the region the cell delay model samples), when the arcs have those fits: the
    // operating region of a stage, not the far corners of the tables.
    let (mut delay_ls, mut slew_ls) = (delay.clone(), slew.clone());
    let mut s_hi_ls = 0.0_f64;
    for (i, mem) in members.iter().enumerate() {
        let m = mem.master;
        let arc = &m.arcs[arc_idx[i]];
        let fit = arc.fit.as_ref().and_then(|f| {
            if e == 0 {
                f.rise.as_ref()
            } else {
                f.fall.as_ref()
            }
        });
        let Some(fit) = fit else {
            s_hi_ls = f64::INFINITY;
            continue;
        };
        let c_in = m.gain_cap_ff(arc.from);
        if c_in > 0.0 {
            let c_top = fit.gain_hi * c_in;
            delay_ls[i].c_hi = delay_ls[i].c_hi.min(c_top);
            slew_ls[i].c_hi = slew_ls[i].c_hi.min(c_top);
        }
        s_hi_ls = s_hi_ls.max(fit.slew_hi_ps);
    }
    let s_hi_ls = if s_hi_ls > 0.0 {
        s_hi_ls.min(s_hi).max(s_lo)
    } else {
        s_hi
    };
    let d_ls = estimate_of(&delay_ls, s_lo, s_hi_ls, PIECES_DELAY)
        .map_err(|e| fail(&format!("delay estimate {e:?}")))?;
    let s_ls = estimate_of(&slew_ls, s_lo, s_hi_ls, PIECES_SLEW)
        .map_err(|e| fail(&format!("slew estimate {e:?}")))?;
    let edge = Edge {
        s_lo,
        s_hi,
        c_lo_ref,
        delay: [d_min, d_ls],
        slew: [s_min, s_ls],
    };
    let mut errs = [TableErrors::default(), TableErrors::default()];
    for m in Model::ALL {
        let o = &mut errs[m.idx()];
        for (tabs, is_delay) in [(&delay, true), (&slew, false)] {
            for t in tabs {
                let ss = if t.grid.has_s {
                    axis_points(&t.grid.s, 1, s_lo, s_hi)
                } else {
                    vec![1.0]
                };
                for &s in &ss {
                    for &c in t.grid.c.iter().filter(|c| **c <= t.c_hi) {
                        let table = t.grid.at(s, c);
                        let model = if is_delay {
                            edge.delay_ps(m, s, c, t.x)
                        } else {
                            edge.slew_ps(m, s, c, t.x)
                        };
                        let (abs, rel) = (model - table, (model - table) / table);
                        if is_delay {
                            o.delay_ps.push(abs);
                            o.delay_rel.push(rel);
                        } else {
                            o.slew_ps.push(abs);
                            o.slew_rel.push(rel);
                        }
                    }
                }
            }
        }
    }
    Ok(Some((edge, errs)))
}

fn sized_arc(m: &Master, i: usize) -> bool {
    let a = &m.arcs[i];
    (a.tables.cell_rise.is_some() || a.tables.cell_fall.is_some())
        && matches!(
            a.kind,
            ArcKind::Combinational | ArcKind::RisingEdge | ArcKind::FallingEdge
        )
}

impl Group {
    /// The group of `members` (at least one cell, all of the same pins and arcs).
    /// `default_max_transition_ps` is the library default for a pin without a limit.
    ///
    /// # Errors
    /// `SIZ0003`, `SIZ0004`, `SIZ0006`, `SIZ0008`, `SIZ0010` and `SIZ0011` as `codes` describes:
    /// the group has no model then.
    pub fn build(
        members: &[Member<'_>],
        default_max_transition_ps: Option<f64>,
    ) -> Result<Group, Diagnostic> {
        let Some(first) = members.first() else {
            return Err(Diagnostic::new(NO_LIBRARY_DATA, "a group with no cell"));
        };
        let m0 = first.master;
        for mem in members {
            if mem.master.pins.len() != m0.pins.len() {
                return Err(mismatch(mem.master, "the pin lists differ"));
            }
        }
        let ref_pin = m0
            .pins
            .iter()
            .position(|p| {
                matches!(p.direction, PinDirection::Input | PinDirection::Inout) && p.cap_ff > 0.0
            })
            .and_then(|i| u16::try_from(i).ok());
        let x = match ref_pin {
            Some(rp) => {
                let caps: Vec<f64> = members
                    .iter()
                    .map(|m| m.master.pins[usize::from(rp)].cap_ff)
                    .collect();
                let least = caps.iter().copied().fold(f64::INFINITY, f64::min);
                if least <= 0.0 {
                    return Err(Diagnostic::new(
                        NO_LIBRARY_DATA,
                        format!("{}: a reference pin capacitance is not positive", m0.name),
                    ));
                }
                caps.iter().map(|c| c / least).collect::<Vec<f64>>()
            }
            None if members.len() == 1 => vec![1.0],
            None => {
                return Err(Diagnostic::new(
                    NO_REFERENCE,
                    format!("{}: the group has no input pin with a capacitance", m0.name),
                ));
            }
        };
        let x_max = x.iter().copied().fold(1.0, f64::max);
        let mut area = Vec::with_capacity(members.len());
        for mem in members {
            let Some(a) = mem.master.area_um2.filter(|a| a.is_finite()) else {
                return Err(Diagnostic::new(
                    NO_LIBRARY_DATA,
                    format!("{}: no area", mem.master.name),
                ));
            };
            area.push(a);
        }
        let sxx: f64 = x.iter().map(|v| v * v).sum();
        let lsq = |v: &[f64]| v.iter().zip(&x).map(|(a, b)| a * b).sum::<f64>() / sxx;
        let min_ratio = |v: &[f64]| {
            v.iter()
                .zip(&x)
                .map(|(a, b)| a / b)
                .fold(f64::INFINITY, f64::min)
        };
        let area_per_x = [min_ratio(&area), lsq(&area)];
        let mut env = Vec::new();
        let mut ls = Vec::new();
        for k in 0..m0.pins.len() {
            let caps: Vec<f64> = members.iter().map(|m| m.master.pins[k].cap_ff).collect();
            env.push(min_ratio(&caps));
            ls.push(lsq(&caps));
        }
        // The arcs with a table, equal in every member.
        let idx: Vec<Vec<usize>> = members
            .iter()
            .map(|m| {
                (0..m.master.arcs.len())
                    .filter(|&i| sized_arc(m.master, i))
                    .collect()
            })
            .collect();
        let mut arcs = Vec::new();
        let mut table_err = [TableErrors::default(), TableErrors::default()];
        for (j, &ai) in idx[0].iter().enumerate() {
            let a0 = &m0.arcs[ai];
            let mut at = Vec::with_capacity(members.len());
            for (mem, ix) in members.iter().zip(&idx) {
                let Some(&i) = ix.get(j) else {
                    return Err(mismatch(mem.master, "the number of timing arcs differs"));
                };
                let a = &mem.master.arcs[i];
                if (a.from, a.to, a.kind, a.sense, &a.when)
                    != (a0.from, a0.to, a0.kind, a0.sense, &a0.when)
                {
                    return Err(mismatch(
                        mem.master,
                        "an arc differs in pins, kind, sense or condition",
                    ));
                }
                at.push(i);
            }
            let mut edge = [None, None];
            for (e, slot) in edge.iter_mut().enumerate() {
                if let Some((ed, errs)) =
                    edge_model(members, &x, &at, e, default_max_transition_ps)?
                {
                    *slot = Some(ed);
                    for (t, o) in table_err.iter_mut().zip(errs) {
                        t.extend(o);
                    }
                }
            }
            arcs.push(ArcModel {
                from: a0.from,
                to: a0.to,
                kind: a0.kind,
                sense: a0.sense,
                edge,
            });
        }
        for (mem, ix) in members.iter().zip(&idx) {
            if ix.len() != idx[0].len() {
                return Err(mismatch(mem.master, "the number of timing arcs differs"));
            }
        }
        Ok(Group {
            ids: members.iter().map(|m| m.id).collect(),
            x,
            x_max,
            area_um2: area,
            area_per_x,
            pin_cap: [env, ls],
            ref_pin,
            arcs,
            table_err,
        })
    }

    /// The position of cell `id` in the group.
    #[must_use]
    pub fn index_of(&self, id: u32) -> Option<usize> {
        self.ids.iter().position(|&i| i == id)
    }
}
