//! One size group: the discrete sizes of a cell family as one continuous coordinate, with the
//! optimistic envelope (`env`, a bound) and the least-squares model (`ls`, not a bound) of the
//! fitted delay and output slew lines.
//!
//! The coordinate of size `i` is `x_i = C_ref,i / C_ref,min` with `C_ref` the capacitance of the
//! first input pin that has one. Every coefficient of `env` is a minimum over the sizes, so at
//! each discrete size `env` is at most that size's fitted value (sections 4.2 of the plan):
//!
//! - pin capacitance `c_pin * x` with `c_pin = min_i C_pin,i / x_i`;
//! - load term of the delay `r * C_load / x` with `r = min_i b_i * x_i / C_in,arc,i`, and the same
//!   form for the load term of the output slew (`g`);
//! - the part of the delay that depends on the input slew, `phi_i(s) = a_i + c_i*s + e_i*ln(s)`,
//!   on the domain `[s_lo, s_hi]` by two lower bounds, `M0` (its least value over the domain and
//!   the sizes) and `M1` (an affine nondecreasing minorant: the chord of the minimum over the
//!   sizes of one minorant per size). The model takes their maximum;
//! - area `a_g * x` with `a_g = min_i area_i / x_i`.
//!
//! Provenance: the form of the delay and output slew lines is Sutherland, Sproull and Harris,
//! "Logical Effort", 1999; sizes as a continuous variable with posynomial delay is TILOS
//! (Fishburn and Dunlop) and Boyd et al., "Digital Circuit Optimization via Geometric
//! Programming", 2005. The envelope and the minorants are ours and stated here.

use sc_api::diag::Diagnostic;
use sc_db::library::{ArcKind, Fit, Master, PinDirection, Sense, SlewFit};

use crate::codes::{
    GROUP_MISMATCH, NEGATIVE_LOAD_SLOPE, NEGATIVE_SLEW_LOAD_SLOPE, NEGATIVE_SLEW_TERM,
    NO_LIBRARY_DATA, NO_REFERENCE, NO_TRANSITION_LIMIT, SLEW_PART_FALLS,
};

/// The two models: `Env` bounds every discrete sizing from below, `Ls` is the least-squares
/// continuous model of the same form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// The optimistic envelope.
    Env,
    /// The least-squares model, a continuous optimum and no bound.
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

/// The delay of one arc and output edge in one model: `max(p_const, p0 + q*s) + r*C_load/x`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DelayCoef {
    /// `M0`, the constant lower bound of the slew part (`-inf` for `ls`).
    pub p_const: f64,
    /// `M1`: the value at slew 0 of the affine minorant (the fitted plane for `ls`).
    pub p0: f64,
    /// `M1`: the slope in the input slew, at least 0 for `env`.
    pub q: f64,
    /// The load coefficient in ps per fF of load at `x = 1`.
    pub r: f64,
}

/// The output slew of one arc and output edge in one model: `f + g*C_load/x + k*s`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlewCoef {
    /// The constant.
    pub f: f64,
    /// The load coefficient in ps per fF at `x = 1`.
    pub g: f64,
    /// The input slew slope.
    pub k: f64,
}

/// The model of one arc for one output edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    /// The least input slew of the domain in ps.
    pub s_lo: f64,
    /// The greatest input slew of the domain in ps.
    pub s_hi: f64,
    /// The delay, by [`Model::idx`].
    pub delay: [DelayCoef; 2],
    /// The output slew, by [`Model::idx`].
    pub slew: [SlewCoef; 2],
}

impl Edge {
    /// The slew clamped to the domain.
    #[must_use]
    pub fn clamp(&self, s_ps: f64) -> f64 {
        s_ps.max(self.s_lo).min(self.s_hi)
    }

    /// The delay in ps at input slew `s_ps`, load `c_ff` and size coordinate `x`.
    #[must_use]
    pub fn delay_ps(&self, m: Model, s_ps: f64, c_ff: f64, x: f64) -> f64 {
        let d = self.delay[m.idx()];
        let s = self.clamp(s_ps);
        d.p_const.max(d.p0 + d.q * s) + d.r * c_ff / x
    }

