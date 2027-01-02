//! The counter tree of a sum from the arrival times of its bits: the Three Dimensional Method
//! of Oklobdzija, Villeger and Liu \[@oklobdzija96, section 3.2 and 3.3\], in the form of
//! three-greedy choices of Stelling, Martel, Oklobdzija and Ravi \[@stelling98, section 2.5\].
//!
//! The method treats the bits of one weight (a vertical compression slice) as a list sorted by
//! delay: a full adder takes the first three, the slowest of them on its fast input, its sum goes
//! back into the list and its carry into the list of the next slice, until three are left; a
//! half adder takes the two earliest first when the slice has an even number of inputs. So the
//! late bits meet the last adders and the early ones the first.
//!
//! Here the carry of the last adder of a slice is not kept apart as the second row of the final
//! adder, as in the paper; it is one more input of the next slice and each slice is reduced to
//! two signals. The two forms are the same parity rule (the paper's slice has one input less, so
//! even there is odd here): when the number of inputs is odd (and above two) one half adder
//! takes the two earliest; then every full adder takes the three earliest signals left until two
//! are left. The counts are the ones of a Dadda tree on the array of partial products (a column
//! of `k > 2` inputs ends in `ceil((k - 2) / 2)` counters, one of them a half adder when `k` is
//! odd), only the wiring differs.
//!
//! The delays of the counters are parameters of the method (the paper: they "can have any
//! value", fixed by the technology and the circuit): a [`CounterModel`] holds the delay of every
//! input pin to the sum and to the carry of a full adder and of a half adder, from the cell of
//! the library ([`CounterModel::from_cells`]) or from the units of the papers
//! ([`CounterModel::gates`]). The three signals of a full adder are given to its pins by the
//! least finish time of the counter, which puts the latest on the fastest pin.
//!
//! This is library code for a pass that rebuilds the counter tree of a region from a timing
//! view: [`plan`] is pure (signals are numbers), [`apply`] with [`gate_counter`] builds its
//! gates on any [`GateSink`], and lowering does not call it (lowering has no arrival times and
//! no choices). 4:2 compressors are out (no cell of the usable libraries).
//!
//! Cost: one heap per column, `O(n log n)` for `n` bits, serial and sized by the sum itself (the
//! matrix of one region, never the design). The columns are inherently ordered (a column reads
//! the carries of the one below); a region is one task of its caller.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use craft_bit::Lit;

use crate::map::fs_of_ps;
use crate::matchlib::{MatchLib, MultiCell};
use crate::prefix::GateSink;

/// One signal of a plan: an input (numbered column by column, bit by bit) or the output of a
/// counter (numbered in creation order after the inputs).
pub type Sig = u32;

/// The delay of an XOR in the units of [`CounterModel::gates`].
pub const XOR_DELAY: u64 = 2;
/// The delay of an AND or an OR in the units of [`CounterModel::gates`].
pub const AND_DELAY: u64 = 1;

/// A fault of the wiring, for the tests that must fail.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum TdmFault {
    /// The wiring of the method.
    #[default]
    None,
    /// The counters take their inputs by index (the first three of the column, the sums go to
    /// the back) and not by arrival.
    ByIndex,
}

/// The delays of the full adder and the half adder: for each input pin, the time to the sum and
/// to the carry. The pins of the model are numbered from the slowest to the fastest (the order
/// of [`Counter::ins`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CounterModel {
    /// Full adder: `fa[pin] = [to sum, to carry]`.
    pub fa: [[u64; 2]; 3],
    /// Half adder: `ha[pin] = [to sum, to carry]`.
    pub ha: [[u64; 2]; 2],
}

impl CounterModel {
    /// The counters of the lowering, in half units of an XOR (an XOR is 2, an AND or OR 1): the
    /// sum is two XOR from the two slow pins and one from the fast pin; the carry is
    /// `ab + (a ^ b) c`, so it reads the XOR of the two slow pins like the sum does. A half adder
    /// is an XOR (2) and an AND (1) from both pins.
    #[must_use]
    pub fn gates() -> CounterModel {
        CounterModel::from_gate_arcs(&GateArcs {
            xor: XOR_DELAY,
            and: AND_DELAY,
            or: AND_DELAY,
        })
    }

