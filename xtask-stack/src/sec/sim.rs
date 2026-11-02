//! Random simulation of an AIGER model, to drop candidate invariants that do not hold.
//!
//! The state pairs of the miter are candidates (equalities between registers of the RTL and of
//! the netlist that carry the same name). A candidate that is false would only make the proof
//! fail, so the command drops it. Most false pairs differ already in a short random run; this
//! pass finds them without the checker. It decides nothing: a pair that survives the
//! simulation is still a property that rIC3 must prove, and a property that fails in the
//! simulation is dropped only when it is a pair.

use anyhow::{Context, Result, bail};

/// A parsed binary AIGER 1.9 model (bad-state properties and constraints, no justice).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aig {
    pub(super) inputs: usize,
    /// Per latch: the next-state literal and the initial value (`0`, `1`, or `None` for free).
    pub(super) latches: Vec<(u32, Option<bool>)>,
    pub(super) bad: Vec<u32>,
    pub(super) constraints: Vec<u32>,
    /// The AND gates in order: variable `inputs + latches + 1 + i` is `ands[i].0 & ands[i].1`.
    pub(super) ands: Vec<(u32, u32)>,
}

fn varint(bytes: &[u8], pos: &mut usize) -> Result<u32> {
    let mut x: u32 = 0;
    let mut shift = 0;
    loop {
        let b = *bytes.get(*pos).context("truncated AND section")?;
        *pos += 1;
        x |= u32::from(b & 0x7f)
            .checked_shl(shift)
            .context("bad delta")?;
        if b & 0x80 == 0 {
            return Ok(x);
        }
        shift += 7;
        if shift > 28 {
            bail!("bad delta");
        }
    }
}

/// Reads a binary AIGER file.
///
/// # Errors
/// A file that is not a binary AIGER 1.9 model of the kind the check writes.
pub fn parse(bytes: &[u8]) -> Result<Aig> {
    let mut pos = 0;
    let line = |pos: &mut usize| -> Result<String> {
        let rest = bytes.get(*pos..).context("truncated file")?;
        let end = rest
            .iter()
            .position(|&b| b == b'\n')
            .context("truncated header")?;
        *pos += end + 1;
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    };
    let header = line(&mut pos)?;
    let fields: Vec<&str> = header.split_whitespace().collect();
    if fields.first() != Some(&"aig") || fields.len() < 6 {
        bail!("not a binary AIGER header: `{header}`");
    }
    let nums: Vec<usize> = fields[1..]
        .iter()
        .map(|t| t.parse().context("bad header number"))
        .collect::<Result<_>>()?;
    let get = |i: usize| nums.get(i).copied().unwrap_or(0);
    let (inputs, latches, outputs, ands, bad, constraints) =
        (get(1), get(2), get(3), get(4), get(5), get(6));
    if get(7) != 0 || get(8) != 0 {
        bail!("justice and fairness properties are not supported");
    }
    let mut lat = Vec::with_capacity(latches.min(1 << 20));
    for i in 0..latches {
        let text = line(&mut pos)?;
        let mut tok = text.split_whitespace();
        let next: u32 = tok
            .next()
            .and_then(|x| x.parse().ok())
            .context("bad latch line")?;
        let own = u32::try_from(2 * (inputs + i + 1)).context("too many latches")?;
        let init = match tok.next().map(str::parse::<u32>) {
            None | Some(Ok(0)) => Some(false),
            Some(Ok(1)) => Some(true),
            Some(Ok(v)) if v == own => None,
            _ => bail!("bad latch initial value in `{text}`"),
        };
        lat.push((next, init));
    }
    for _ in 0..outputs {
        line(&mut pos)?;
    }
    let lits = |count: usize, pos: &mut usize| -> Result<Vec<u32>> {
        (0..count)
            .map(|_| {
                line(pos)?
                    .trim()
                    .parse()
                    .context("bad property or constraint literal")
            })
            .collect()
    };
    let bad = lits(bad, &mut pos)?;
    let constraints = lits(constraints, &mut pos)?;
    let mut gates = Vec::with_capacity(ands.min(1 << 24));
    for i in 0..ands {
        let lhs = u32::try_from(2 * (inputs + latches + i + 1)).context("too many gates")?;
        let d0 = varint(bytes, &mut pos)?;
        let d1 = varint(bytes, &mut pos)?;
        let r0 = lhs.checked_sub(d0).context("bad AND delta")?;
        let r1 = r0.checked_sub(d1).context("bad AND delta")?;
        gates.push((r0, r1));
    }
    Ok(Aig {
        inputs,
        latches: lat,
        bad,
        constraints,
        ands: gates,
    })
}

