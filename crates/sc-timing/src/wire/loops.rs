//! Moments of an RC network with resistor loops.
//!
//! A stored network that is not a tree (a net routed with a loop of wire) has no parent for a
//! node, so the tree sweeps of [`elmore`](super::elmore) and [`pi`](super::pi) do not apply.
//! Its first moment is still exact. With the driver as ground and `G` the conductance matrix of
//! the other nodes, the Elmore delay of node `i` is the first moment of its voltage transfer,
//! `m1 = G^-1 c`, which for a tree is the delay of Rubinstein, Penfield and Horowitz (1983), and
//! the next moment is `m2 = G^-1 (c .* m1)`. The driving-point admittance of grounded
//! capacitors has `y1 = sum c`, `y2 = -sum c m1` and `y3 = sum c m2` (O'Brien and Savarino,
//! eq. 8), which is what the pi model matches.
//!
//! Chan and Karplus (IEEE TCAD 9(8), 898 to 902, 1990) split such a network into a spanning tree and the
//! link resistors and solve a system of the size of the number of links. Here the same is done
//! by Gaussian elimination in the order of the least number of neighbours: a leaf, then a node
//! of two neighbours (a series pair, or a parallel pair after a merge), and so on, so the work
//! on the tree part is linear and only the core that the links leave costs more than that. The
//! elimination of a node adds only positive terms (the Schur complement of a conductance
//! matrix is a conductance matrix), so it needs no pivoting. Resistors of 0 kOhm join their two
//! nodes first. The order of the elimination is fixed by `(degree, node)`, so the result is the
//! same on every run. The work is per net, so nets run in parallel as the rest of the wire
//! model does.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

/// Why a network has no moments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopError {
    /// A node the driver does not reach.
    Disconnected,
    /// An index out of range, a resistance or capacitance with no usable value, or a result
    /// that is not finite.
    Numeric,
}

/// The first three admittance coefficients and the Elmore delay of every node.
#[derive(Clone, Debug, PartialEq)]
pub struct Moments {
    /// `y1`, `y2` and `y3` of the driving-point admittance.
    pub y: [f64; 3],
    /// The Elmore delay of each node, in ps.
    pub elmore: Vec<f64>,
}

/// The elimination of a network: its order and what a solve needs to repeat it for a new
/// right-hand side.
#[derive(Debug)]
pub struct Factor {
    /// The group of each node: its row of the dense system, or `GROUND` for the driver and the
    /// nodes joined to it.
    group: Vec<u32>,
    /// The number of groups other than the driver's.
    m: usize,
    /// The eliminated groups, in order.
    order: Vec<u32>,
    /// `order[e]` has the neighbours `nb[start[e]..start[e + 1]]` (group, conductance).
    start: Vec<u32>,
    nb: Vec<(u32, f64)>,
    /// The diagonal of each eliminated group at its elimination.
    diag: Vec<f64>,
}

const GROUND: u32 = u32::MAX;

fn find(p: &mut [u32], mut x: u32) -> u32 {
    while p[x as usize] != x {
        let up = p[p[x as usize] as usize];
        p[x as usize] = up;
        x = up;
    }
    x
}

fn join(p: &mut [u32], a: u32, b: u32) {
    let (ra, rb) = (find(p, a), find(p, b));
    if ra != rb {
        p[ra.max(rb) as usize] = ra.min(rb);
    }
}

fn index(n: usize) -> Result<u32, LoopError> {
    u32::try_from(n).map_err(|_| LoopError::Numeric)
}

/// The group of each of the `nn` nodes and the number of groups other than the driver's: the
/// nodes that resistors of 0 join are one group.
fn groups(nn: u32, res: &[(u32, u32, f64)], root: u32) -> Result<(Vec<u32>, usize), LoopError> {
    // Every node must be reached from the driver.
    let mut reach: Vec<u32> = (0..nn).collect();
    for &(a, b, _) in res {
        join(&mut reach, a, b);
    }
    let r0 = find(&mut reach, root);
    for i in 0..nn {
        if find(&mut reach, i) != r0 {
            return Err(LoopError::Disconnected);
        }
    }
    // Join the nodes of a resistor of 0.
    let mut joined: Vec<u32> = (0..nn).collect();
    for &(a, b, r) in res {
        if r == 0.0 {
            join(&mut joined, a, b);
        }
    }
    let ground = find(&mut joined, root);
    let mut dense = vec![GROUND; nn as usize];
    let mut count = 0_u32;
    let mut group = vec![GROUND; nn as usize];
    for i in 0..nn {
        let r = find(&mut joined, i);
        if r == ground {
            continue;
        }
        if dense[r as usize] == GROUND {
            dense[r as usize] = count;
            count += 1;
        }
        group[i as usize] = dense[r as usize];
    }
    Ok((group, count as usize))
}