    /// The model of cells given by their arcs: `fa_arcs[input][output]` for the three inputs of a
    /// full adder (output 0 the sum, 1 the carry) and `ha_arcs` for the two of a half adder, in
    /// any unit. The pins are put in order from the slowest to the fastest (the largest arc of
    /// a pin decides, the pin number breaks a tie).
    #[must_use]
    pub fn from_cells(fa_arcs: [[u64; 2]; 3], ha_arcs: [[u64; 2]; 2]) -> CounterModel {
        let mut fa = fa_arcs;
        fa.sort_by_key(|p| Reverse(p[0].max(p[1])));
        let mut ha = ha_arcs;
        ha.sort_by_key(|p| Reverse(p[0].max(p[1])));
        CounterModel { fa, ha }
    }

    /// The model of the smallest full adder and half adder cells of a library, from their arcs at
    /// the gain of the cover (ps, as fs): the cells whose outputs are the sum and the carry of
    /// three and of two inputs, or their complements (the delay of the arc is what counts: the
    /// cover absorbs or adds the inverter). A cell that lacks an arc from an input to either
    /// output is passed over for the next smallest. `None` when the library has no such cell.
    #[must_use]
    pub fn from_lib(lib: &MatchLib) -> Option<CounterModel> {
        let fa = counter_arcs(lib, 3, 0x96, 0xE8)?;
        let ha = counter_arcs(lib, 2, 0x6, 0x8)?;
        Some(CounterModel::from_cells(
            [fa[0], fa[1], fa[2]],
            [ha[0], ha[1]],
        ))
    }

    /// The model of the counters that [`gate_counter`] builds, from the delays of the two-input
    /// gates `g` (one unit, fs for a library): the sum is two XOR deep from the two slow pins and
    /// one from the fast pin; the carry `a & b | c & (a ^ b)` is an XOR, an AND and an OR deep
    /// from the slow pins and an AND and an OR from the fast pin. A half adder is an XOR to the
    /// sum and an AND to the carry. [`CounterModel::gates`] is this model in the units of the
    /// papers (an XOR 2, an AND and an OR 1).
    #[must_use]
    pub fn from_gate_arcs(g: &GateArcs) -> CounterModel {
        // The slow pins reach the carry through `a ^ b` then `& c` or through `a & b`.
        let slow_carry = g.xor.saturating_add(g.and).max(g.and).saturating_add(g.or);
        let fast_carry = g.and.saturating_add(g.or);
        CounterModel {
            fa: [
                [2 * g.xor, slow_carry],
                [2 * g.xor, slow_carry],
                [g.xor, fast_carry],
            ],
            ha: [[g.xor, g.and], [g.xor, g.and]],
        }
    }

    /// The delay of the full adder of `lib` from its slowest input to the sum, in fs: from the
    /// smallest full adder cell with every arc, `None` when the library has no such cell. A
    /// library with no half adder cell still has this delay.
    #[must_use]
    pub fn full_adder_sum(lib: &MatchLib) -> Option<u64> {
        counter_arcs(lib, 3, 0x96, 0xE8)?.iter().map(|p| p[0]).max()
    }

    /// The model of a library: the full adder and the half adder from their cells where the
    /// library has them ([`CounterModel::from_lib`]), each one that it lacks from the gates `g`
    /// ([`CounterModel::from_gate_arcs`]), all in one unit. Also says which came from a cell.
    #[must_use]
    pub fn of_library(lib: &MatchLib, g: &GateArcs) -> (CounterModel, CounterParts) {
        let gates = CounterModel::from_gate_arcs(g);
        let fa = counter_arcs(lib, 3, 0x96, 0xE8);
        let ha = counter_arcs(lib, 2, 0x6, 0x8);
        let parts = CounterParts {
            full_cell: fa.is_some(),
            half_cell: ha.is_some(),
        };
        let cells = CounterModel::from_cells(
            fa.map_or(gates.fa, |v| [v[0], v[1], v[2]]),
            ha.map_or(gates.ha, |v| [v[0], v[1]]),
        );
        (cells, parts)
    }

    /// The times `(sum, carry)` of a full adder whose pins `0..3` (slowest first) read signals
    /// ready at `times`.
    #[must_use]
    pub fn fa_at(&self, times: [u64; 3]) -> (u64, u64) {
        let mut out = (0, 0);
        for (pin, t) in times.iter().enumerate() {
            out.0 = out.0.max(t.saturating_add(self.fa[pin][0]));
            out.1 = out.1.max(t.saturating_add(self.fa[pin][1]));
        }
        out
    }

