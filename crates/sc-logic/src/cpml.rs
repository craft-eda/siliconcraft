//! The constrained prime selection of Benini and De Micheli (CPML): the primes of least
//! literals whose union has a least probability.
//!
//! Source: L. Benini and G. De Micheli, "Automatic synthesis of low-power gated-clock
//! finite-state machines", IEEE TCAD 15(6):630-643, 1996 (`benini-tcad1996`): Problem 1 and
//! Theorem 1 (p. 635), phase 1 (Fig. 6, p. 637), branch and bound (Figs. 7 and 8, p. 637-639).
//!
//! The probability of a prime is the set of sample points where it is 1; a union of primes is
//! the union of their sets and its probability the number of points. Phase 1 is the greedy
//! selection by points per literal followed by the single-prime test. Phase 2 is the branch and
//! bound over the primes in that order. Departures: the second bound of p. 638 is not used (its
//! re-sort per node costs more than it saves at the sizes in use), and the recursion stops
//! after a given number of steps with the best selection so far (p. 638 allows it).
//!
//! Deterministic: ties go by the index of the prime. The cost is the steps (a cap) times the
//! words of a point set; there is no state outside the call.

/// A prime: its literals and the sample points where it is 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prime {
    /// The literals of the prime.
    pub lits: u32,
    /// The points, one bit each, in words of 64. Every prime has the same number of words.
    pub pts: Vec<u64>,
}

fn pop(a: &[u64]) -> u32 {
    a.iter().map(|w| w.count_ones()).sum()
}

fn union_into(dst: &mut [u64], a: &[u64]) {
    for (d, x) in dst.iter_mut().zip(a) {
        *d |= x;
    }
}

fn gain(p: &[u64], covered: &[u64]) -> u32 {
    p.iter()
        .zip(covered)
        .map(|(a, c)| (a & !c).count_ones())
        .sum()
}

/// The literal count that weights a prime: a prime with no literal (the constant 1) weighs one.
fn eff(l: u32) -> u64 {
    u64::from(l.max(1))
}

/// The number of points of the union of the primes `sel`.
#[must_use]
pub fn points(primes: &[Prime], sel: &[usize]) -> u32 {
    let w = primes.first().map_or(0, |p| p.pts.len());
    let mut cov = vec![0u64; w];
    for &i in sel {
        union_into(&mut cov, &primes[i].pts);
    }
    pop(&cov)
}

/// The literals of the primes `sel`.
#[must_use]
pub fn literals(primes: &[Prime], sel: &[usize]) -> u32 {
    sel.iter().map(|&i| primes[i].lits).sum()
}

/// Phase 1 (Fig. 6): repeat while the covered points are below `min` and a prime that adds a
/// point is left: take the prime with the largest added points per literal (the first one on a
/// tie). Then the single-prime test: the prime with the most points replaces the selection
/// when it reaches `min` with fewer literals. The loop ends: each step takes a new prime that
/// adds a point, so it stops when `min` is unreachable too.
#[must_use]
pub fn phase1(primes: &[Prime], min: u32) -> Vec<usize> {
    let w = primes.first().map_or(0, |p| p.pts.len());
    let mut covered = vec![0u64; w];
    let mut used = vec![false; primes.len()];
    let mut sel: Vec<usize> = Vec::new();
    let mut pr = 0;
    while pr < min {
        let mut best: Option<(usize, u32)> = None;
        for (i, p) in primes.iter().enumerate() {
            if used[i] {
                continue;
            }
            let g = gain(&p.pts, &covered);
            if g == 0 {
                continue;
            }
            let better = match best {
                None => true,
                Some((b, bg)) => u64::from(g) * eff(primes[b].lits) > u64::from(bg) * eff(p.lits),
            };
            if better {
                best = Some((i, g));
            }
        }
        let Some((b, _)) = best else { break };
        used[b] = true;
        sel.push(b);
        union_into(&mut covered, &primes[b].pts);
        pr = pop(&covered);
    }
    let mut max: Option<(usize, u32)> = None;
    for (i, p) in primes.iter().enumerate() {
        let pp = pop(&p.pts);
        if max.is_none_or(|(_, m)| pp > m) {
            max = Some((i, pp));
        }
    }
    if let Some((m, pm)) = max
        && pm >= min
        && primes[m].lits < literals(primes, &sel)
    {
        return vec![m];
    }
    sel
}

