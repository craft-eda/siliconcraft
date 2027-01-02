//! The adder candidates of an arithmetic region, built into a Bit IR.
//!
//! [`BitSink`] is the gate sink of [`crate::prefix`] on a Bit IR module: it folds constants and
//! hashes the gates it makes, as the lowering does, so a candidate with a constant operand bit or
//! carry-in makes no constant gate input. [`build_adder`] builds one [`AdderArch`] over the
//! operand literals. [`adder_module`] puts one candidate of one width in a module of its own
//! and [`check_adder`] checks it against the sum of its operands (every pattern up to 16 input
//! bits, seeded patterns above); [`serial_step`] covers two ripple adders for delay to read the
//! delay of one serial step.

use std::collections::HashMap;

use craft_api::diag::Diagnostic;
use craft_bit::hash::{HashTable, Key, tag_of};
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_core::id::{DpRegionId, ModuleId};

use crate::codes::{SYN0434, SYN0435, SYN1413};
use crate::matchlib::MatchLib;
use crate::prefix::{AdderArch, GateSink, Prefix, PrefixGraph};
use crate::timing::ModuleNets;
use crate::{Fs, MapOpts, ModuleTimes, Region, RegionCover, RegionRun, cover_region};

/// The gate sink of an adder on module `m` of a Bit IR: constants fold and equal gates are made
/// once (the table is a lookup, never iterated).
pub struct BitSink<'a> {
    ir: &'a mut BitIr,
    m: BModuleId,
    dp: Option<DpRegionId>,
    table: HashTable,
    /// The gates made, in creation order.
    pub made: Vec<NodeId>,
}

impl<'a> BitSink<'a> {
    /// A sink on module `m` whose gates carry the region tag `dp`.
    pub fn new(ir: &'a mut BitIr, m: BModuleId, dp: Option<DpRegionId>) -> BitSink<'a> {
        BitSink {
            ir,
            m,
            dp,
            table: HashTable::new(),
            made: Vec::new(),
        }
    }
}

impl<'a> BitSink<'a> {
    /// A sink on module `m` that goes on with `table`, which an earlier sink on the same module
    /// gave back ([`BitSink::into_table`]): the gates it made are found again.
    pub fn with_table(
        ir: &'a mut BitIr,
        m: BModuleId,
        dp: Option<DpRegionId>,
        table: HashTable,
    ) -> BitSink<'a> {
        BitSink {
            ir,
            m,
            dp,
            table,
            made: Vec::new(),
        }
    }

    /// The Bit IR the sink builds on.
    #[must_use]
    pub fn ir(&self) -> &BitIr {
        self.ir
    }

    /// The table of the gates the sink knows.
    #[must_use]
    pub fn into_table(self) -> HashTable {
        self.table
    }
}

impl GateSink for BitSink<'_> {
    type Error = Diagnostic;

    fn and(&mut self, a: Lit, b: Lit) -> Result<Lit, Diagnostic> {
        if let Some(l) = Lit::fold_and(a, b) {
            return Ok(l);
        }
        let key = Key::and(a.raw(), b.raw(), tag_of(self.dp));
        if let Some(hit) = self.table.get(&key) {
            return Ok(Lit::from_raw(hit));
        }
        let l = self.ir.and(self.m, a, b, self.dp)?;
        self.made.push(l.node());
        self.table.insert(key, l.raw());
        Ok(l)
    }

    fn or(&mut self, a: Lit, b: Lit) -> Result<Lit, Diagnostic> {
        Ok(self.and(a.not(), b.not())?.not())
    }

    fn xor(&mut self, a: Lit, b: Lit) -> Result<Lit, Diagnostic> {
        if let Some(l) = Lit::fold_xor(a, b) {
            return Ok(l);
        }
        // The node of the positive literals; the parity of the complements goes outside.
        let (key, flip) = Key::xor(a.raw(), b.raw(), tag_of(self.dp));
        let l = if let Some(hit) = self.table.get(&key) {
            Lit::from_raw(hit)
        } else {
            let [pa, pb] = key.operands().map(Lit::from_raw);
            let l = self.ir.xor(self.m, pa, pb, self.dp)?;
            self.made.push(l.node());
            self.table.insert(key, l.raw());
            l
        };
        Ok(if flip { l.not() } else { l })
    }
}