    /// The times `(sum, carry)` of a half adder whose pins `0..2` read signals ready at `times`.
    #[must_use]
    pub fn ha_at(&self, times: [u64; 2]) -> (u64, u64) {
        let mut out = (0, 0);
        for (pin, t) in times.iter().enumerate() {
            out.0 = out.0.max(t.saturating_add(self.ha[pin][0]));
            out.1 = out.1.max(t.saturating_add(self.ha[pin][1]));
        }
        out
    }

    /// The pins of the three signals of a full adder ready at `times`: the permutation of the
    /// signals over the pins with the least finish time (the later of sum and carry, then the
    /// sum, then the carry, then the first in order), and the times it gives. The latest signal
    /// goes to the fastest pin whenever the pins are ordered by speed.
    #[must_use]
    pub fn fa_wiring(&self, times: [u64; 3]) -> ([usize; 3], (u64, u64)) {
        let mut best: Option<(Key, [usize; 3], (u64, u64))> = None;
        for perm in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            // `perm[pin]` is the signal on that pin.
            let at = [times[perm[0]], times[perm[1]], times[perm[2]]];
            let (s, c) = self.fa_at(at);
            let key = (s.max(c), s, c);
            if best.as_ref().is_none_or(|b| key < b.0) {
                best = Some((key, perm, (s, c)));
            }
        }
        best.map_or(([0, 1, 2], (0, 0)), |b| (b.1, b.2))
    }

    /// The same for a half adder.
    #[must_use]
    pub fn ha_wiring(&self, times: [u64; 2]) -> ([usize; 2], (u64, u64)) {
        let straight = self.ha_at(times);
        let crossed = self.ha_at([times[1], times[0]]);
        let key = |t: (u64, u64)| (t.0.max(t.1), t.0, t.1);
        if key(crossed) < key(straight) {
            ([1, 0], crossed)
        } else {
            ([0, 1], straight)
        }
    }
}

/// Which counters of a [`CounterModel::of_library`] come from a cell of the library.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CounterParts {
    /// The full adder is a cell of the library.
    pub full_cell: bool,
    /// The half adder is a cell of the library.
    pub half_cell: bool,
}

/// The delays of the two-input gates of a library, in fs at the gain of the cover: the largest
/// arc from an input to the output of the smallest cell of each function (an OR may be a NAND
/// with its inputs complemented, the same class).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GateArcs {
    /// An XOR.
    pub xor: u64,
    /// An AND.
    pub and: u64,
    /// An OR.
    pub or: u64,
}

impl GateArcs {
    /// The gates of `lib` (cells of `libs`), by the arcs of their Liberty timing at the gain of
    /// the cover ([`crate::matchlib::delay::GAIN`]), the gain the arcs of
    /// [`CounterModel::from_lib`] are read at. `None` when the library has no cell of the XOR,
    /// AND or OR class with a timed arc.
    #[must_use]
    pub fn from_lib(libs: &craft_db::LibSet, lib: &MatchLib) -> Option<GateArcs> {
        let arc = |tt: u64| -> Option<u64> {
            let (cell, _) = crate::prefix_profile::pick(lib, tt, 2)?;
            let master = libs.master(cell);
            let library = &libs.libs.get(libs.lib_of(cell).0)?.library;
            let delays = crate::matchlib::delay::pin_delays_ps(
                library,
                master,
                crate::matchlib::delay::GAIN,
            );
            let pins = lib.var_pins(cell)?;
            let worst = pins
                .iter()
                .map(|p| delays.get(usize::from(*p)).copied().flatten())
                .collect::<Option<Vec<f64>>>()?
                .into_iter()
                .fold(0.0, f64::max);
            u64::try_from(fs_of_ps(worst)?).ok()
        };
        Some(GateArcs {
            xor: arc(0x6)?,
            and: arc(0x8)?,
            or: arc(0xE)?,
        })
    }
}