    /// The output slew in ps at input slew `s_ps`, load `c_ff` and size coordinate `x`.
    #[must_use]
    pub fn slew_ps(&self, m: Model, s_ps: f64, c_ff: f64, x: f64) -> f64 {
        let o = self.slew[m.idx()];
        o.f + o.g * c_ff / x + o.k * self.clamp(s_ps)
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
    /// The edge models by output edge; `None` for an edge the arc has no fit for.
    pub edge: [Option<Edge>; 2],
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
    /// The arcs with a fitted delay of kind combinational or clock edge, in master order.
    pub arcs: Vec<ArcModel>,
}

fn mismatch(m: &Master, what: &str) -> Diagnostic {
    Diagnostic::new(GROUP_MISMATCH, format!("{}: {what}", m.name))
}

/// The least value of `a + c*s + e*ln(s)` on `[lo, hi]`: at an end or at the stationary point.
#[must_use]
pub fn phi_min(a: f64, c: f64, e: f64, lo: f64, hi: f64) -> f64 {
    let phi = |s: f64| a + c * s + e * libm::log(s);
    let mut v = phi(lo).min(phi(hi));
    if c != 0.0 {
        let s = -e / c;
        if s > lo && s < hi {
            v = v.min(phi(s));
        }
    }
    v
}

/// A nondecreasing affine minorant `p + q*s` of `a + c*s + e*ln(s)` on `[lo, hi]`, as `(p, q)`.
///
/// `e > 0` (concave): the chord over the domain. `e < 0` (convex): the tangent at the geometric
/// middle of the domain. `e = 0`: the line. A minorant with a negative slope is replaced by the
/// least value over the domain (slope 0).
#[must_use]
pub fn minorant(a: f64, c: f64, e: f64, lo: f64, hi: f64) -> (f64, f64) {
    let phi = |s: f64| a + c * s + e * libm::log(s);
    let flat = || (phi_min(a, c, e, lo, hi), 0.0);
    let (p, q) = if e == 0.0 {
        (a, c)
    } else if hi <= lo {
        return flat();
    } else if e > 0.0 {
        let q = (phi(hi) - phi(lo)) / (hi - lo);
        (phi(lo) - q * lo, q)
    } else {
        let s0 = libm::sqrt(lo * hi);
        let q = c + e / s0;
        (phi(s0) - q * s0, q)
    };
    if q < 0.0 { flat() } else { (p, q) }
}

/// The envelope of the minorants of several sizes: the chord through the minimum of the pieces
/// at both ends of the domain. The minimum of affine functions is concave, so the chord lies
/// below it on the domain. A chord with a negative slope is replaced by its value at `hi`.
#[must_use]
pub fn chord_envelope(pieces: &[(f64, f64)], lo: f64, hi: f64) -> (f64, f64) {
    let at = |s: f64| {
        pieces
            .iter()
            .map(|&(p, q)| p + q * s)
            .fold(f64::INFINITY, f64::min)
    };
    let (v_lo, v_hi) = (at(lo), at(hi));
    if hi <= lo {
        return (v_lo.min(v_hi), 0.0);
    }
    let q = (v_hi - v_lo) / (hi - lo);
    if q < 0.0 {
        (v_hi, 0.0)
    } else {
        (v_lo - q * lo, q)
    }
}

/// One member's view of an arc edge.
struct Line<'a> {
    fit: &'a Fit,
    slew: &'a SlewFit,
    cin: f64,
    x: f64,
}

/// The ordinary least squares line through `(s_j, y_j)`: `(p, q)`.
fn ols(s: &[f64], y: &[f64]) -> (f64, f64) {
    let n = s.len() as f64;
    let (sm, ym) = (s.iter().sum::<f64>() / n, y.iter().sum::<f64>() / n);
    let var: f64 = s.iter().map(|v| (v - sm) * (v - sm)).sum();
    if var <= 0.0 {
        return (ym, 0.0);
    }
    let cov: f64 = s.iter().zip(y).map(|(a, b)| (a - sm) * (b - ym)).sum();
    let q = cov / var;
    (ym - q * sm, q)
}

type Pair<'a> = (Option<&'a Fit>, Option<&'a SlewFit>);