/// The number of low bits of `a + b + cin` that make no carry: with no carry-in, the leading bits
/// that have an operand that is the constant 0 (an incrementer or a constant addend: `a + 4`
/// has two). Their sum is the other operand and the carry chain starts above them.
#[must_use]
pub fn dead_low_bits(a: &[Lit], b: &[Lit], cin: Lit) -> usize {
    if cin != Lit::FALSE {
        return 0;
    }
    a.iter()
        .zip(b)
        .take_while(|(x, y)| **x == Lit::FALSE || **y == Lit::FALSE)
        .count()
}

/// The number of prefix positions an adder over these operands has once the dead low bits are
/// left out ([`dead_low_bits`]): the width the candidate graphs are taken over.
#[must_use]
pub fn live_positions(a: &[Lit], b: &[Lit], cin: Lit) -> usize {
    a.len() - dead_low_bits(a, b, cin) + usize::from(cin != Lit::FALSE)
}

/// The sums of `a + b + cin` (and the carry out when `cout`) as the adder `arch`. The low bits
/// that make no carry ([`dead_low_bits`]) are plain sums and the graph runs over the others, so a
/// constant addend gives the incrementer of its architecture, not a graph shifted by the
/// constant bits.
///
/// # Errors
/// The sink's.
pub fn build_adder<S: GateSink>(
    s: &mut S,
    arch: AdderArch,
    a: &[Lit],
    b: &[Lit],
    cin: Lit,
    cout: bool,
) -> Result<(Vec<Lit>, Option<Lit>), S::Error> {
    let graph = arch.graph(live_positions(a, b, cin));
    build_over(s, &graph, a, b, cin, cout)
}

/// The sum bits of an adder and its carry out.
pub type AdderBits = (Vec<Lit>, Option<Lit>);

/// Why [`build_adder_with`] does not build.
#[derive(Debug, PartialEq, Eq)]
pub enum BuildError<E> {
    /// The sink could not make a gate.
    Sink(E),
    /// The graph has `graph` positions and the operands `live`
    /// ([`live_positions`]).
    Positions {
        /// The positions of the graph.
        graph: usize,
        /// The live positions of the operands.
        live: usize,
    },
}

/// [`build_adder`] over a graph that no architecture names (one built from the arrival profile of
/// the live positions, [`crate::prefix_profile`]).
///
/// # Errors
/// [`BuildError::Positions`] when the graph does not have [`live_positions`] positions, and the
/// sink's.
pub fn build_adder_with<S: GateSink>(
    s: &mut S,
    graph: &PrefixGraph,
    a: &[Lit],
    b: &[Lit],
    cin: Lit,
    cout: bool,
) -> Result<AdderBits, BuildError<S::Error>> {
    let live = live_positions(a, b, cin);
    if graph.positions() != live {
        return Err(BuildError::Positions {
            graph: graph.positions(),
            live,
        });
    }
    build_over(s, graph, a, b, cin, cout).map_err(BuildError::Sink)
}

/// [`build_adder`] as `arch`, or over `graph` when the caller holds one (the graph of a region
/// whose architecture is [`AdderArch::Profile`]).
///
/// # Errors
/// `SYN0435` when the graph does not have [`live_positions`] positions, `SYN1413` for
/// [`AdderArch::Profile`] with no graph, and the sink's.
pub fn build_adder_as<S: GateSink<Error = Diagnostic>>(
    s: &mut S,
    arch: AdderArch,
    graph: Option<&PrefixGraph>,
    a: &[Lit],
    b: &[Lit],
    cin: Lit,
    cout: bool,
) -> Result<AdderBits, Diagnostic> {
    let Some(graph) = graph else {
        if arch == AdderArch::Profile {
            return Err(Diagnostic::new(
                SYN1413,
                "an adder of the architecture `profile` has no graph to be built with",
            ));
        }
        return build_adder(s, arch, a, b, cin, cout);
    };
    build_adder_with(s, graph, a, b, cin, cout).map_err(|e| match e {
        BuildError::Sink(d) => d,
        BuildError::Positions { graph, live } => Diagnostic::new(
            SYN0435,
            format!("a graph of {graph} positions cannot add operands of {live} positions"),
        ),
    })
}

/// The adder over `graph`, which has [`live_positions`] positions.
fn build_over<S: GateSink>(
    s: &mut S,
    graph: &PrefixGraph,
    a: &[Lit],
    b: &[Lit],
    cin: Lit,
    cout: bool,
) -> Result<(Vec<Lit>, Option<Lit>), S::Error> {
    let skip = dead_low_bits(a, b, cin);
    let mut sums = Vec::with_capacity(a.len());
    for (x, y) in a.iter().zip(b).take(skip) {
        sums.push(s.xor(*x, *y)?);
    }
    if skip == a.len() {
        return Ok((sums, cout.then_some(Lit::FALSE)));
    }
    let (a, b) = (&a[skip..], &b[skip..]);
    let (leaves, off) = Prefix::leaves(a, b, cin);
    let mut pre = Prefix::new(leaves, graph.clone());
    sums.extend(pre.sums(s, a.len(), off)?);
    let c = if cout { Some(pre.carry_out(s)?) } else { None };
    Ok((sums, c))
}