/// The arcs `[to sum, to carry]` of each input of the smallest cell of `lib` with `inputs` inputs
/// whose two outputs are the tables `sum` and `carry`, or their complements, and that has every
/// arc, in fs.
fn counter_arcs(lib: &MatchLib, inputs: usize, sum: u64, carry: u64) -> Option<Vec<[u64; 2]>> {
    let mask = (1u64 << (1usize << inputs)) - 1;
    let mut cells: Vec<&MultiCell> = lib
        .multi_cells()
        .iter()
        .filter(|c| c.inputs.len() == inputs && c.outputs.len() == 2)
        .collect();
    cells.sort_by(|a, b| a.area.total_cmp(&b.area));
    cells.into_iter().find_map(|cell| {
        let pin_of = |table: u64| {
            cell.outputs
                .iter()
                .find(|o| o.bits & mask == table || !o.bits & mask == table)
        };
        let (sum_pin, carry_pin) = (pin_of(sum)?.pin, pin_of(carry)?.pin);
        let delay = |from: u16, to: u16| -> Option<u64> {
            let ps = cell.arcs.iter().find(|a| a.from == from && a.to == to)?.ps;
            u64::try_from(fs_of_ps(ps)?).ok()
        };
        cell.inputs
            .iter()
            .map(|p| Some([delay(*p, sum_pin)?, delay(*p, carry_pin)?]))
            .collect()
    })
}

/// The order of two wirings of a full adder: the later of sum and carry, the sum, the carry.
type Key = (u64, u64, u64);

/// One counter: a full adder, or a half adder (`ins[2]` unused).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Counter {
    /// The inputs by pin of the model, slowest pin first (a half adder uses the first two).
    pub ins: [Sig; 3],
    /// Whether it is a half adder.
    pub half: bool,
    /// The sum, in the column of the inputs.
    pub sum: Sig,
    /// The carry, in the next column.
    pub carry: Sig,
    /// The column of the inputs.
    pub col: usize,
}

/// The counter tree of a matrix: the counters in creation order (a counter reads only signals
/// made before it) and what is left in each column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The counters, column by column.
    pub counters: Vec<Counter>,
    /// The signals left in each column (at most two), earliest first.
    pub cols: Vec<Vec<Sig>>,
    /// The time each signal is ready: the inputs, then the outputs of the counters.
    pub arrival: Vec<u64>,
}

impl Plan {
    /// The number of full adders and half adders.
    #[must_use]
    pub fn counts(&self) -> (usize, usize) {
        let half = self.counters.iter().filter(|c| c.half).count();
        (self.counters.len() - half, half)
    }

    /// The latest time any signal left in a column is ready.
    #[must_use]
    pub fn finish(&self) -> u64 {
        self.cols
            .iter()
            .flatten()
            .map(|s| self.arrival[*s as usize])
            .max()
            .unwrap_or(0)
    }

    /// The number of counter levels from an input to the latest signal: every counter is one
    /// level.
    #[must_use]
    pub fn levels(&self) -> u32 {
        counter_levels(
            self.arrival.len() - 2 * self.counters.len(),
            self.counters
                .iter()
                .map(|c| (c.ins, c.half, c.sum, c.carry)),
        )
    }
}

/// The number of counter levels of a tree of `inputs` signals and the counters `(ins, half, sum,
/// carry)` in creation order (every output is one level above its latest input).
#[must_use]
pub fn counter_levels(
    inputs: usize,
    counters: impl Iterator<Item = ([Sig; 3], bool, Sig, Sig)>,
) -> u32 {
    let mut level: Vec<u32> = vec![0; inputs];
    let mut deepest = 0;
    for (ins, half, sum, carry) in counters {
        let used = if half { &ins[..2] } else { &ins[..] };
        let l = 1 + used.iter().map(|s| level[*s as usize]).max().unwrap_or(0);
        for out in [sum, carry] {
            let out = out as usize;
            if level.len() <= out {
                level.resize(out + 1, 0);
            }
            level[out] = l;
        }
        deepest = deepest.max(l);
    }
    deepest
}

/// The signals of a column that are still to be reduced: earliest first.
struct Pool {
    heap: BinaryHeap<Reverse<(u64, Sig)>>,
    /// The signals in index order, for [`TdmFault::ByIndex`].
    queue: VecDeque<Sig>,
    by_index: bool,
}

impl Pool {
    fn new(by_index: bool) -> Pool {
        Pool {
            heap: BinaryHeap::new(),
            queue: VecDeque::new(),
            by_index,
        }
    }