struct Bb<'a> {
    primes: &'a [Prime],
    probs: Vec<u32>,
    min: u32,
    best: Vec<usize>,
    best_lits: u32,
    steps: u32,
    cap: u32,
    capped: bool,
}

impl Bb<'_> {
    /// The bound of Fig. 8: whether the branch cannot beat the best selection.
    fn bound(&self, list: &[usize], partial_empty: bool, plits: u32, pprob: u32) -> bool {
        if list.is_empty() {
            return true;
        }
        if partial_empty {
            return false;
        }
        let delta = self.best_lits.saturating_sub(plits);
        let (mut sl, mut pr) = (0u32, 0u32);
        for &p in list {
            let l = self.primes[p].lits;
            if sl + l > delta {
                break;
            }
            pr += self.probs[p];
            sl += l;
        }
        // The largest probability among the primes with fewer than `delta` literals.
        let top = list
            .iter()
            .copied()
            .filter(|&p| self.primes[p].lits < delta)
            .max_by(|&a, &b| self.probs[a].cmp(&self.probs[b]).then(b.cmp(&a)));
        if let Some(m) = top
            && self.probs[m] >= pr
        {
            pr = self.probs[m];
        }
        2 * u64::from(pr) < u64::from(self.min.saturating_sub(pprob))
    }

    /// `FindFaPH2` (Fig. 7).
    fn rec(&mut self, list: &[usize], partial: &mut Vec<usize>, plits: u32, pcov: &[u64]) {
        self.steps += 1;
        if self.steps > self.cap {
            self.capped = true;
            return;
        }
        if self.bound(list, partial.is_empty(), plits, pop(pcov)) {
            return;
        }
        for (at, &p) in list.iter().enumerate() {
            let nl = plits + self.primes[p].lits;
            if nl < self.best_lits {
                let mut cov = pcov.to_vec();
                union_into(&mut cov, &self.primes[p].pts);
                if pop(&cov) >= self.min {
                    self.best = partial.iter().copied().chain([p]).collect();
                    self.best_lits = nl;
                } else {
                    partial.push(p);
                    self.rec(&list[at + 1..], partial, nl, &cov);
                    partial.pop();
                }
            }
            if self.capped {
                return;
            }
        }
    }
}

/// CPML: a selection of primes of least literals whose union has at least `min` points. Phase 1,
/// then the branch and bound of phase 2 within `cap` recursion steps. Returns the primes
/// (indexes, the best found) and whether the cap ended the search. When `min` is out of reach
/// the answer is the phase 1 selection (every prime that adds a point), which is below `min`.
#[must_use]
pub fn cpml(primes: &[Prime], min: u32, cap: u32) -> (Vec<usize>, bool) {
    let first = phase1(primes, min);
    let w = primes.first().map_or(0, |p| p.pts.len());
    if points(primes, &first) < min {
        return (first, false);
    }
    let best_lits = literals(primes, &first);
    let probs: Vec<u32> = primes.iter().map(|p| pop(&p.pts)).collect();
    let mut order: Vec<usize> = (0..primes.len()).collect();
    order.sort_by(|&a, &b| {
        (u64::from(probs[b]) * eff(primes[a].lits))
            .cmp(&(u64::from(probs[a]) * eff(primes[b].lits)))
            .then(a.cmp(&b))
    });
    let mut bb = Bb {
        primes,
        probs,
        min,
        best: first,
        best_lits,
        steps: 0,
        cap,
        capped: false,
    };
    bb.rec(&order, &mut Vec::new(), 0, &vec![0u64; w]);
    (bb.best, bb.capped)
}
