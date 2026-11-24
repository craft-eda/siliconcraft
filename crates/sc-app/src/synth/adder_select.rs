//! The adder selection of step 2: the first round of `opt.remap_timing` rebuilds each marked
//! adder with a gate of negative slack as the candidate of `sc_synth::prefix` that suits its
//! arrival and required times.
//!
//! The regions are the arithmetic regions of kind `add` (one region per mark, all its gates,
//! never grown and never cut by cost). A region is rebuilt only when its boundary is its roles:
//! every leaf an operand role net (or a constant role), every output a sum or carry-out role
//! net in its own polarity; any other region is left, counted by reason in the step output. For
//! each candidate (`AdderArch::catalogue`: the corners, the taxonomy points and the sparse trees) the adder is built on the leaf literals of the operands into
//! a copy of the region's scratch Bit IR (`sc_synth::adders::BitSink`, constants folded, the
//! region tag kept), bound to the output nets of the region, and covered for delay by the region
//! cover with the times of the region (leaf arrivals and output required times from the step's
//! timer). The cells the region has now are covered the same way. The choice: the candidate of
//! least area that meets the required time of every output, else the one with the best worst
//! output slack (ties by area, then by the order of the catalogue); it replaces the region
//! only when it is better by that rule than the region's own cover (Zimmermann, ARITH 2009:
//! delay-optimal where critical, area-optimal elsewhere).
//!
//! A cover is priced by the Liberty tables at the real loads of its cells (`TableLine`) and the
//! wire of the candidate's span (`SpanWire`, `sc_synth::adders::priced_cover`), not by the cell
//! line of the step: that line charges no wire and a fanout only above the gain target, so it
//! ranks Sklansky ahead of Brent-Kung and Kogge-Stone everywhere (`bench arith`). The region
//! as it is counts as the Brent-Kung adder the lowering builds.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_core::id::{DpRegionId, InstId, ModuleId};
use sc_db::{ArithKind, Design, Role};
use sc_synth::adders::{BitSink, Pricing, better, build_adder, live_positions, priced_cover};
use sc_synth::net_region::{GateInst, NetRegion};
use sc_synth::prefix::AdderArch;
use sc_synth::timing::ModuleNets;
use sc_synth::timing::NoWire;
use sc_synth::{
    FS_INF, Fs, MapOpts, MatchLib, ModuleTimes, Region, RegionCover, RegionRun, cover_region,
};

use sc_synth::rewrite::{Candidate, Choice, RegionGenerator};

use super::adder_truth::{Spec, Truth};

/// The adder selection of a round.
pub(crate) struct AdderSelect<'a> {
    /// The pricing of a candidate: the Liberty tables at the real loads and the wire of its span.
    pub pricing: Pricing<'a>,
    /// The ground truth: each candidate mapped and timed alone. When it is there the candidates
    /// are ranked by it and `pricing` only covers the winner for the splice.
    pub truth: Option<Truth<'a>>,
    /// The candidates mapped and timed so far.
    pub timed: std::sync::atomic::AtomicU32,
}

/// The most candidates the ground truth maps and times for one adder.
pub(crate) const MAX_CANDIDATES: usize = 8;

/// The worst slack of the outputs of a cover against their required times (`FS_INF` when no
/// output is constrained) and whether every constrained output meets its time.
fn worst(cover: &RegionCover, outputs: &[sc_bit::Lit], times: &ModuleTimes) -> Fs {
    let Some(t) = cover.timing.as_ref() else {
        return FS_INF;
    };
    let mut w = FS_INF;
    for (k, &o) in outputs.iter().enumerate() {
        let r = times.required(o);
        if r == FS_INF {
            continue;
        }
        if let Some(&(_, a)) = t.arrival.get(k) {
            w = w.min(r.saturating_sub(a));
        }
    }
    w
}

/// The region tag of every gate of a region, when all have one and it is the same.
fn region_of(d: &Design, gates: &[(sc_bit::Lit, InstId)]) -> Option<DpRegionId> {
    let mut tag = None;
    for (_, i) in gates {
        let r = d.insts.dp_region_of(*i)?;
        if tag.is_some_and(|t| t != r) {
            return None;
        }
        tag = Some(r);
    }
    tag
}

