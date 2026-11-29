//! The content-addressed result cache of the logic optimisation windows.
//!
//! A window is cut from its module as an AIG ([`sc_bit::aiger::export_job`]). This file turns it
//! into a canonical form, keys it and keeps the verdict of the worker for the key, so that
//! each distinct window runs the worker and the self-check once.
//!
//! - [`canonical`]: the form. Gates and leaves are coloured by structure (colour refinement over
//!   the AIG, from the leaves up and the outputs down, until the number of classes stops
//!   growing); ties of colour go to the position in the export, which is a function of the node
//!   IDs of the module and not of scheduling. Outputs are sorted by colour, then position; the
//!   gates are numbered in the binary order of a depth-first walk from the sorted outputs, each
//!   gate visiting its operands in colour order; the leaves are numbered by first appearance. A
//!   tie that falls differently for two equal windows gives two forms, which is a miss and never
//!   a wrong reuse.
//! - [`Context`]: what the structure does not show: the facts on leaves and outputs (a leaf that
//!   is constant, two leaves that are equal or complementary, an output that nothing reads), in
//!   canonical numbering, and the number of recipes the worker runs on the window
//!   (`logic_opt.recipes`: another script is another answer for the same form). `synth.lower`
//!   (`propagate_port_constants`) has already put every fact of the module into the body as
//!   structure, so the windows of a module body carry no facts and the context holds only the
//!   recipe count; the type is part of the key so that a later planner that has facts cannot
//!   share a result with a window that has others.
//! - [`Key`]: blake3 of the form hash and the context hash, 128 bits, no per-process seed. It is
//!   computed for every window, also with `logic_opt.reuse` off.
//! - [`ResultCache`]: the key to the verdict. A key is Vacant, `InFlight` or Done. The task that
//!   finds it Vacant takes it and runs; any other task compares the stored form and context with
//!   its own in full and ends. Nothing waits: the verdict is read when the results are used, in
//!   window order. A key whose parts differ is a collision: the window runs on its own and is
//!   not cached.
//!
//! # Memory
//!
//! The cache lives for one call of `synth.logic_opt`, all rounds. An entry holds the key, the
//! form (two `u32` per gate and one per output) and the verdict, which holds the answer AIG of an
//! accepted window and nothing but a message for the others. At most one entry per distinct
//! window of the call exists, so the cache is bounded by the windows of the call and does not
//! grow with run time beyond it; the distinct keys are counted in a set of 16 bytes per key. The
//! cost of a lookup is the gates of the window for the hash and, on a hit, for the comparison.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use sc_api::diag::Diagnostic;
use sc_bit::aiger::{Aig, AigAnd};

use super::AnswerCheck;
use super::estimate::Census;

/// The rounds of colour refinement after which the colouring is used as it is. Refinement stops
/// earlier when a round does not split a class; the cap only bounds the cost of a window with a
/// long chain, and a colouring that is not final costs reuse (more ties), never soundness.
const MAX_ROUNDS: usize = 64;

/// A window in canonical form: inputs `1..=inputs`, then the gates in order, then the outputs.
/// Literals are `2 * variable + complement`, variable 0 is the constant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
    /// The number of inputs (leaves).
    pub inputs: u32,
    /// The operands of each gate, larger literal first.
    pub ands: Vec<[u32; 2]>,
    /// The output literals.
    pub outputs: Vec<u32>,
}

impl Form {
    /// The form as an AIG in binary order, for the worker and the self-check.
    #[must_use]
    pub fn to_aig(&self) -> Aig {
        let i = self.inputs;
        let a = u32::try_from(self.ands.len()).unwrap_or(u32::MAX);
        Aig {
            max_var: i.saturating_add(a),
            inputs: (1..=i).map(|v| 2 * v).collect(),
            outputs: self.outputs.clone(),
            ands: self
                .ands
                .iter()
                .enumerate()
                .map(|(k, g)| AigAnd {
                    lhs: 2 * (i + 1 + u32::try_from(k).unwrap_or(u32::MAX)),
                    rhs0: g[0],
                    rhs1: g[1],
                })
                .collect(),
            ..Aig::default()
        }
    }

    /// The hash of the form: blake3, 128 bits.
    #[must_use]
    pub fn hash(&self) -> [u8; 16] {
        let mut h = blake3::Hasher::new();
        h.update(b"sc.logic_opt.form.v0");
        h.update(&self.inputs.to_le_bytes());
        h.update(&(self.ands.len() as u64).to_le_bytes());
        h.update(&(self.outputs.len() as u64).to_le_bytes());
        for g in &self.ands {
            h.update(&g[0].to_le_bytes());
            h.update(&g[1].to_le_bytes());
        }
        for o in &self.outputs {
            h.update(&o.to_le_bytes());
        }
        first16(&h.finalize())
    }
}