/// Whether the rank `a` is better than `b` by the rule of the selection: a cover that meets
/// every required time (slack not below 0) beats one that does not, then the least area among
/// those that meet, else the best slack, ties by area (Zimmermann, ARITH 2009: delay-optimal
/// where critical, area-optimal elsewhere).
#[must_use]
pub fn better(a: (Fs, f64), b: (Fs, f64)) -> bool {
    let (meets_a, meets_b) = (a.0 >= 0, b.0 >= 0);
    match (meets_a, meets_b) {
        (true, false) => true,
        (false, true) => false,
        (true, true) => a.1 < b.1,
        (false, false) => a.0 > b.0 || (a.0 == b.0 && a.1 < b.1),
    }
}

/// The first of `ranks` that no later one beats by [`better`]: the choice of the selection among
/// the candidates in their order. `None` for no candidate.
#[must_use]
pub fn pick(ranks: &[(Fs, f64)]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (k, &r) in ranks.iter().enumerate() {
        if best.is_none_or(|b| better(r, ranks[b])) {
            best = Some(k);
        }
    }
    best
}

/// A module covered as one region: the gates, the inputs with their arrival times and the
/// outputs, as `cover_region` reads them.
pub(crate) struct WholeModule {
    pub(crate) region: Region,
    pub(crate) nets: ModuleNets,
    /// The outputs, sorted and without repeats.
    pub(crate) outs: Vec<Lit>,
    pub(crate) times: ModuleTimes,
}

impl WholeModule {
    /// The region of every gate of module `m`, with `arrivals` (fs, by input literal), the
    /// input literals `inputs` as its leaves and `outs` as its outputs.
    pub(crate) fn new(
        ir: &BitIr,
        m: BModuleId,
        arrivals: &[(Lit, Fs)],
        inputs: &[Lit],
        outs: &[Lit],
    ) -> WholeModule {
        let mut times = ModuleTimes::default();
        times.inputs.extend_from_slice(arrivals);
        times.inputs.sort_by_key(|e| e.0.raw());
        let mut sorted: Vec<Lit> = outs.to_vec();
        sorted.sort_by_key(|l| l.raw());
        sorted.dedup();
        let nodes: Vec<NodeId> = ir
            .nodes_of(m)
            .into_iter()
            .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
            .collect();
        let mut leaves = inputs.to_vec();
        leaves.sort_by_key(|l| l.raw());
        WholeModule {
            region: Region {
                gates: Vec::new(),
                nodes,
                leaves,
            },
            nets: ModuleNets {
                bit: m,
                module: ModuleId::new(0),
                nets: Vec::new(),
                gates: Vec::new(),
            },
            outs: sorted,
            times,
        }
    }
}

/// The latest output arrival of a cover, in fs.
pub(crate) fn latest_arrival(c: &RegionCover) -> Fs {
    c.timing
        .as_ref()
        .and_then(|t| t.arrival.iter().map(|e| e.1).max())
        .unwrap_or(0)
}

/// The value of every node of module `m` on 64 patterns, the inputs given in input order.
pub(crate) fn simulate(
    ir: &BitIr,
    m: BModuleId,
    inputs: &[Lit],
    words: &[u64],
) -> HashMap<u32, u64> {
    let mut val: HashMap<u32, u64> = HashMap::new();
    val.insert(0, 0);
    for (l, w) in inputs.iter().zip(words) {
        val.insert(l.node().raw(), *w);
    }
    let get = |val: &HashMap<u32, u64>, l: Lit| {
        let v = val.get(&l.node().raw()).copied().unwrap_or(0);
        if l.is_compl() { !v } else { v }
    };
    for n in ir.nodes_of(m) {
        let [a, b] = ir.fanins(n);
        let v = match ir.node_kind(n) {
            NodeKind::And => get(&val, a) & get(&val, b),
            NodeKind::Xor => get(&val, a) ^ get(&val, b),
            _ => continue,
        };
        val.insert(n.raw(), v);
    }
    val
}