impl Factor {
    /// The elimination of the network of `n` nodes and the resistors `res` (node, node, kOhm),
    /// with `root` the driver.
    ///
    /// # Errors
    /// [`LoopError`] for a node the driver does not reach, an index out of range, or a
    /// resistance that is negative, not finite, or so small that its conductance is not.
    #[allow(
        clippy::many_single_char_names,
        reason = "the names of the elimination: nodes, conductances and the diagonal"
    )]
    pub fn new(n: usize, res: &[(u32, u32, f64)], root: u32) -> Result<Factor, LoopError> {
        let nn = index(n)?;
        if root >= nn
            || res
                .iter()
                .any(|&(a, b, r)| a >= nn || b >= nn || !(r.is_finite() && r >= 0.0))
        {
            return Err(LoopError::Numeric);
        }
        let (group, m) = groups(nn, res, root)?;
        let mut gnd = vec![0.0_f64; m];
        let mut adj: Vec<BTreeMap<u32, f64>> = vec![BTreeMap::new(); m];
        for &(a, b, r) in res {
            if r == 0.0 {
                continue;
            }
            let g = 1.0 / r;
            if !g.is_finite() {
                return Err(LoopError::Numeric);
            }
            let (ga, gb) = (group[a as usize], group[b as usize]);
            match (ga == GROUND, gb == GROUND) {
                (true, true) => {}
                (true, false) => gnd[gb as usize] += g,
                (false, true) => gnd[ga as usize] += g,
                (false, false) if ga == gb => {}
                (false, false) => {
                    *adj[ga as usize].entry(gb).or_insert(0.0) += g;
                    *adj[gb as usize].entry(ga).or_insert(0.0) += g;
                }
            }
        }
        let mut done = vec![false; m];
        let mut heap: BinaryHeap<Reverse<(usize, u32)>> = (0..m)
            .map(|k| Reverse((adj[k].len(), index(k).unwrap_or(0))))
            .collect();
        let mut f = Factor {
            group,
            m,
            order: Vec::with_capacity(m),
            start: vec![0],
            nb: Vec::new(),
            diag: Vec::with_capacity(m),
        };
        while let Some(Reverse((deg, k))) = heap.pop() {
            let ku = k as usize;
            if done[ku] || adj[ku].len() != deg {
                continue;
            }
            done[ku] = true;
            let nbrs: Vec<(u32, f64)> = std::mem::take(&mut adj[ku]).into_iter().collect();
            let d = gnd[ku] + nbrs.iter().map(|e| e.1).sum::<f64>();
            if !(d.is_finite() && d > 0.0) {
                return Err(LoopError::Numeric);
            }
            let to_ground = gnd[ku] / d;
            for &(i, g) in &nbrs {
                adj[i as usize].remove(&k);
                gnd[i as usize] += g * to_ground;
            }
            for (x, &(i, gi)) in nbrs.iter().enumerate() {
                for &(j, gj) in &nbrs[x + 1..] {
                    let add = gi * gj / d;
                    *adj[i as usize].entry(j).or_insert(0.0) += add;
                    *adj[j as usize].entry(i).or_insert(0.0) += add;
                }
            }
            for &(i, _) in &nbrs {
                heap.push(Reverse((adj[i as usize].len(), i)));
            }
            f.order.push(k);
            f.nb.extend_from_slice(&nbrs);
            f.start.push(index(f.nb.len())?);
            f.diag.push(d);
        }
        Ok(f)
    }

    /// `G^-1 rhs` for a right-hand side per group, in place.
    fn solve(&self, rhs: &mut [f64]) {
        for (e, &k) in self.order.iter().enumerate() {
            let (lo, hi) = (self.start[e] as usize, self.start[e + 1] as usize);
            let share = rhs[k as usize] / self.diag[e];
            for &(i, g) in &self.nb[lo..hi] {
                rhs[i as usize] += g * share;
            }
        }
        for e in (0..self.order.len()).rev() {
            let k = self.order[e] as usize;
            let (lo, hi) = (self.start[e] as usize, self.start[e + 1] as usize);
            let mut s = rhs[k];
            for &(j, g) in &self.nb[lo..hi] {
                s += g * rhs[j as usize];
            }
            rhs[k] = s / self.diag[e];
        }
    }

    /// The moments of the network with the capacitance `c[i]` (fF) at node `i`.
    ///
    /// # Errors
    /// [`LoopError::Numeric`] for a capacitance that is not finite or a result that is not.
    pub fn moments(&self, c: &[f64]) -> Result<Moments, LoopError> {
        if c.len() != self.group.len() || c.iter().any(|v| !v.is_finite()) {
            return Err(LoopError::Numeric);
        }
        let mut cg = vec![0.0_f64; self.m];
        let mut c_root = 0.0;
        for (i, &v) in c.iter().enumerate() {
            match self.group[i] {
                GROUND => c_root += v,
                g => cg[g as usize] += v,
            }
        }
        let mut m1 = cg.clone();
        self.solve(&mut m1);
        let mut m2: Vec<f64> = cg.iter().zip(&m1).map(|(c, m)| c * m).collect();
        self.solve(&mut m2);
        let y1 = c_root + cg.iter().sum::<f64>();
        let y2 = -cg.iter().zip(&m1).map(|(c, m)| c * m).sum::<f64>();
        let y3 = cg.iter().zip(&m2).map(|(c, m)| c * m).sum::<f64>();
        let elmore: Vec<f64> = self
            .group
            .iter()
            .map(|&g| if g == GROUND { 0.0 } else { m1[g as usize] })
            .collect();
        if ![y1, y2, y3].iter().all(|v| v.is_finite()) || !elmore.iter().all(|v| v.is_finite()) {
            return Err(LoopError::Numeric);
        }
        Ok(Moments {
            y: [y1, y2, y3],
            elmore,
        })
    }
}

#[cfg(test)]
#[path = "loops_tests.rs"]
mod tests;
