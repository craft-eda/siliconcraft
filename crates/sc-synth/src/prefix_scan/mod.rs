//! Scan analysis of the Word IR: the linear and circular (G, P) chains and the prefix-AND and
//! prefix-OR patterns that a prefix network computes, found read-only.
//!
//! A priority encoder, a leading-one detector and an arbiter are a carry chain in the
//! associative operator on pairs, `(G, P) o (G', P') = (G | (P & G'), P & P')`, so every
//! parallel-prefix architecture of the adder catalogue (Brent and Kung 1982, Sklansky 1960,
//! Kogge and Stone 1973, Han and Carlson 1987) computes it. [`analyse`] finds them in one
//! module: [`aig`] builds the bit view, [`chains`] finds the chains in it and [`patterns`] the
//! op-level patterns of the family (negation, increment, decrement, the conditional negate, the
//! lowest-set-bit formulas). Nothing in the Word IR changes. [`ScanCounts`] is the count that a
//! flow step reports.
//!
//! The chains that differ only in their generate terms and share their propagate terms (the
//! bits of a priority `mux` chain over a wide value) are one group; `lanes` counts the chains of
//! the group.

pub mod aig;
pub mod chains;
pub mod patterns;

use std::collections::BTreeMap;

pub use aig::{Aig, Home, Sig, SigExt};
pub use chains::{Scan, ScanKind, Step};
pub use patterns::{Pattern, PatternKind};

use craft_word::{WModuleId, WordIr};

/// What [`analyse`] found in one module.
#[derive(Clone, Debug)]
pub struct ModuleScans {
    /// The bit view the chains refer to.
    pub aig: Aig,
    /// The chains, in graph order.
    pub scans: Vec<Scan>,
    /// The op-level patterns, in op order.
    pub patterns: Vec<Pattern>,
}

/// The chains of at least `min_steps` steps and the patterns of module `m`.
///
/// # Errors
/// The error of the Bit IR when the bit view of the module has more nodes than it holds.
pub fn analyse(
    ir: &WordIr,
    m: WModuleId,
    min_steps: u32,
) -> Result<ModuleScans, craft_api::diag::Diagnostic> {
    let aig = aig::build(ir, m)?;
    let scans = chains::find(&aig, min_steps);
    let patterns = patterns::find(ir, m);
    Ok(ModuleScans {
        aig,
        scans,
        patterns,
    })
}

/// The buckets of the number of steps of a chain: 2 to 3, 4 to 7, 8 to 15, 16 to 31, 32 to 63,
/// 64 and more. A chain of one step is in the first.
pub const BUCKETS: usize = 6;

fn bucket(steps: usize) -> usize {
    match steps {
        0..=3 => 0,
        4..=7 => 1,
        8..=15 => 2,
        16..=31 => 3,
        32..=63 => 4,
        _ => 5,
    }
}

/// What makes chains one group: the kind, the propagate terms and whether they wrap.
type GroupKey = (ScanKind, Vec<Sig>, bool);

/// The counts of a design, summed over its modules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanCounts {
    /// Groups of chains: one chain, or the lanes that share their propagate terms.
    pub groups: u32,
    /// Chains, every lane counted.
    pub lanes: u32,
    /// Steps of all chains.
    pub steps: u32,
    /// Groups by [`ScanKind`]: general, and-scan, or-scan.
    pub by_kind: [u32; 3],
    /// Groups by number of steps, see [`BUCKETS`].
    pub by_width: [u32; BUCKETS],
    /// The most steps of a chain.
    pub widest: u32,
    /// Groups with a wrap (circular chains).
    pub circular: u32,
    /// Groups where an inner node of a step has another reader.
    pub unclean: u32,
    /// Patterns by [`PatternKind::ALL`] order.
    pub patterns: [u32; 10],
    /// The bits of all patterns.
    pub pattern_bits: u32,
    /// Patterns with a region tag or array flag on an op.
    pub marked_patterns: u32,
}

impl ScanCounts {
    /// The counts of one module's result.
    #[must_use]
    pub fn of(found: &ModuleScans) -> ScanCounts {
        let mut c = ScanCounts::default();
        let mut groups: BTreeMap<GroupKey, (u32, usize, bool)> = BTreeMap::new();
        for s in &found.scans {
            let key = (
                s.kind,
                s.steps.iter().map(|x| x.p).collect(),
                !s.wrap.is_empty(),
            );
            let e = groups.entry(key).or_insert((0, s.steps.len(), true));
            e.0 += 1;
            e.2 &= s.clean;
            c.lanes += 1;
            c.steps += u32::try_from(s.steps.len()).unwrap_or(u32::MAX);
        }
        for ((kind, _, wrap), (_, steps, clean)) in groups {
            c.groups += 1;
            c.by_kind[kind as usize] += 1;
            c.by_width[bucket(steps)] += 1;
            c.widest = c.widest.max(u32::try_from(steps).unwrap_or(u32::MAX));
            c.circular += u32::from(wrap);
            c.unclean += u32::from(!clean);
        }
        for p in &found.patterns {
            if let Some(i) = PatternKind::ALL.iter().position(|k| *k == p.kind) {
                c.patterns[i] += 1;
            }
            c.pattern_bits += p.width;
            c.marked_patterns += u32::from(p.marked);
        }
        c
    }

    /// Adds the counts of another module.
    pub fn add(&mut self, o: &ScanCounts) {
        self.groups += o.groups;
        self.lanes += o.lanes;
        self.steps += o.steps;
        for (a, b) in self.by_kind.iter_mut().zip(o.by_kind) {
            *a += b;
        }
        for (a, b) in self.by_width.iter_mut().zip(o.by_width) {
            *a += b;
        }
        self.widest = self.widest.max(o.widest);
        self.circular += o.circular;
        self.unclean += o.unclean;
        for (a, b) in self.patterns.iter_mut().zip(o.patterns) {
            *a += b;
        }
        self.pattern_bits += o.pattern_bits;
        self.marked_patterns += o.marked_patterns;
    }
}