/// The words of seeded or exhaustive patterns for `n` inputs: every pattern when `n` is at most
/// 16, else `random_words` words from `seed`.
pub(crate) fn patterns(n: usize, seed: u64, random_words: usize) -> Vec<Vec<u64>> {
    if n <= 16 {
        let total = 1usize << n;
        let words = total.div_ceil(64);
        (0..words)
            .map(|w| {
                (0..n)
                    .map(|i| {
                        let mut v = 0u64;
                        for lane in 0..64 {
                            let p = w * 64 + lane;
                            if p < total && (p >> i) & 1 == 1 {
                                v |= 1 << lane;
                            }
                        }
                        v
                    })
                    .collect()
            })
            .collect()
    } else {
        let mut s = seed;
        (0..random_words)
            .map(|_| (0..n).map(|_| craft_core::rng::step(&mut s)).collect())
            .collect()
    }
}

/// The adder `arch` of `width` bits (with a carry-in input `ci` when `cin`) alone in a module
/// `adder` with the inputs `a` and `b` by bit and the outputs `s` (the sums, then the carry out):
/// the Bit IR, the module, the operand bits, the carry-in (constant 0 without) and the outputs.
///
/// # Errors
/// The errors of the Bit IR builders.
#[allow(
    clippy::type_complexity,
    reason = "the parts of one module, in build order"
)]
#[allow(clippy::many_single_char_names, reason = "operand names of an adder")]
pub fn adder_module(
    arch: AdderArch,
    width: usize,
    cin: bool,
) -> Result<(BitIr, BModuleId, Vec<Lit>, Vec<Lit>, Lit, Vec<Lit>), Diagnostic> {
    let mut ir = BitIr::new();
    let m = ir.add_module("adder");
    let mut a = Vec::with_capacity(width);
    let mut b = Vec::with_capacity(width);
    for i in 0..width {
        let bit = u32::try_from(i).unwrap_or(u32::MAX);
        a.push(ir.add_input(m, "a", bit)?);
        b.push(ir.add_input(m, "b", bit)?);
    }
    let c = if cin {
        ir.add_input(m, "ci", 0)?
    } else {
        Lit::FALSE
    };
    let (sums, cout) = {
        let mut s = BitSink::new(&mut ir, m, None);
        build_adder(&mut s, arch, &a, &b, c, true)?
    };
    let mut outs: Vec<Lit> = sums;
    outs.extend(cout);
    for (k, &o) in outs.iter().enumerate() {
        ir.add_output(m, "s", u32::try_from(k).unwrap_or(u32::MAX), o)?;
    }
    Ok((ir, m, a, b, c, outs))
}

/// The ports of an adder module of [`adder_module`]: the operand bits, the carry-in (the
/// constant 0 without one) and the outputs (the sums, then the carry out).
pub struct AdderPorts<'a> {
    /// The bits of the first operand.
    pub a: &'a [Lit],
    /// The bits of the second operand.
    pub b: &'a [Lit],
    /// The carry-in.
    pub c: Lit,
    /// The outputs.
    pub outs: &'a [Lit],
}

/// The check of an adder: every output against the sum of the operands (and the carry-in), on
/// every pattern when the module has at most 16 inputs, else on 64 words of patterns of `seed`.
/// Returns the number of patterns.
///
/// # Errors
/// `SYN0434` for the first output that is not the sum, with the operands.
pub fn check_adder(
    ir: &BitIr,
    m: BModuleId,
    ports: &AdderPorts<'_>,
    name: &str,
    seed: u64,
) -> Result<u64, Diagnostic> {
    let width = ports.a.len();
    let cin = ports.c != Lit::FALSE;
    let mut inputs: Vec<Lit> = Vec::with_capacity(2 * width + 1);
    for i in 0..width {
        inputs.push(ports.a[i]);
        inputs.push(ports.b[i]);
    }
    if cin {
        inputs.push(ports.c);
    }
    let mut checked = 0u64;
    for words in patterns(inputs.len(), seed, 64) {
        let val = simulate(ir, m, &inputs, &words);
        let get = |l: Lit| {
            let v = val.get(&l.node().raw()).copied().unwrap_or(0);
            if l.is_compl() { !v } else { v }
        };
        for lane in 0..64 {
            let bit = |w: u64| u128::from((w >> lane) & 1);
            let (mut x, mut y) = (0u128, 0u128);
            for i in 0..width {
                x |= bit(words[2 * i]) << i;
                y |= bit(words[2 * i + 1]) << i;
            }
            let z = x + y + if cin { bit(words[2 * width]) } else { 0 };
            for (k, &o) in ports.outs.iter().enumerate() {
                if u128::from((get(o) >> lane) & 1) != (z >> k) & 1 {
                    return Err(Diagnostic::new(
                        SYN0434,
                        format!(
                            "the {name} adder of {width} bits is not the sum at output {k} for a = {x:#x}, b = {y:#x}"
                        ),
                    ));
                }
            }
        }
        checked += 64;
    }
    Ok(checked)
}