fn first16(h: &blake3::Hash) -> [u8; 16] {
    let mut out = [0u8; 16];
    out.copy_from_slice(&h.as_bytes()[..16]);
    out
}

/// The facts on the leaves and outputs of a window that its structure does not show, in the
/// canonical numbering of its [`Form`] (leaf `k` is input `k + 1`), each list sorted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    /// Leaves that are the constant `value`: `(leaf, value)`.
    pub leaf_const: Vec<(u32, bool)>,
    /// Leaves that are equal or complementary: `(low leaf, high leaf, complemented)`.
    pub leaf_eq: Vec<(u32, u32, bool)>,
    /// Outputs that nothing reads.
    pub out_unread: Vec<u32>,
    /// The number of recipes the worker runs on the window (`logic_opt.recipes`): another
    /// script is another answer, so it is part of what a key stands for.
    pub recipes: u32,
    /// How the answer is checked (`logic_opt.check`, [`AnswerCheck::code`]): a verdict reached
    /// by simulation is not a proof, so a key made under another check is another key.
    pub check: u8,
    /// The engine of the run (`logic_opt.engine`, [`Engine::code`](super::Engine::code)): the
    /// two engines give different answers for the same window.
    pub engine: u8,
}

impl Context {
    /// The context of a window that has no facts beyond its structure.
    #[must_use]
    pub fn empty() -> Context {
        Context::default()
    }

    /// The context with every list sorted and without duplicates.
    #[must_use]
    pub fn new(
        mut leaf_const: Vec<(u32, bool)>,
        mut leaf_eq: Vec<(u32, u32, bool)>,
        mut out_unread: Vec<u32>,
    ) -> Context {
        leaf_const.sort_unstable();
        leaf_const.dedup();
        leaf_eq.sort_unstable();
        leaf_eq.dedup();
        out_unread.sort_unstable();
        out_unread.dedup();
        Context {
            leaf_const,
            leaf_eq,
            out_unread,
            recipes: 0,
            check: 0,
            engine: 0,
        }
    }

    /// The context with the check of the run.
    #[must_use]
    pub fn with_check(mut self, check: AnswerCheck) -> Context {
        self.check = check.code();
        self
    }

    /// The context with the number of recipes of the run.
    #[must_use]
    pub fn with_recipes(mut self, recipes: u32) -> Context {
        self.recipes = recipes;
        self
    }

    /// The context with the engine of the run.
    #[must_use]
    pub fn with_engine(mut self, engine: super::Engine) -> Context {
        self.engine = engine.code();
        self
    }

    /// Whether the context holds no fact.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.leaf_const.is_empty() && self.leaf_eq.is_empty() && self.out_unread.is_empty()
    }

    /// The hash of the context: blake3, 128 bits.
    #[must_use]
    pub fn hash(&self) -> [u8; 16] {
        let mut h = blake3::Hasher::new();
        h.update(b"sc.logic_opt.context.v0");
        h.update(&(self.leaf_const.len() as u64).to_le_bytes());
        for (l, v) in &self.leaf_const {
            h.update(&l.to_le_bytes());
            h.update(&[u8::from(*v)]);
        }
        h.update(&(self.leaf_eq.len() as u64).to_le_bytes());
        for (a, b, c) in &self.leaf_eq {
            h.update(&a.to_le_bytes());
            h.update(&b.to_le_bytes());
            h.update(&[u8::from(*c)]);
        }
        h.update(&(self.out_unread.len() as u64).to_le_bytes());
        for o in &self.out_unread {
            h.update(&o.to_le_bytes());
        }
        h.update(&self.recipes.to_le_bytes());
        h.update(&[self.check]);
        h.update(&[self.engine]);
        first16(&h.finalize())
    }
}

/// The part of a window that a key stands for and that a hit compares in full.
#[derive(Debug, PartialEq, Eq)]
pub struct Parts {
    /// The canonical form.
    pub form: Form,
    /// The context.
    pub context: Context,
}

/// The key of a window: 128 bits of blake3 over the form hash and the context hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(pub [u8; 16]);