    fn len(&self) -> usize {
        self.heap.len() + self.queue.len()
    }

    fn push(&mut self, arrival: u64, s: Sig) {
        if self.by_index {
            self.queue.push_back(s);
        } else {
            self.heap.push(Reverse((arrival, s)));
        }
    }

    fn pop(&mut self) -> Option<Sig> {
        if self.by_index {
            self.queue.pop_front()
        } else {
            self.heap.pop().map(|Reverse((_, s))| s)
        }
    }

    /// What is left, earliest first.
    fn drain(mut self, arrival: &[u64]) -> Vec<Sig> {
        let mut out = Vec::with_capacity(self.len());
        while let Some(s) = self.pop() {
            out.push(s);
        }
        if self.by_index {
            out.sort_by_key(|s| (arrival[*s as usize], *s));
        }
        out
    }
}

/// The tree under construction: the arrival of every signal and the counters so far.
struct Build<'m> {
    model: &'m CounterModel,
    arrival: Vec<u64>,
    counters: Vec<Counter>,
}

impl Build<'_> {
    /// A counter over `signals` (two for a half adder, three for a full adder) in column `col`:
    /// the signals go to the pins of the least finish time, slowest pin first. Returns its sum
    /// and carry.
    fn counter(&mut self, signals: &[Sig], col: usize) -> (Sig, Sig) {
        let half = signals.len() == 2;
        let mut ins = [0; 3];
        let (s_t, c_t) = if half {
            let t = [
                self.arrival[signals[0] as usize],
                self.arrival[signals[1] as usize],
            ];
            let (wire, times) = self.model.ha_wiring(t);
            for (pin, sig) in wire.iter().enumerate() {
                ins[pin] = signals[*sig];
            }
            times
        } else {
            let t = [
                self.arrival[signals[0] as usize],
                self.arrival[signals[1] as usize],
                self.arrival[signals[2] as usize],
            ];
            let (wire, times) = self.model.fa_wiring(t);
            for (pin, sig) in wire.iter().enumerate() {
                ins[pin] = signals[*sig];
            }
            times
        };
        let sum = Sig::try_from(self.arrival.len()).unwrap_or(Sig::MAX);
        self.arrival.push(s_t);
        let carry = Sig::try_from(self.arrival.len()).unwrap_or(Sig::MAX);
        self.arrival.push(c_t);
        self.counters.push(Counter {
            ins,
            half,
            sum,
            carry,
            col,
        });
        (sum, carry)
    }
}

/// The counter tree of columns whose bits are ready at `arrivals[col][i]`, with the delays of
/// `model`. The inputs are the signals `0..` in column-major order.
#[must_use]
pub fn plan(arrivals: &[Vec<u64>], model: &CounterModel, fault: TdmFault) -> Plan {
    let by_index = fault == TdmFault::ByIndex;
    let mut b = Build {
        model,
        arrival: arrivals.iter().flatten().copied().collect(),
        counters: Vec::new(),
    };
    let mut cols: Vec<Vec<Sig>> = Vec::with_capacity(arrivals.len());
    let mut carries: Vec<Sig> = Vec::new();
    let mut next_input: Sig = 0;
    for (col, col_arr) in arrivals.iter().enumerate() {
        let mut pool = Pool::new(by_index);
        let mut inputs: Vec<Sig> = Vec::with_capacity(col_arr.len() + carries.len());
        for _ in col_arr {
            inputs.push(next_input);
            next_input += 1;
        }
        inputs.append(&mut carries);
        for s in &inputs {
            pool.push(b.arrival[*s as usize], *s);
        }
        let mut made: Vec<Sig> = Vec::new();
        if pool.len() > 2 && pool.len() % 2 == 1 {
            reduce(&mut pool, &mut b, 2, col, &mut made);
        }
        while pool.len() > 2 && reduce(&mut pool, &mut b, 3, col, &mut made) {}
        cols.push(pool.drain(&b.arrival));
        carries = made;
    }
    Plan {
        counters: b.counters,
        cols,
        arrival: b.arrival,
    }
}