/// The parts of an adder module: the Bit IR, the module, the operand bits and the outputs
/// (the sums, then the carry out).
pub type GraphModule = (BitIr, BModuleId, Vec<Lit>, Vec<Lit>, Vec<Lit>);

/// The adder of `width` bits over `graph` (which must have `width` positions) alone in a module.
///
/// # Errors
/// The errors of the Bit IR builders.
pub fn graph_module(graph: &PrefixGraph, width: usize) -> Result<GraphModule, Diagnostic> {
    let mut ir = BitIr::new();
    let module = ir.add_module("adder");
    let mut left = Vec::with_capacity(width);
    let mut right = Vec::with_capacity(width);
    for i in 0..width {
        let bit = u32::try_from(i).unwrap_or(u32::MAX);
        left.push(ir.add_input(module, "a", bit)?);
        right.push(ir.add_input(module, "b", bit)?);
    }
    let (sums, cout) = {
        let mut sink = BitSink::new(&mut ir, module, None);
        build_adder_as(
            &mut sink,
            AdderArch::Profile,
            Some(graph),
            &left,
            &right,
            Lit::FALSE,
            true,
        )?
    };
    let mut outs: Vec<Lit> = sums;
    outs.extend(cout);
    for (k, &o) in outs.iter().enumerate() {
        ir.add_output(module, "s", u32::try_from(k).unwrap_or(u32::MAX), o)?;
    }
    Ok((ir, module, left, right, outs))
}

/// The delay of one serial step of the cover in the kit (fs): the ripple adders of 32 and of 16
/// bits, arriving together, are built alone, checked against the sum and covered for delay by
/// `cover_region`, and the difference of their delays is the delay of the 16 serial steps between
/// them (the ends of the adder cancel). This is the unit of the levels of the enumeration times
/// its low-operand steps ([`crate::prefix_profile::LO_STEP`]).
///
/// # Errors
/// `SYN0434` for a ripple adder that is not the sum, and the errors of the build and the cover.
pub fn serial_step(env: (&MatchLib, &MapOpts, &RegionRun<'_>)) -> Result<u64, Diagnostic> {
    let (lib, opts, run) = env;
    let delay = |width: usize| -> Result<u64, Diagnostic> {
        let (ir, module, left, right, results) = graph_module(&PrefixGraph::ripple(width), width)?;
        let ports = AdderPorts {
            a: &left,
            b: &right,
            c: Lit::FALSE,
            outs: &results,
        };
        check_adder(&ir, module, &ports, "ripple", 0)?;
        let inputs: Vec<Lit> = left
            .iter()
            .zip(&right)
            .flat_map(|(&l, &r)| [l, r])
            .collect();
        let arrivals: Vec<(Lit, Fs)> = inputs.iter().map(|&l| (l, 0)).collect();
        let whole = WholeModule::new(&ir, module, &arrivals, &inputs, &results);
        let cover = cover_region(
            &ir,
            module,
            &whole.nets,
            &whole.region,
            &whole.outs,
            &whole.times,
            lib,
            opts,
            run,
        )?;
        Ok(u64::try_from(latest_arrival(&cover)).unwrap_or(0))
    };
    Ok(delay(32)?.saturating_sub(delay(16)?) / 16)
}

#[cfg(test)]
mod tests {
    use super::patterns;

    #[test]
    fn up_to_sixteen_inputs_the_check_is_exhaustive_and_above_it_is_seeded() {
        // `check_adder` counts 64 patterns for each word of `patterns`:
        // 8 bits and no carry-in are 16 inputs, every pattern; one more input is 64 seeded words.
        let count = |n: usize| patterns(n, 1, 64).len() as u64 * 64;
        assert_eq!(count(16), 65536);
        assert_eq!(count(17), 64 * 64);
        // Every pattern once: the 16 columns of the words cover all 2^16 assignments.
        let words = patterns(16, 1, 64);
        let mut seen = std::collections::BTreeSet::new();
        for w in &words {
            for lane in 0..64 {
                let mut v = 0u32;
                for (i, x) in w.iter().enumerate() {
                    v |= (((x >> lane) & 1) as u32) << i;
                }
                seen.insert(v);
            }
        }
        assert_eq!(seen.len(), 65536);
    }
}
