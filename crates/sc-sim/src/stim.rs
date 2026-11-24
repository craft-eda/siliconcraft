//! Stimulus: where the words of the inputs and the initial values come from.
//!
//! A [`Source`] gives the word of an input for a step and a word index, and the initial word of
//! a register. [`Counter`] is a counter-based generator (`SplitMix64` finaliser), so a word
//! depends on its key, step and seed only and is made on the fly: memory does not grow with
//! inputs times steps. [`Stimulus`] adds the roles of the inputs on top of a source.

use crate::seq::{Init, Role, Seq};

/// The `SplitMix64` output function (Steele, Lea and Flood, OOPSLA 2014).
#[must_use]
pub const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The step of the `SplitMix64` state.
pub const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// Salt that separates the initial words of a [`Counter`] from its input words.
const INIT_SALT: u64 = 0x5EED_1417_C0FF_EE01;

/// Word `step` (from 0) of the stream of `key` under `seed`: a function of the three alone.
#[must_use]
pub const fn keyed_word(seed: u64, key: u64, step: u64) -> u64 {
    mix(mix(seed ^ mix(key)).wrapping_add(GOLDEN.wrapping_mul(step.wrapping_add(1))))
}

/// The words `0..out.len()` of the stream of `key` under `seed`.
pub fn keyed_row(seed: u64, key: u64, out: &mut [u64]) {
    let mut state = mix(seed ^ mix(key));
    for o in out {
        state = state.wrapping_add(GOLDEN);
        *o = mix(state);
    }
}

/// The words a run reads. `w` is the index of a word among all the words of the run (a lane
/// group), `key` names an input or a register, so a word does not depend on the order in which
/// a caller asks for it.
pub trait Source: Sync {
    /// The word of input `key` at `step` for word `w`.
    fn input(&self, key: u64, step: usize, w: usize) -> u64;
    /// The initial word of the register `key` for word `w`, used by a register with
    /// [`Init::Free`].
    fn init(&self, key: u64, w: usize) -> u64;
    /// The words `first_w..first_w + row.len()` of input `key` at `step`: the same words as
    /// [`Source::input`], and a source overrides it to hoist what depends on the key alone.
    fn input_row(&self, key: u64, step: usize, first_w: usize, row: &mut [u64]) {
        for (j, x) in row.iter_mut().enumerate() {
            *x = self.input(key, step, first_w + j);
        }
    }
}

/// A counter-based source: word `w` has its own seed, and the word of a key and step is
/// [`keyed_word`] of it. The initial words use the seed of the word xor a fixed salt.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Counter {
    seeds: Vec<u64>,
}

impl Counter {
    /// A counter with one seed per word.
    #[must_use]
    pub fn new(seeds: Vec<u64>) -> Counter {
        Counter { seeds }
    }
}

impl Source for Counter {
    fn input(&self, key: u64, step: usize, w: usize) -> u64 {
        keyed_word(self.seeds[w], key, step as u64)
    }

    fn init(&self, key: u64, w: usize) -> u64 {
        keyed_word(self.seeds[w] ^ INIT_SALT, key, 0)
    }

    /// The same words as `keyed_word`, with `mix(key)` made once for the row.
    fn input_row(&self, key: u64, step: usize, first_w: usize, row: &mut [u64]) {
        let mk = mix(key);
        let add = GOLDEN.wrapping_mul((step as u64).wrapping_add(1));
        for (j, x) in row.iter_mut().enumerate() {
            *x = mix(mix(self.seeds[first_w + j] ^ mk).wrapping_add(add));
        }
    }
}

/// A source with the roles of the inputs: inputs of [`Role::Reset`] are active in all lanes for
/// the first `reset_steps` steps, then inactive except in the lanes of `minority`, which keep
/// random values; inputs of [`Role::Free`] are random.
#[derive(Clone, Debug)]
pub struct Stimulus<S> {
    /// The source of the random words.
    pub src: S,
    /// The steps in which every reset input is active in all lanes.
    pub reset_steps: usize,
    /// The lanes (bits of a word) in which a reset input stays random after the reset steps.
    /// No caller outside the tests sets it yet.
    pub minority: u64,
}

impl<S: Source> Stimulus<S> {
    /// No reset steps and no minority lanes: a reset input is inactive in every step. Callers
    /// whose inputs are all [`Role::Free`] never see the difference.
    #[must_use]
    pub fn new(src: S) -> Stimulus<S> {
        Stimulus {
            src,
            reset_steps: 0,
            minority: 0,
        }
    }

    /// The word of an input.
    #[must_use]
    pub fn input(&self, role: Role, key: u64, step: usize, w: usize) -> u64 {
        match role {
            Role::Free => self.src.input(key, step, w),
            Role::Reset { active } => {
                let on = if active { !0 } else { 0 };
                if step < self.reset_steps {
                    on
                } else {
                    let rand = self.src.input(key, step, w);
                    (!on & !self.minority) | (rand & self.minority)
                }
            }
        }
    }

    /// The words `first_w..first_w + row.len()` of an input at `step`: those of
    /// [`Stimulus::input`], made a row at a time.
    pub fn fill_input(&self, role: Role, key: u64, step: usize, first_w: usize, row: &mut [u64]) {
        match role {
            Role::Free => self.src.input_row(key, step, first_w, row),
            Role::Reset { .. } => {
                for (j, x) in row.iter_mut().enumerate() {
                    *x = self.input(role, key, step, first_w + j);
                }
            }
        }
    }

    /// The initial word of a register.
    #[must_use]
    pub fn init(&self, init: Init, key: u64, w: usize) -> u64 {
        match init {
            Init::Zero => 0,
            Init::One => !0,
            Init::Free => self.src.init(key, w),
        }
    }

    /// The values of one lane (bit `lane` of word `w`) for `steps` steps, as bits: the initial
    /// value of every register, then the value of every input per step. These are exactly the
    /// bits a run puts in that lane, so a replay reproduces it.
    #[must_use]
    pub fn lane_bits(&self, seq: &Seq, w: usize, lane: u32, steps: usize) -> LaneBits {
        let bit = |x: u64| x >> lane & 1 == 1;
        LaneBits {
            init: seq
                .regs()
                .iter()
                .map(|r| bit(self.init(r.init, r.key, w)))
                .collect(),
            steps: (0..steps)
                .map(|t| {
                    seq.inputs()
                        .iter()
                        .map(|i| bit(self.input(i.role, i.key, t, w)))
                        .collect()
                })
                .collect(),
        }
    }
}

/// One lane of a run: see [`Stimulus::lane_bits`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LaneBits {
    /// The initial value of each register, in register order.
    pub init: Vec<bool>,
    /// Per step, the value of each input, in input order.
    pub steps: Vec<Vec<bool>>,
}