impl RegionGenerator for AdderSelect<'_> {
    fn seeds(
        &self,
        d: &Design,
        gates: &[(ModuleId, Vec<GateInst>)],
        slack_ps: &[f64],
        _worst: Option<f64>,
    ) -> (Vec<Vec<InstId>>, Vec<Diagnostic>) {
        let is_add = |r: DpRegionId| {
            d.dp_regions
                .record(r)
                .is_some_and(|rec| rec.kind == ArithKind::Add)
        };
        // The adders with a gate of negative slack.
        let mut late: BTreeSet<u32> = BTreeSet::new();
        let mut at = 0;
        for (_, g) in gates {
            for (k, x) in g.iter().enumerate() {
                if slack_ps[at + k] < 0.0
                    && let Some(r) = d.insts.dp_region_of(x.inst)
                    && is_add(r)
                {
                    late.insert(r.raw());
                }
            }
            at += g.len();
        }
        let out = gates
            .iter()
            .map(|(_, g)| {
                g.iter()
                    .filter(|x| {
                        d.insts
                            .dp_region_of(x.inst)
                            .is_some_and(|r| late.contains(&r.raw()))
                    })
                    .map(|x| x.inst)
                    .collect()
            })
            .collect();
        (out, Vec::new())
    }

    fn halo(&self) -> u32 {
        0
    }

    fn regions(
        &self,
        d: &Design,
        seeds: &[(ModuleId, Vec<InstId>)],
    ) -> Option<Vec<(ModuleId, Vec<InstId>)>> {
        let mut by: BTreeMap<(u32, u32), (ModuleId, Vec<InstId>)> = BTreeMap::new();
        for (m, s) in seeds {
            for &i in s {
                if let Some(r) = d.insts.dp_region_of(i) {
                    by.entry((m.raw(), r.raw()))
                        .or_insert_with(|| (*m, Vec::new()))
                        .1
                        .push(i);
                }
            }
        }
        Some(
            by.into_values()
                .map(|(m, mut v)| {
                    v.sort_unstable();
                    v.dedup();
                    (m, v)
                })
                .collect(),
        )
    }

    fn rewrite(
        &self,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: &MapOpts,
    ) -> Result<RegionCover, Diagnostic> {
        cover_region(
            &r.ir,
            r.module,
            &r.nets,
            &r.region,
            &r.outputs,
            times,
            lib,
            opts,
            &RegionRun {
                model: self.pricing.table,
                wire: &NoWire,
                ..self.pricing.run
            },
        )
    }

    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        clippy::similar_names,
        reason = "the boundary check, the build and the choice of one region"
    )]
    fn choose(
        &self,
        d: &Design,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: &MapOpts,
    ) -> Result<Choice, Diagnostic> {
        use sc_bit::Lit;
        let Some(tag) = region_of(d, &r.region.gates) else {
            return Ok(Choice::Skip("mixed_tags"));
        };
        // The operands of the roles, as literals of the scratch region.
        let leaf_of: BTreeMap<u32, Lit> = r
            .leaf_nets
            .iter()
            .zip(&r.region.leaves)
            .map(|(n, l)| (n.raw(), *l))
            .collect();
        let mut a: BTreeMap<u32, Lit> = BTreeMap::new();
        let mut b: BTreeMap<u32, Lit> = BTreeMap::new();
        let mut cin = Lit::FALSE;
        let mut sum_net: BTreeMap<u32, (Option<u32>, bool)> = BTreeMap::new();
        for &(role, net, inv) in d.dp_regions.ports(tag) {
            let operand = || -> Option<Lit> {
                match net {
                    None => Some(if inv { Lit::TRUE } else { Lit::FALSE }),
                    Some(n) => leaf_of
                        .get(&n.raw())
                        .map(|&l| if inv { l.not() } else { l }),
                }
            };
            match role {
                Role::A(i) | Role::B(i) => {
                    let Some(l) = operand() else {
                        return Ok(Choice::Skip("operand_not_a_leaf"));
                    };
                    if matches!(role, Role::A(_)) {
                        a.insert(i, l);
                    } else {
                        b.insert(i, l);
                    }
                }
                Role::Cin => {
                    let Some(l) = operand() else {
                        return Ok(Choice::Skip("operand_not_a_leaf"));
                    };
                    cin = l;
                }
                Role::Sum(i) => {
                    if let Some(n) = net {
                        sum_net.entry(n.raw()).or_insert((Some(i), inv));
                    }
                }
                Role::Cout => {
                    if let Some(n) = net {
                        sum_net.entry(n.raw()).or_insert((None, inv));
                    }
                }
                Role::FuseA(..) | Role::FuseB(..) => {}
                Role::Row(..) | Role::RData(_) => return Ok(Choice::Skip("not_an_adder")),
            }
        }
        let w = a.len();
        if w == 0 || b.len() != w || a.keys().copied().ne(0..u32::try_from(w).unwrap_or(0)) {
            return Ok(Choice::Skip("operands"));
        }
        if b.keys().copied().ne(0..u32::try_from(w).unwrap_or(0)) {
            return Ok(Choice::Skip("operands"));
        }
        // Every output of the region is a sum or the carry out in its own polarity.
        let mut want: Vec<Option<u32>> = Vec::with_capacity(r.outputs.len());
        for n in &r.output_nets {
            match sum_net.get(&n.raw()) {
                Some(&(_, true)) => return Ok(Choice::Skip("inverted_output")),
                Some(&(bit, false)) => want.push(bit),
                None => return Ok(Choice::Skip("output_not_a_role")),
            }
        }
        let av: Vec<Lit> = a.into_values().collect();
        let bv: Vec<Lit> = b.into_values().collect();
        let need_cout = want.iter().any(Option::is_none);
        // The region as it is: the adder the lowering built (Brent-Kung), priced like a candidate.
        let carry = usize::from(cin != Lit::FALSE);
        // The positions a candidate graph runs over: the bits above the low bits that make no
        // carry (a constant addend is an incrementer), against the region's own full width.
        let live = live_positions(&av, &bv, cin);
        // By the ground truth the candidates are the pruned catalogue, each mapped and timed
        // alone; the best by the rule of the selection is the only one built into the region
        // (its cover is the one the splice takes), and Brent-Kung winning leaves the region.
        let truthful = if let Some(tr) = &self.truth {
            let arrive = |l: Lit| {
                times
                    .inputs
                    .iter()
                    .find(|e| e.0.node() == l.node())
                    .map_or(0, |e| e.1)
            };
            let required: Vec<Fs> = r.outputs.iter().map(|&o| times.required(o)).collect();
            let load: Vec<f64> = r
                .outputs
                .iter()
                .map(|&o| {
                    times
                        .loads
                        .iter()
                        .find(|e| e.0.raw() == o.raw())
                        .map_or(0.0, |e| e.1)
                })
                .collect();
            let spec = Spec {
                a: &av,
                b: &bv,
                cin,
                want: &want,
                arrive: &arrive,
                required: &required,
                load: &load,
            };
            let archs = AdderArch::pruned(live, MAX_CANDIDATES);
            self.timed.fetch_add(
                u32::try_from(archs.len()).unwrap_or(u32::MAX),
                std::sync::atomic::Ordering::Relaxed,
            );
            let ranks = sc_kernel::try_map(&archs, |_, &arch| tr.rank(arch, &spec))?;
            let mut win: Option<(usize, (Fs, f64))> = None;
            for (k, rk) in ranks.iter().enumerate() {
                if let Some(rk) = *rk
                    && win.is_none_or(|(_, b)| better(rk, b))
                {
                    win = Some((k, rk));
                }
            }
            match win {
                None => return Ok(Choice::Skip("operands")),
                Some((k, _)) if archs[k] == AdderArch::BrentKung => {
                    return Ok(Choice::Skip("current_is_best"));
                }
                Some((k, _)) => Some(archs[k]),
            }
        } else {
            None
        };
        let base_rank = if truthful.is_some() {
            (0, 0.0)
        } else {
            let base = priced_cover(
                &self.pricing,
                w,
                AdderArch::BrentKung.graph(w + carry).span(),
                r.region.nodes.len(),
                |run| {
                    cover_region(
                        &r.ir, r.module, &r.nets, &r.region, &r.outputs, times, lib, opts, run,
                    )
                },
            )?
            .cover;
            (worst(&base, &r.outputs, times), base.area)
        };
        let leaves: BTreeSet<u32> = r.region.leaves.iter().map(|l| l.node().raw()).collect();
        let mut best: Option<((Fs, f64), Candidate)> = None;
        let archs = match truthful {
            Some(a) => vec![a],
            None => AdderArch::catalogue(live),
        };
        for arch in archs {
            let mut ir = r.ir.clone();
            let (sums, cout, made) = {
                let mut s = BitSink::new(&mut ir, r.module, Some(tag));
                let (sums, cout) = build_adder(&mut s, arch, &av, &bv, cin, need_cout)?;
                (sums, cout, s.made)
            };
            // The new literal of each output, in the order of the region's outputs.
            let mut new: Vec<Lit> = Vec::with_capacity(want.len());
            for bit in &want {
                let l = match bit {
                    Some(i) => match sums.get(*i as usize) {
                        Some(&l) => l,
                        None => return Ok(Choice::Skip("operands")),
                    },
                    None => cout.unwrap_or(Lit::FALSE),
                };
                if l.node().raw() == 0 || leaves.contains(&l.node().raw()) {
                    return Ok(Choice::Skip("trivial_output"));
                }
                new.push(l);
            }
            let old_to_new: BTreeMap<u32, Lit> = r
                .outputs
                .iter()
                .zip(&new)
                .map(|(o, n)| (o.raw(), *n))
                .collect();
            let mut pairs: Vec<(Lit, sc_core::id::NetId)> = new
                .iter()
                .copied()
                .zip(r.output_nets.iter().copied())
                .collect();
            pairs.sort_by_key(|p| p.0.raw());
            if pairs.windows(2).any(|x| x[0].0 == x[1].0) {
                return Ok(Choice::Skip("equal_outputs"));
            }
            let re = |l: Lit| old_to_new.get(&l.raw()).copied().unwrap_or(l);
            let mut nets: Vec<(Lit, sc_core::id::NetId)> = r
                .nets
                .nets
                .iter()
                .filter(|(l, _)| !old_to_new.contains_key(&l.raw()))
                .copied()
                .collect();
            nets.extend(pairs.iter().copied());
            nets.sort_by_key(|e| e.0.raw());
            let mut gates: Vec<(Lit, InstId)> =
                r.nets.gates.iter().map(|&(l, i)| (re(l), i)).collect();
            gates.sort_by_key(|e| e.0.raw());
            let e = ModuleNets {
                bit: r.nets.bit,
                module: r.nets.module,
                nets,
                gates,
            };
            let mut rgates: Vec<(Lit, InstId)> =
                r.region.gates.iter().map(|&(l, i)| (re(l), i)).collect();
            rgates.sort_by_key(|e| e.0.raw());
            let mut nodes = made;
            nodes.sort_unstable();
            nodes.dedup();
            let region = Region {
                gates: rgates,
                nodes,
                leaves: r.region.leaves.clone(),
            };
            let outputs: Vec<Lit> = pairs.iter().map(|p| p.0).collect();
            let output_nets = pairs.iter().map(|p| p.1).collect();
            let rekey = |v: &[(Lit, Fs)]| {
                let mut o: Vec<(Lit, Fs)> = v.iter().map(|&(l, t)| (re(l), t)).collect();
                o.sort_by_key(|e| e.0.raw());
                o
            };
            let mut loads: Vec<(Lit, f64)> = times.loads.iter().map(|&(l, c)| (re(l), c)).collect();
            loads.sort_by_key(|e| e.0.raw());
            let t2 = ModuleTimes {
                inputs: times.inputs.clone(),
                outputs: rekey(&times.outputs),
                missing: times.missing,
                loads,
            };
            let cover = priced_cover(
                &self.pricing,
                w,
                arch.graph(live).span(),
                region.nodes.len(),
                |run| cover_region(&ir, r.module, &e, &region, &outputs, &t2, lib, opts, run),
            )?
            .cover;
            let rank = (worst(&cover, &outputs, &t2), cover.area);
            if best.as_ref().is_none_or(|(b, _)| better(rank, *b)) {
                best = Some((
                    rank,
                    Candidate {
                        region: NetRegion {
                            ir,
                            module: r.module,
                            nets: e,
                            region,
                            outputs,
                            leaf_nets: r.leaf_nets.clone(),
                            output_nets,
                        },
                        cover,
                        name: arch.family(live),
                    },
                ));
            }
        }
        match best {
            Some((rank, cand)) if truthful.is_some() || better(rank, base_rank) => {
                Ok(Choice::Other(Box::new(cand)))
            }
            Some(_) => Ok(Choice::Skip("current_is_best")),
            None => Ok(Choice::Skip("operands")),
        }
    }
}