/// The model with the bad-state properties `drop` (indices) removed: the header count and the
/// property lines change, everything else is copied.
///
/// # Errors
/// A file that is not a binary AIGER model of the kind the check writes.
pub fn drop_bad(bytes: &[u8], drop: &[usize]) -> Result<Vec<u8>> {
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0;
    // Header, latches, outputs, bad-state properties: lines; after them the rest.
    let first = bytes
        .iter()
        .position(|&b| b == b'\n')
        .context("truncated header")?;
    let header = String::from_utf8_lossy(&bytes[..first]).into_owned();
    let mut nums: Vec<usize> = header
        .split_whitespace()
        .skip(1)
        .map(|t| t.parse().context("bad header number"))
        .collect::<Result<_>>()?;
    if nums.len() < 6 || !header.starts_with("aig ") {
        bail!("not a binary AIGER header: `{header}`");
    }
    let (latches, outputs, bad) = (nums[2], nums[3], nums[5]);
    pos += first + 1;
    for _ in 0..latches + outputs + bad {
        let end = bytes[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .context("truncated file")?;
        lines.push((pos, pos + end + 1));
        pos += end + 1;
    }
    if let Some(b) = drop.iter().find(|&&b| b >= bad) {
        bail!("property {b} does not exist");
    }
    let kept = bad - drop.iter().collect::<std::collections::BTreeSet<_>>().len();
    nums[5] = kept;
    let mut out = format!(
        "aig {}\n",
        nums.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    )
    .into_bytes();
    for (i, &(a, b)) in lines.iter().enumerate() {
        let prop = i.checked_sub(latches + outputs);
        if prop.is_some_and(|p| drop.contains(&p)) {
            continue;
        }
        out.extend_from_slice(&bytes[a..b]);
    }
    out.extend_from_slice(&bytes[pos..]);
    Ok(out)
}

/// `SplitMix64`.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

impl Aig {
    /// The bad-state properties of a combinational model for the given inputs (tests).
    #[cfg(test)]
    #[must_use]
    pub fn eval_comb(&self, inputs: &[bool]) -> Vec<bool> {
        let mut v = vec![false; 1 + self.inputs + self.latches.len() + self.ands.len()];
        for (i, &x) in inputs.iter().enumerate() {
            v[1 + i] = x;
        }
        let lit = |v: &[bool], l: u32| v[(l >> 1) as usize] ^ (l & 1 == 1);
        let base = 1 + self.inputs + self.latches.len();
        for (i, (a, b)) in self.ands.iter().enumerate() {
            v[base + i] = lit(&v, *a) & lit(&v, *b);
        }
        self.bad.iter().map(|&b| lit(&v, b)).collect()
    }

    /// The number of bad-state properties.
    #[cfg(test)]
    #[must_use]
    pub fn properties(&self) -> usize {
        self.bad.len()
    }

    /// Simulates `rounds` runs of `cycles` steps on 64 random lanes each (fixed seed) and
    /// returns, per bad-state property, whether it was true in a lane at a step where every
    /// constraint had held so far. Free initial latch values and all inputs are random, except
    /// that in every second run the inputs `held` (index, value) keep their value: a design
    /// that is held in reset does nothing, so its resets stay inactive in those runs.
    #[must_use]
    pub fn refuted(
        &self,
        cycles: usize,
        rounds: usize,
        seed: u64,
        held: &[(usize, bool)],
    ) -> Vec<bool> {
        self.refuted_until(cycles, rounds, seed, held, &|| false).0
    }

    /// As [`Aig::refuted`], stopping when `stop` says so (checked every cycle). The second
    /// value is whether the simulation ran to its end; a stopped one has refuted fewer
    /// properties, which only leaves more candidates standing.
    #[must_use]
    pub fn refuted_until(
        &self,
        cycles: usize,
        rounds: usize,
        seed: u64,
        held: &[(usize, bool)],
        stop: &dyn Fn() -> bool,
    ) -> (Vec<bool>, bool) {
        let mut rng = Rng(seed);
        let mut hit = vec![false; self.bad.len()];
        let vars = 1 + self.inputs + self.latches.len() + self.ands.len();
        let lit = |v: &[u64], l: u32| -> u64 {
            let x = v[(l >> 1) as usize];
            if l & 1 == 1 { !x } else { x }
        };
        for round in 0..rounds {
            let mut v = vec![0u64; vars];
            let mut state: Vec<u64> = self
                .latches
                .iter()
                .map(|(_, init)| match init {
                    Some(false) => 0,
                    Some(true) => !0,
                    None => rng.next(),
                })
                .collect();
            let mut valid = !0u64;
            for _ in 0..cycles {
                if stop() {
                    return (hit, false);
                }
                for x in v.iter_mut().skip(1).take(self.inputs) {
                    *x = rng.next();
                }
                if round % 2 == 0 {
                    for &(i, value) in held {
                        if let Some(x) = v.get_mut(1 + i) {
                            *x = if value { !0 } else { 0 };
                        }
                    }
                }
                for (i, s) in state.iter().enumerate() {
                    v[1 + self.inputs + i] = *s;
                }
                let base = 1 + self.inputs + self.latches.len();
                for (i, (a, b)) in self.ands.iter().enumerate() {
                    v[base + i] = lit(&v, *a) & lit(&v, *b);
                }
                for c in &self.constraints {
                    valid &= lit(&v, *c);
                }
                if valid == 0 {
                    break;
                }
                for (h, b) in hit.iter_mut().zip(&self.bad) {
                    if lit(&v, *b) & valid != 0 {
                        *h = true;
                    }
                }
                for (s, (next, _)) in state.iter_mut().zip(&self.latches) {
                    *s = lit(&v, *next);
                }
            }
        }
        (hit, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `aag`-style model written as binary: 1 input (var 1), 1 latch (var 2, next = input,
    /// init 0), AND var 3 = latch & !input... built by hand.
    fn tiny(bad_lit: u32) -> Vec<u8> {
        // aig M=3 I=1 L=1 O=0 A=1 B=1
        let mut b = b"aig 3 1 1 0 1 1\n".to_vec();
        b.extend_from_slice(b"2\n"); // latch: next = input (lit 2), init 0
        b.extend_from_slice(format!("{bad_lit}\n").as_bytes());
        // AND lhs = 6 = latch (4) & input (2): delta0 = 6 - 4 = 2, delta1 = 4 - 2 = 2
        b.push(2);
        b.push(2);
        b
    }

    #[test]
    fn a_model_is_parsed_and_its_properties_counted() {
        let a = parse(&tiny(6)).unwrap();
        assert_eq!(a.properties(), 1);
        assert_eq!(a.ands, [(4, 2)]);
        assert_eq!(a.latches, [(2, Some(false))]);
        assert!(parse(b"aag 0 0 0 0 0\n").is_err());
        assert!(parse(b"aig 3 1 1 0 1 1\n2\n").is_err());
    }

    #[test]
    fn dropped_properties_leave_the_rest_of_the_model_as_it_was() {
        // Two properties: the latch AND input, and the constant false.
        let mut b = b"aig 3 1 1 0 1 2\n2\n6\n0\n".to_vec();
        b.extend_from_slice(&[2, 2]);
        let both = parse(&b).unwrap();
        assert_eq!(both.properties(), 2);
        let only_second = drop_bad(&b, &[0]).unwrap();
        let a = parse(&only_second).unwrap();
        assert_eq!(a.properties(), 1);
        assert_eq!(a.refuted(8, 2, 1, &[]), [false]);
        let only_first = drop_bad(&b, &[1]).unwrap();
        assert_eq!(parse(&only_first).unwrap().refuted(8, 2, 1, &[]), [true]);
        assert!(drop_bad(&b, &[2]).is_err());
        assert_eq!(drop_bad(&b, &[]).unwrap(), b);
    }

    #[test]
    fn held_inputs_keep_their_value_in_every_second_run() {
        // Bad = the input itself (literal 2). Held at 0 in run 0, random in run 1: a single
        // run of the held kind never sees it, two runs do.
        let a = parse(&tiny(2)).unwrap();
        assert_eq!(a.refuted(8, 1, 1, &[(0, false)]), [false]);
        assert_eq!(a.refuted(8, 2, 1, &[(0, false)]), [true]);
    }

    #[test]
    fn a_stopped_simulation_refutes_nothing_more_and_says_so() {
        let a = parse(&tiny(2)).unwrap();
        let (hit, complete) = a.refuted_until(10, 2, 1, &[], &|| true);
        assert!(!complete);
        assert!(hit.iter().all(|h| !h));
        let (_, complete) = a.refuted_until(10, 2, 1, &[], &|| false);
        assert!(complete);
    }

    #[test]
    fn a_property_that_can_be_true_is_refuted_and_one_that_cannot_is_not() {
        // Bad = latch & input: the latch holds the input of the step before, so it is
        // reachable. Bad = the constant false (literal 0) never is.
        assert_eq!(parse(&tiny(6)).unwrap().refuted(8, 2, 1, &[]), [true]);
        assert_eq!(parse(&tiny(0)).unwrap().refuted(8, 2, 1, &[]), [false]);
        // The same run twice gives the same answer.
        let a = parse(&tiny(6)).unwrap();
        assert_eq!(a.refuted(8, 2, 7, &[]), a.refuted(8, 2, 7, &[]));
    }
}