impl Key {
    /// The key of `form_hash` and `context_hash`.
    #[must_use]
    pub fn of(form_hash: &[u8; 16], context_hash: &[u8; 16]) -> Key {
        let mut h = blake3::Hasher::new();
        h.update(b"sc.logic_opt.key.v0");
        h.update(form_hash);
        h.update(context_hash);
        Key(first16(&h.finalize()))
    }

    /// The 64 bits of the key that seed the self-check (with the run seed).
    #[must_use]
    pub fn seed(&self) -> u64 {
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.0[..8]);
        u64::from_le_bytes(b)
    }
}

/// How a cache turns the hashes of a window into its key. [`Key::of`] outside tests.
pub type KeyFn = fn(&[u8; 16], &[u8; 16]) -> Key;

/// A window in canonical form with the order it was cut in.
#[derive(Debug)]
pub struct Canon {
    /// The canonical form.
    pub form: Form,
    /// For each input of the form, the index of the input of the window it stands for.
    pub in_perm: Vec<u32>,
    /// For each output of the form, the index of the output of the window it stands for.
    pub out_perm: Vec<u32>,
}

fn mix(a: u64, b: u64) -> u64 {
    let mut x = a ^ b.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn to_usize(x: u32) -> usize {
    x as usize
}

/// The colour of every variable of `aig` (index `v`), by refinement to a fixed point.
///
/// A gate takes its operands' colours and complements (as an unordered pair) and the colours of
/// the gates and outputs that read it; a leaf takes the readers only. The new colour mixes in
/// the old one, so classes only split. Sums are commutative, so no order of fan-in or fan-out
/// matters. Cost: one pass over the gates per round.
#[allow(
    clippy::many_single_char_names,
    reason = "i, n, v, a, b are counts and variables of the AIG"
)]
fn colours(aig: &Aig) -> Vec<u64> {
    let i = aig.inputs.len();
    let n = i + aig.ands.len();
    let mut col: Vec<u64> = (0..=n)
        .map(|v| match v {
            0 => 1,
            v if v <= i => 2,
            _ => 3,
        })
        .collect();
    let classes = |c: &[u64]| {
        let mut s = c.to_vec();
        s.sort_unstable();
        s.dedup();
        s.len()
    };
    let mut count = classes(&col);
    for _ in 0..MAX_ROUNDS {
        let mut readers = vec![0u64; n + 1];
        let mut fanin = vec![0u64; n + 1];
        for (k, g) in aig.ands.iter().enumerate() {
            let v = i + 1 + k;
            let (a, b) = (to_usize(g.rhs0 >> 1), to_usize(g.rhs1 >> 1));
            let (pa, pb) = (u64::from(g.rhs0 & 1), u64::from(g.rhs1 & 1));
            let (ca, cb) = (mix(col[a], pa), mix(col[b], pb));
            fanin[v] = ca.wrapping_add(cb);
            readers[a] = readers[a].wrapping_add(mix(mix(col[v], pa), cb));
            readers[b] = readers[b].wrapping_add(mix(mix(col[v], pb), ca));
        }
        for &o in &aig.outputs {
            let v = to_usize(o >> 1);
            readers[v] = readers[v].wrapping_add(mix(0x0A57, u64::from(o & 1)));
        }
        let next: Vec<u64> = (0..=n)
            .map(|v| {
                if v == 0 {
                    col[0]
                } else {
                    mix(mix(col[v], fanin[v]), readers[v])
                }
            })
            .collect();
        let now = classes(&next);
        col = next;
        if now == count {
            break;
        }
        count = now;
    }
    col
}