/// The delay and output slew fits of arc `ai` for output edge `e`.
fn pick(m: &Master, ai: usize, e: usize) -> Option<Pair<'_>> {
    m.arcs[ai].fit.as_ref().map(|f| {
        if e == 0 {
            (f.rise.as_ref(), f.rise_slew.as_ref())
        } else {
            (f.fall.as_ref(), f.fall_slew.as_ref())
        }
    })
}

fn edge_model(
    members: &[Member<'_>],
    xs: &[f64],
    arc_idx: &[usize],
    e: usize,
    default_max: Option<f64>,
) -> Result<Option<Edge>, Diagnostic> {
    let m0 = members[0].master;
    let present = pick(m0, arc_idx[0], e).is_some_and(|(f, _)| f.is_some());
    let mut lines = Vec::with_capacity(members.len());
    let mut s_max = f64::INFINITY;
    for (i, mem) in members.iter().enumerate() {
        let m = mem.master;
        let (f, s) = pick(m, arc_idx[i], e).unwrap_or((None, None));
        if f.is_some() != present {
            return Err(mismatch(m, "the output edges that have a delay fit differ"));
        }
        let Some(fit) = f else { continue };
        let Some(slew) = s else {
            return Err(Diagnostic::new(
                NO_REFERENCE,
                format!("{}: arc {} has no output slew fit", m.name, arc_idx[i]),
            ));
        };
        let from = m.arcs[arc_idx[i]].from;
        let cin = m.gain_cap_ff(from);
        if cin <= 0.0 {
            return Err(Diagnostic::new(
                NO_LIBRARY_DATA,
                format!("{}: arc {} has no gain capacitance", m.name, arc_idx[i]),
            ));
        }
        if fit.b_ps < 0.0 {
            return Err(Diagnostic::new(
                NEGATIVE_LOAD_SLOPE,
                format!("{}: arc {} has b = {}", m.name, arc_idx[i], fit.b_ps),
            ));
        }
        if slew.g_ps < 0.0 {
            return Err(Diagnostic::new(
                NEGATIVE_SLEW_LOAD_SLOPE,
                format!("{}: arc {} has g = {}", m.name, arc_idx[i], slew.g_ps),
            ));
        }
        if slew.k < 0.0 {
            return Err(Diagnostic::new(
                NEGATIVE_SLEW_TERM,
                format!("{}: arc {} has k = {}", m.name, arc_idx[i], slew.k),
            ));
        }
        // The bound needs a slew part that does not fall in the slew: each size clips the slew
        // to its own sampled range, and a falling part would be below the model outside it.
        if fit.has_slew_axis() {
            let d = |s: f64| fit.c + fit.e_ps / s;
            if d(fit.slew_lo_ps) < 0.0 || d(fit.slew_hi_ps) < 0.0 {
                return Err(Diagnostic::new(
                    SLEW_PART_FALLS,
                    format!("{}: arc {} falls in the input slew", m.name, arc_idx[i]),
                ));
            }
        }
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
        lines.push(Line {
            fit,
            slew,
            cin,
            x: xs[i],
        });
    }
    if !present {
        return Ok(None);
    }
    // The slew domain: the lowest sampled slew of any fit to the smaller of the transition
    // limit and the highest sampled slew of every fit with a slew axis.
    let axis: Vec<&Line<'_>> = lines.iter().filter(|l| l.fit.has_slew_axis()).collect();
    let (s_lo, s_hi) = if axis.is_empty() {
        (1.0, 1.0)
    } else {
        let lo = axis
            .iter()
            .map(|l| l.fit.slew_lo_ps)
            .fold(f64::INFINITY, f64::min);
        let hi = axis
            .iter()
            .map(|l| l.fit.slew_hi_ps)
            .fold(f64::INFINITY, f64::min)
            .min(s_max);
        (lo, hi)
    };
    if s_hi < s_lo || s_lo <= 0.0 {
        return Err(mismatch(
            m0,
            &format!("empty slew domain [{s_lo}, {s_hi}] of arc {}", arc_idx[0]),
        ));
    }
    // The load coefficients and the constant parts of the slew, by model.
    let mut r_env = f64::INFINITY;
    let mut g_env = f64::INFINITY;
    let mut f_env = f64::INFINITY;
    let mut k_env = f64::INFINITY;
    let (mut sr, mut sg, mut sxx) = (0.0, 0.0, 0.0);
    let (mut f_sum, mut k_sum) = (0.0, 0.0);
    let mut m0_const = f64::INFINITY;
    let mut pieces = Vec::with_capacity(lines.len());
    for l in &lines {
        r_env = r_env.min(l.fit.b_ps * l.x / l.cin);
        g_env = g_env.min(l.slew.g_ps * l.x / l.cin);
        f_env = f_env.min(l.slew.f_ps);
        k_env = k_env.min(l.slew.k);
        // Least squares of b/Cin ~ r / x: r = sum (b/Cin)/x / sum 1/x^2.
        sr += l.fit.b_ps / l.cin / l.x;
        sg += l.slew.g_ps / l.cin / l.x;
        sxx += 1.0 / (l.x * l.x);
        f_sum += l.slew.f_ps;
        k_sum += l.slew.k;
        let (a, c, ee) = (l.fit.a_ps, l.fit.c, l.fit.e_ps);
        m0_const = m0_const.min(phi_min(a, c, ee, s_lo, s_hi));
        pieces.push(minorant(a, c, ee, s_lo, s_hi));
    }
    let (p0, q) = chord_envelope(&pieces, s_lo, s_hi);
    // Without a slew axis a fit clips the slew to 0, so the slew term of the output is 0.
    if axis.is_empty() {
        k_env = 0.0;
        k_sum = 0.0;
    }
    // The least-squares plane of the fitted slew parts over the sizes and nine slews.
    let n_s = if s_hi > s_lo { 9 } else { 1 };
    let sj: Vec<f64> = (0..n_s)
        .map(|j| {
            if n_s == 1 {
                s_lo
            } else {
                s_lo * libm::pow(s_hi / s_lo, j as f64 / (n_s - 1) as f64)
            }
        })
        .collect();
    let yj: Vec<f64> = sj
        .iter()
        .map(|&s| {
            lines
                .iter()
                .map(|l| l.fit.a_ps + l.fit.c * s + l.fit.e_ps * libm::log(s))
                .sum::<f64>()
                / lines.len() as f64
        })
        .collect();
    let (lp, lq) = ols(&sj, &yj);
    let n = lines.len() as f64;
    let ls_r = sr / sxx;
    let ls_g = sg / sxx;
    Ok(Some(Edge {
        s_lo,
        s_hi,
        delay: [
            DelayCoef {
                p_const: m0_const,
                p0,
                q,
                r: r_env,
            },
            DelayCoef {
                p_const: f64::NEG_INFINITY,
                p0: lp,
                q: lq,
                r: ls_r,
            },
        ],
        slew: [
            SlewCoef {
                f: f_env,
                g: g_env,
                k: k_env,
            },
            SlewCoef {
                f: f_sum / n,
                g: ls_g,
                k: k_sum / n,
            },
        ],
    }))
}

fn sized_arc(m: &Master, i: usize) -> bool {
    let a = &m.arcs[i];
    a.fit.is_some()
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
    /// `SIZ0001` to `SIZ0004`, `SIZ0006` and `SIZ0007` as `codes` describes: the group has no
    /// bound then.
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
        // The arcs with a fit, equal in every member.
        let idx: Vec<Vec<usize>> = members
            .iter()
            .map(|m| {
                (0..m.master.arcs.len())
                    .filter(|&i| sized_arc(m.master, i))
                    .collect()
            })
            .collect();
        let mut arcs = Vec::new();
        for (j, &ai) in idx[0].iter().enumerate() {
            let a0 = &m0.arcs[ai];
            let mut at = Vec::with_capacity(members.len());
            for (mem, ix) in members.iter().zip(&idx) {
                let Some(&i) = ix.get(j) else {
                    return Err(mismatch(mem.master, "the number of fitted arcs differs"));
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
            let edge = [
                edge_model(members, &x, &at, 0, default_max_transition_ps)?,
                edge_model(members, &x, &at, 1, default_max_transition_ps)?,
            ];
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
                return Err(mismatch(mem.master, "the number of fitted arcs differs"));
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
        })
    }

    /// The position of cell `id` in the group.
    #[must_use]
    pub fn index_of(&self, id: u32) -> Option<usize> {
        self.ids.iter().position(|&i| i == id)
    }
}