/// One counter on the `take` earliest signals of `pool`: its sum goes back to the pool, its
/// carry to `carries`. False when the pool holds fewer signals than that.
fn reduce(
    pool: &mut Pool,
    b: &mut Build<'_>,
    take: usize,
    col: usize,
    carries: &mut Vec<Sig>,
) -> bool {
    let mut signals = [0; 3];
    for slot in signals.iter_mut().take(take) {
        let Some(s) = pool.pop() else {
            return false;
        };
        *slot = s;
    }
    let (sum, carry) = b.counter(&signals[..take], col);
    pool.push(b.arrival[sum as usize], sum);
    carries.push(carry);
    true
}

/// The time each signal left in a column of `plan` is ready when its inputs are ready at
/// `inputs` (column-major, as the plan numbers them), in the delays of `model`: every counter is
/// timed with its best wiring, as the mapper binds the pins of a cell, so a plan made for other
/// arrivals is timed as it would be built. The plan's own arrivals are these when `inputs` are
/// the ones it was made for.
#[must_use]
pub fn row_times(plan: &Plan, inputs: &[u64], model: &CounterModel) -> Vec<Vec<u64>> {
    let mut t: Vec<u64> = inputs.to_vec();
    t.resize(plan.arrival.len(), 0);
    for c in &plan.counters {
        let at = |i: usize| t[c.ins[i] as usize];
        let (s, k) = if c.half {
            model.ha_wiring([at(0), at(1)]).1
        } else {
            model.fa_wiring([at(0), at(1), at(2)]).1
        };
        t[c.sum as usize] = s;
        t[c.carry as usize] = k;
    }
    plan.cols
        .iter()
        .map(|c| c.iter().map(|s| t[*s as usize]).collect())
        .collect()
}

/// The order of two trees by the times their rows are ready (`rows[col]`, at most two a column):
/// the latest of all, then the sum over the columns of the later row of each. The smaller key
/// is the earlier tree.
#[must_use]
pub fn rows_key(rows: &[Vec<u64>]) -> (u64, u64) {
    let later: Vec<u64> = rows
        .iter()
        .map(|c| c.iter().copied().max().unwrap_or(0))
        .collect();
    (
        later.iter().copied().max().unwrap_or(0),
        later.iter().fold(0u64, |a, b| a.saturating_add(*b)),
    )
}

/// One output of a counter.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CounterOut {
    /// The sum.
    Sum,
    /// The carry.
    Carry,
}

/// The gates of one output of a counter on a [`GateSink`]: the sum or the carry of `a + b + c`
/// (of `a + b` for a half adder). The third input is the one that is one XOR deep to the sum, the
/// fastest pin of the model. The sink folds constants and hashes, so the gates that the sum and
/// the carry share are made once, by whichever is asked first.
///
/// # Errors
/// The sink's.
pub fn gate_counter<S: GateSink>(
    sink: &mut S,
    half: bool,
    [first, second, third]: [Lit; 3],
    out: CounterOut,
) -> Result<Lit, S::Error> {
    match (half, out) {
        (true, CounterOut::Sum) => sink.xor(first, second),
        (true, CounterOut::Carry) => sink.and(first, second),
        (false, CounterOut::Sum) => {
            let pair_sum = sink.xor(first, second)?;
            sink.xor(pair_sum, third)
        }
        (false, CounterOut::Carry) => {
            let pair_sum = sink.xor(first, second)?;
            let pair_carry = sink.and(first, second)?;
            let late = sink.and(pair_sum, third)?;
            sink.or(pair_carry, late)
        }
    }
}

/// Why [`apply`] cannot build a plan.
#[derive(Debug, PartialEq, Eq)]
pub enum ApplyError<E> {
    /// The plan has `planned` inputs and `given` literals were passed.
    Inputs {
        /// The literals given.
        given: usize,
        /// The inputs of the plan.
        planned: usize,
    },
    /// Only `emitted` of the `outputs` outputs of the counters could be made: a counter reads a
    /// signal that nothing makes.
    Stuck {
        /// The outputs made.
        emitted: usize,
        /// The outputs of the plan.
        outputs: usize,
    },
    /// The maker failed.
    Make(E),
}