/// The canonical form of a window, with the permutations that map it back.
///
/// `aig` is the export of the window: inputs `2, 4, ...`, gates in binary order, no latch. Equal
/// windows (equal up to the order of their inputs and outputs and the numbering of their gates)
/// give equal forms except where colour refinement leaves a tie that is not an automorphism.
///
/// Cost: the gates of the window times the rounds of refinement (at most `MAX_ROUNDS`) and one
/// walk.
#[must_use]
#[allow(
    clippy::many_single_char_names,
    reason = "i, a, k, v are counts and variables of the AIG"
)]
pub fn canonical(aig: &Aig) -> Canon {
    let i = aig.inputs.len();
    let a = aig.ands.len();
    let col = colours(aig);
    let var_of = |l: u32| to_usize(l >> 1);
    // Outputs by colour, complement, position.
    let mut out_order: Vec<usize> = (0..aig.outputs.len()).collect();
    out_order.sort_by_key(|&k| {
        let l = aig.outputs[k];
        (col[var_of(l)], l & 1, k)
    });
    // `id[v]`: the variable of `v` in the form; `u32::MAX` while unplaced.
    let mut id = vec![u32::MAX; i + a + 1];
    id[0] = 0;
    let mut next_leaf = 1u32;
    let mut in_perm: Vec<u32> = Vec::with_capacity(i);
    let mut ands: Vec<[u32; 2]> = Vec::with_capacity(a);
    // The operands of a gate in visiting order: colour, complement, variable.
    let operands = |v: usize| -> [u32; 2] {
        let g = aig.ands[v - i - 1];
        let mut ops = [g.rhs0, g.rhs1];
        ops.sort_by_key(|&l| (col[var_of(l)], l & 1, l >> 1));
        ops
    };
    let mut place_leaf = |v: usize, id: &mut Vec<u32>, in_perm: &mut Vec<u32>| {
        if id[v] == u32::MAX {
            id[v] = next_leaf;
            next_leaf += 1;
            in_perm.push(u32::try_from(v - 1).unwrap_or(u32::MAX));
        }
    };
    let mut outputs = Vec::with_capacity(aig.outputs.len());
    let mut out_perm = Vec::with_capacity(aig.outputs.len());
    // Each stack entry: the gate and how many of its operands are done.
    let mut stack: Vec<(usize, u8)> = Vec::new();
    for &k in &out_order {
        let root = var_of(aig.outputs[k]);
        if root > i && id[root] == u32::MAX {
            stack.push((root, 0));
        } else if root >= 1 && root <= i {
            place_leaf(root, &mut id, &mut in_perm);
        }
        while let Some(&(v, stage)) = stack.last() {
            if stage < 2 {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
                let child = var_of(operands(v)[usize::from(stage)]);
                if child > i {
                    if id[child] == u32::MAX {
                        stack.push((child, 0));
                    }
                } else if child >= 1 {
                    place_leaf(child, &mut id, &mut in_perm);
                }
            } else {
                // Both operands are placed.
                let ops = operands(v);
                let lit = |l: u32, id: &[u32]| 2 * id[var_of(l)] + (l & 1);
                let (x, y) = (lit(ops[0], &id), lit(ops[1], &id));
                // Gates are numbered `i + 1 + position`; `i` is known up front.
                id[v] = u32::try_from(i + 1 + ands.len()).unwrap_or(u32::MAX);
                ands.push([x.max(y), x.min(y)]);
                stack.pop();
            }
        }
        let l = aig.outputs[k];
        outputs.push(2 * id[var_of(l)] + (l & 1));
        out_perm.push(u32::try_from(k).unwrap_or(u32::MAX));
    }
    // The inputs that no output reads come last, in their order.
    for v in 1..=i {
        place_leaf(v, &mut id, &mut in_perm);
    }
    Canon {
        form: Form {
            inputs: u32::try_from(i).unwrap_or(u32::MAX),
            ands,
            outputs,
        },
        in_perm,
        out_perm,
    }
}

/// What the self-check or the shape check said about an answer that was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The answer is not valid AIGER; the first broken rule.
    BadAiger(String),
    /// The answer does not fit the window.
    Shape(String),
    /// The self-check found a difference.
    Differs(String),
}

/// What the check of an accepted answer showed (`logic_opt.check`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checked {
    /// Every output is proved equal.
    Proved,
    /// No output differs, and the proof left outputs open within the budget (`prove`): why.
    Unproved(String),
    /// No output differs on the random patterns (`simulate`); nothing is proved.
    Simulated,
    /// The answer was not checked (`off`).
    Unchecked,
}

/// What became of the window of a key. Everything in it is a function of the form and the
/// context (the worker is deterministic on its input, the self-check budget is in conflicts and
/// its patterns are seeded from the key), so it holds for every window with the key.
#[derive(Debug)]
pub enum Verdict {
    /// Equal to the window and smaller: the answer, in the numbering of the form.
    Accepted {
        /// The answer.
        answer: Aig,
        /// The gates of the answer.
        after: Census,
        /// The estimated area of the answer.
        area_after: f64,
        /// What the check showed.
        checked: Checked,
    },
    /// The gain is below the threshold, so the window keeps its logic.
    BelowGain {
        /// The estimated area of the answer.
        area_after: f64,
        /// The gain of the answer.
        gain: f64,
    },
    /// The answer was refused.
    Refused(Refusal),
    /// The worker could not run; the diagnostic it gave (not yet named by a window).
    Failed(Diagnostic),
    /// The export, the write or the self-check failed with this error, which stops the run.
    Broken(Diagnostic),
}

/// A verdict with the price of the window it is for.
#[derive(Debug)]
pub struct Done {
    /// The gates of the window.
    pub before: Census,
    /// The estimated area of the window.
    pub area_before: f64,
    /// What became of it.
    pub verdict: Verdict,
    /// The answer of the whole script was refused: why, and its gates when it was valid AIGER.
    /// The verdict is then the one of the current script alone (an accepted answer or a gain
    /// below the threshold: the job falls back) or the refusal itself.
    pub refused: Option<RefusedAnswer>,
    /// The result of the current script alone was taken on price: it is cheaper than the answer
    /// of the whole script that was not refused, or that one is below the gain.
    pub first_won: bool,
    /// A problem of the intermediate file or of the answer in it, reported on its own.
    pub first_note: Option<FirstNote>,
}

/// What is wrong with the result of the current script alone, apart from the answer of the
/// whole script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirstNote {
    /// The file is missing, too large or not valid AIGER: what is wrong with it (`SYN0211`).
    File(String),
    /// Its answer was refused (`SYN0212`).
    Refused(Refusal),
}

/// An answer of the whole script that was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefusedAnswer {
    /// Why it was refused.
    pub refusal: Refusal,
    /// The AND gates of the answer, when it was valid AIGER.
    pub ands: Option<u32>,
}

struct Slot {
    parts: Arc<Parts>,
    done: Option<Arc<Done>>,
}

/// What [`ResultCache::claim`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Claim {
    /// Nobody has this key: the caller runs the window and calls [`ResultCache::finish`].
    Vacant,
    /// The key is in flight or done and its parts equal the caller's: the verdict is read later
    /// with [`ResultCache::get`].
    Hit,
    /// The key is taken by parts that differ: a hash collision. The caller runs on its own and
    /// does not cache.
    Collision,
}

/// The result cache of one call of `synth.logic_opt`. See the module docs for the bound.
pub struct ResultCache {
    map: Mutex<HashMap<Key, Slot>>,
    seen: Mutex<HashSet<Key>>,
    key_fn: KeyFn,
    runs: AtomicU64,
}

impl Default for ResultCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ResultCache {
    /// An empty cache with the key of [`Key::of`].
    #[must_use]
    pub fn new() -> ResultCache {
        ResultCache::with_key_fn(Key::of)
    }

    /// An empty cache with another key function. For a test that forces collisions.
    #[must_use]
    pub fn with_key_fn(key_fn: KeyFn) -> ResultCache {
        ResultCache {
            map: Mutex::new(HashMap::new()),
            seen: Mutex::new(HashSet::new()),
            key_fn,
            runs: AtomicU64::new(0),
        }
    }

    /// The key of a window.
    #[must_use]
    pub fn key(&self, parts: &Parts) -> Key {
        (self.key_fn)(&parts.form.hash(), &parts.context.hash())
    }

    /// Takes the key when it is Vacant; else compares the stored parts with `parts` in full,
    /// by pointer first. The lock is held for the lookup only.
    pub fn claim(&self, key: Key, parts: &Arc<Parts>) -> Claim {
        let stored = {
            let mut m = self.map.lock().unwrap_or_else(PoisonError::into_inner);
            match m.get(&key) {
                None => {
                    m.insert(
                        key,
                        Slot {
                            parts: Arc::clone(parts),
                            done: None,
                        },
                    );
                    return Claim::Vacant;
                }
                Some(s) => Arc::clone(&s.parts),
            }
        };
        if Arc::ptr_eq(&stored, parts) || *stored == **parts {
            Claim::Hit
        } else {
            Claim::Collision
        }
    }

    /// Records the verdict of a key that [`claim`](Self::claim) gave as Vacant.
    pub fn finish(&self, key: Key, done: Arc<Done>) {
        let mut m = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(s) = m.get_mut(&key) {
            s.done = Some(done);
        }
    }

    /// The verdict of a key, when it is Done.
    #[must_use]
    pub fn get(&self, key: &Key) -> Option<Arc<Done>> {
        let m = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        m.get(key).and_then(|s| s.done.clone())
    }

    /// Counts a worker run.
    pub fn count_run(&self) {
        self.runs.fetch_add(1, Ordering::Relaxed);
    }

    /// The worker runs counted so far.
    #[must_use]
    pub fn runs(&self) -> u64 {
        self.runs.load(Ordering::Relaxed)
    }

    /// Notes that a window with `key` exists; true the first time in the call.
    pub fn note_key(&self, key: Key) -> bool {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key)
    }

    /// The entries held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Whether no entry is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