/// The literals of every signal of `plan`, given those of its inputs (column-major) and `make`,
/// which builds one output of one counter from the literals of its inputs.
///
/// The counters are made in the order of the plan, each as soon as its inputs are made, the sum
/// before the carry. The mapper binds the pins of a full adder cell, so the order decides no pin.
///
/// # Errors
/// [`ApplyError::Inputs`] when `inputs` are not the inputs of the plan, [`ApplyError::Stuck`]
/// when an output cannot be made, and [`ApplyError::Make`] with the first error of `make`.
pub fn apply<E>(
    plan: &Plan,
    inputs: &[Lit],
    mut make: impl FnMut(bool, [Lit; 3], CounterOut) -> Result<Lit, E>,
) -> Result<Vec<Lit>, ApplyError<E>> {
    let outputs = 2 * plan.counters.len();
    let planned = plan.arrival.len().saturating_sub(outputs);
    if inputs.len() != planned {
        return Err(ApplyError::Inputs {
            given: inputs.len(),
            planned,
        });
    }
    let mut lits: Vec<Lit> = Vec::with_capacity(plan.arrival.len());
    lits.extend_from_slice(inputs);
    lits.resize(plan.arrival.len(), Lit::FALSE);
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); plan.arrival.len()];
    let mut pending: Vec<usize> = vec![0; plan.counters.len()];
    for (k, c) in plan.counters.iter().enumerate() {
        let used = if c.half { 2 } else { 3 };
        for sig in &c.ins[..used] {
            if *sig as usize >= planned {
                readers[*sig as usize].push(k);
                pending[k] += 1;
            }
        }
    }
    let mut ready: BinaryHeap<Reverse<usize>> = pending
        .iter()
        .enumerate()
        .filter(|(_, p)| **p == 0)
        .map(|(k, _)| Reverse(k))
        .collect();
    let mut emitted = 0;
    while let Some(Reverse(k)) = ready.pop() {
        let c = &plan.counters[k];
        let at = |i: usize| lits[c.ins[i] as usize];
        let ins = [at(0), at(1), if c.half { Lit::FALSE } else { at(2) }];
        for (which, sig) in [(CounterOut::Sum, c.sum), (CounterOut::Carry, c.carry)] {
            lits[sig as usize] = make(c.half, ins, which).map_err(ApplyError::Make)?;
            emitted += 1;
            for r in &readers[sig as usize] {
                pending[*r] -= 1;
                if pending[*r] == 0 {
                    ready.push(Reverse(*r));
                }
            }
        }
    }
    if emitted != outputs {
        return Err(ApplyError::Stuck { emitted, outputs });
    }
    Ok(lits)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    /// The values of the signals of a plan for the input values `inputs`: every counter adds its
    /// inputs.
    fn evaluate(plan: &Plan, inputs: &[u64]) -> Vec<u64> {
        let mut v = inputs.to_vec();
        v.resize(plan.arrival.len(), 0);
        for c in &plan.counters {
            let n = if c.half { 2 } else { 3 };
            let s: u64 = c.ins[..n].iter().map(|i| v[*i as usize]).sum();
            v[c.sum as usize] = s & 1;
            v[c.carry as usize] = s >> 1;
        }
        v
    }

    fn rows(plan: &Plan, v: &[u64]) -> u64 {
        let mut total = 0u64;
        for (k, col) in plan.cols.iter().enumerate() {
            for s in col {
                total = total.wrapping_add(v[*s as usize] << k);
            }
        }
        total & ((1u64 << plan.cols.len()) - 1)
    }

    #[test]
    fn the_late_bit_meets_the_last_counter() {
        let model = CounterModel::gates();
        // Six bits: four at 0 and two at 9. The late ones meet only the last counter.
        let p = plan(&[vec![9, 0, 0, 0, 0, 9]], &model, TdmFault::None);
        assert!(!p.counters[0].ins.contains(&0) && !p.counters[0].ins.contains(&5));
        assert!(p.counters.last().unwrap().ins.contains(&0));
        // By index the first counter takes the first late bit.
        let q = plan(&[vec![9, 0, 0, 0, 0, 9]], &model, TdmFault::ByIndex);
        assert!(q.counters[0].ins.contains(&0), "{:?}", q.counters[0]);
    }

    #[test]
    fn the_latest_signal_goes_to_the_fastest_pin() {
        let model = CounterModel::gates();
        // Of three signals the one that is late is on the fastest pin (the last), whichever it is.
        for late in 0..3 {
            let mut times = [0u64; 3];
            times[late] = 7;
            let (wire, (sum, carry)) = model.fa_wiring(times);
            assert_eq!(wire[2], late, "{wire:?}");
            assert_eq!(sum, 7 + model.fa[2][0]);
            assert_eq!(carry, 7 + model.fa[2][1]);
        }
        // In a plan every full adder has its latest signal on the fastest pin.
        let p = plan(&[vec![0, 0, 0, 0, 3, 7, 9, 9, 11]], &model, TdmFault::None);
        for c in p.counters.iter().filter(|c| !c.half) {
            let t = |i: usize| p.arrival[c.ins[i] as usize];
            assert!(t(2) >= t(0) && t(2) >= t(1), "{c:?}");
        }
    }

    #[test]
    fn a_plan_adds_what_it_is_given() {
        let model = CounterModel::gates();
        for n in 1..=5usize {
            for h in 0..=6usize {
                let arr: Vec<Vec<u64>> = (0..n)
                    .map(|c| {
                        (0..h)
                            .map(|i| u64::try_from((c * 3 + i * 5) % 7).unwrap())
                            .collect()
                    })
                    .collect();
                let total = n * h;
                if total > 16 {
                    continue;
                }
                let p = plan(&arr, &model, TdmFault::None);
                assert!(p.cols.iter().all(|c| c.len() <= 2));
                for bits in 0u64..(1u64 << total) {
                    let inputs: Vec<u64> = (0..total).map(|i| bits >> i & 1).collect();
                    let v = evaluate(&p, &inputs);
                    let mut want = 0u64;
                    let mut at = 0;
                    for c in 0..n {
                        for _ in 0..h {
                            want = want.wrapping_add(inputs[at] << c);
                            at += 1;
                        }
                    }
                    assert_eq!(rows(&p, &v), want & ((1 << n) - 1), "{n}x{h} {bits:#b}");
                }
            }
        }
    }

    #[test]
    fn a_model_from_cells_orders_the_pins_slowest_first() {
        let m = CounterModel::from_cells([[10, 9], [30, 20], [20, 25]], [[5, 4], [9, 3]]);
        assert_eq!(m.fa[0], [30, 20]);
        assert_eq!(m.fa[2], [10, 9]);
        assert_eq!(m.ha[0], [9, 3]);
    }

    /// The literals of a wrong number of inputs are refused, with both numbers.
    #[test]
    fn apply_refuses_a_wrong_number_of_inputs() {
        let p = plan(&[vec![0, 0, 0]], &CounterModel::gates(), TdmFault::None);
        let e = apply(&p, &[Lit::TRUE; 2], |_, _, _| Ok::<_, ()>(Lit::TRUE)).unwrap_err();
        assert_eq!(
            e,
            ApplyError::Inputs {
                given: 2,
                planned: 3
            }
        );
    }

    /// A plan whose counters read each other's outputs cannot be built: it is refused with the
    /// number of outputs made and not silently filled with constants.
    #[test]
    fn apply_refuses_a_plan_that_cannot_be_ordered() {
        let p = Plan {
            counters: vec![
                Counter {
                    ins: [2, 2, 2],
                    half: false,
                    sum: 0,
                    carry: 1,
                    col: 0,
                },
                Counter {
                    ins: [0, 0, 0],
                    half: false,
                    sum: 2,
                    carry: 3,
                    col: 0,
                },
            ],
            cols: vec![vec![]],
            arrival: vec![0; 4],
        };
        let e = apply(&p, &[], |_, _, _| Ok::<_, ()>(Lit::TRUE)).unwrap_err();
        assert_eq!(
            e,
            ApplyError::Stuck {
                emitted: 0,
                outputs: 4
            }
        );
    }

    /// The first error of the maker comes back as it is.
    #[test]
    fn apply_returns_the_error_of_the_maker() {
        let p = plan(&[vec![0, 0, 0]], &CounterModel::gates(), TdmFault::None);
        let e = apply(&p, &[Lit::TRUE; 3], |_, _, _| Err("no")).unwrap_err();
        assert_eq!(e, ApplyError::Make("no"));
    }

    /// Times that would overflow stay at the top instead of wrapping.
    #[test]
    fn the_times_saturate() {
        let m = CounterModel::gates();
        assert_eq!(m.fa_at([u64::MAX; 3]), (u64::MAX, u64::MAX));
        assert_eq!(m.ha_at([u64::MAX; 2]), (u64::MAX, u64::MAX));
    }
}
