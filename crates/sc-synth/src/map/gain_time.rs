//! Duplication, sizing and merging of the gain-based mapper (Hu, Watanabe, Kondratyev and
//! Marek-Sadowska, DAC 2003, sections 3.2.2, 3.2.4 and 3.2.5, p. 577 to 578; key `hu03`), and
//! the timer they read (departure 3.8 of the plan).
//!
//! The input is the selected network of [`Selection`] (cells with their fanins and the loads
//! of the outputs), taken over as a [`Net`]: gates in topological order, each reading the gate
//! (copy) that drives each pin. [`Net::finish`] runs the three passes in Hu's order and gives
//! a network of real library cells, with copies, that [`Net::gates`] turns into the gates of
//! a [`Cover`] for the netlist writer.
//!
//! # The timer
//!
//! The cover's own timing cannot see a max-load violation: under the class delays a gate has
//! the delay of its class whatever it drives. The timer here uses the delay of the real cell
//! (a member of a class) at the real load: `d = e * (load / C_IN) + p` (EQ1 with the stage gain
//! `load / C_IN`; `e`, `p` and `C_IN` of the member, at the target slew; see `matchlib/gain.rs`).
//! The load of a gate is the input capacitance of every reader pin (the member each reader
//! has now, gate copies included), plus the wire capacitance of the net (a function of the
//! number of reader pins: the wire-load model; `C_2pin` per pin by default, as the selection
//! counts it), plus the load given for each output. The arrival of a gate is the latest
//! arrival of its fanins plus its delay; a source has the arrival of its drive. The required
//! time of a gate is the earliest of the required times of its outputs and, over its reader
//! pins, the required time of the reader less the reader's delay. [`Net::time`] computes all
//! three over the whole network in two sweeps. The passes below do not call it per gate: a
//! pass takes the arrivals once at its start, and the required times it needs on the way, from
//! the readers it has finished with (see "Order").
//!
//! # Duplication (3.2.2), with sizing (3.2.4)
//!
//! Gates are visited from the outputs (a gate is visited when every reader pin has been
//! visited, the largest topological position first). At a gate `s`, with `R'` the real required
//! time (the earliest over its readers, which are final) and `load` its real load:
//!
//! 1. `max_load(s) > load`: nothing to duplicate (Hu: "if max-load of s is larger than its
//!    fanout load, we skip").
//! 2. Otherwise the violation is tolerated, and `s` skipped, when the partial slack
//!    `S(s) = R' - D(s)` (EQ7) covers the extra delay of some member of its class (sizing is
//!    interleaved with duplication, so a larger member that drives the load within `S` avoids
//!    the copy): `d(member, real load) - d(class) <= S(s)`.
//!    `D(s)` is the arrival of the solution under the class delays (computed here from the
//!    fanins: the latest `D` of a fanin plus the class delay), because the cone of `s` has not
//!    been visited yet.
//! 3. Otherwise `s` is duplicated when it is on the critical path. Our reading, not Hu's: a
//!    gate is critical when its real slack is zero or negative: `R' - A(s) <= 0`, `A(s)` the
//!    real arrival from the timer at the start of the pass. The cone of `s` is untouched when
//!    `s` is visited, so `A(s)` is exact then, except for the load that copies of the readers
//!    added to cone gates (a duplicated reader adds its pins to its fanins, which this pass has
//!    not seen); that makes `A` a lower bound, and the test a filter, as Hu's "critical path"
//!    is.
//! 4. Which readers a copy takes (our reading, section 7 of the plan; Hu gives no rule). The
//!    reader pins are ordered by their required time, `R'(reader) - d(reader)`, latest first
//!    (the least critical), ties by reader and pin. The original copy keeps the outputs (ports,
//!    registers and demands read copy 0) and takes pins in that order while its load stays below
//!    its max load; the next copy takes the following pins the same way, and so on. So the
//!    most critical readers end on the last copy, which is the lightest loaded. A pin that does not
//!    fit an empty copy is placed on it alone (the copy still violates; it is as good as
//!    any). Each copy reads the same fanins as the original, so every fanin gets one more
//!    reader pin; they are visited later and meet the load.
//! 5. Every copy (and the original, when it was not duplicated) is sized with the partial
//!    slack: of the members of its class it takes the smallest by Liberty area whose delay at
//!    the load, less the class delay, is within `S`; the selected member when none is (a tie in
//!    area keeps the selected member, then the lowest index). Hu: "we choose the smallest
//!    library cell which can be tolerated by partial slack".
//!
//! # Merging (3.2.5)
//!
//! From the outputs to the inputs, the copies of one node phase are looked at together once
//! every reader of every copy has been visited. They are ordered by max load, largest first. Each
//! copy is absorbed by the first earlier host that can drive the readers of both: the load of
//! the union stays below the host's max load, and the host's arrival at that load, from the
//! arrivals the timer gave at the start of the pass, is no later than the earliest required
//! time of the union's reader pins (and outputs). A copy that no host takes becomes a host.
//! An absorbed copy goes, and its fanins lose a reader pin. If the order of visits cannot bring
//! every copy of a node phase to the same moment (a reader of one copy that sits above another
//! copy through a chain of the other phase), the copies are left alone.
//!
//! The host search is first fit by capacity through a max tree over the remaining capacity of
//! the hosts: the leftmost host whose remaining capacity is above the load the copy adds, in
//! `O(log k)`; that one host is then tested for max load and timing, and a copy it cannot join
//! becomes a host (our reading: one candidate per copy, so a group of `k` copies costs
//! `O(k log k)`). The test is exact; the capacity filter assumes a wire model that does not
//! decrease with the pins. The gate that holds the outputs is copy 0 of its node phase in
//! [`Net::gates`], so after a merge the host that took them is copy 0.
//!
//! # The copy limit
//!
//! A copy number has 16 bits. A gate that has reached 65536 copies stops duplicating: the
//! reader pins that no further copy can take stay on the last copy, and the note `SYN0439` is
//! given. [`Report::total_copies`] counts the copies of the network and `SYN0441` says so.
//!
//! # Down-sizing after merging (3.2.4)
//!
//! One more pass from the outputs with the real arrivals (a fresh timer run) and the real
//! required times: a gate takes the member of smallest Liberty area, below its own, whose
//! arrival `max(fanin arrival) + d(load)` is within its required time and whose input
//! capacitance is not above the current one. The arrivals are the ones of the start of the
//! pass. An arrival can rise later in the pass, when a fanin (visited after the gate) is
//! down-sized; that is safe because the fanin takes its smaller member only if its own arrival
//! meets its required time, which already holds the delay of every reader as it is then.
//!
//! # Order, cost, memory, parallelism
//!
//! Every pass is ordered by nature: a gate's choice reads the final state of its readers. So
//! it is serial, per module cover, as the backward phase of `gain.rs` is. Modules run in
//! parallel as for the other covers (#1296 is the question of a parallel form for one big
//! cover). The output is deterministic: gates and readers in creation order, ties by index,
//! no hash order.
//!
//! Cost: one pass costs the gates plus the reader pins (a reader count per gate and a heap
//! of the ready gates), plus for a gate that is duplicated a sort of its reader pins, plus for
//! each gate the members of its class. A merge group of `k` copies costs `O(k log k)`: a tree search and one
//! constant-time test per copy (running sums per host) and the moves of the pins it merges. No pass
//! walks the network per gate and no timer run is made per gate; the timer runs once at the
//! start of each of the three passes and once at the end. A removed reader stays in the reader
//! lists of its fanins until the end of the pass (it is skipped by its dead flag), so no list is
//! searched for it. The number of copies of a gate is at most its reader pins (every copy has
//! one), so a pass costs in proportion to the network it makes. Memory: the gates, their
//! fanin and reader lists, and four vectors per gate for the pass.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use sc_api::diag::Diagnostic;
use sc_bit::Lit;
use sc_core::id::LibCellId;

use super::cover::{Cover, Gate};
use super::gain::{InstRef, Problem, Selection, le};
use crate::codes::{SYN0439, SYN0440, SYN0441};
use crate::matchlib::gain::{GainClass, GainLib};

/// The index of a gate of a [`Net`]. Gates are made in topological order, copies after the
/// gate they copy.
pub type GateId = u32;

/// The wire capacitance in fF of a net with this many reader pins.
pub type Wire<'a> = &'a dyn Fn(usize) -> f64;

/// The wire model of the selection: `C_2pin` for each reader pin.
pub fn per_pin(c2pin_ff: f64) -> impl Fn(usize) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "a pin count is far below 2^53")]
    move |n| n as f64 * c2pin_ff
}

/// A node phase: the dense node index and the phase, as in `gain.rs`.
pub type Key = (u32, u8);

/// Why the network or a pass was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum TimeError {
    /// The network is malformed (`SYN0440`).
    Malformed(String),
}

impl TimeError {
    /// The diagnostic of the error.
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        match self {
            TimeError::Malformed(m) => Diagnostic::new(
                SYN0440,
                format!("the mapped network of the gain mapper is malformed: {m}"),
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Source { arrival: f64, max_load: f64 },
    Cell { class: u32, member: u32 },
}

#[derive(Clone, Debug)]
struct NGate {
    kind: Kind,
    key: Key,
    fanin: Vec<GateId>,
    /// The reader pins: (reader, pin). May hold a removed reader until the pass ends.
    readers: Vec<(GateId, u32)>,
    /// The outputs that read this gate.
    outs: Vec<u32>,
    alive: bool,
    /// The topological position of the gate this one is or copies.
    base: u32,
    /// The arrival of the solution under the class delays, `D(s)`.
    model: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct NetOut {
    gate: GateId,
    load_ff: f64,
    required_ps: f64,
}

/// What the timer computed, indexed by gate (a removed gate has zeros).
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    /// The load of each gate in fF.
    pub load: Vec<f64>,
    /// The arrival in ps.
    pub arrival: Vec<f64>,
    /// The required time in ps; infinite for a gate that no output depends on.
    pub required: Vec<f64>,
    /// The smallest slack over the outputs; infinite without outputs.
    pub worst_slack_ps: f64,
}

impl Timing {
    /// The slack of a gate in ps.
    #[must_use]
    pub fn slack(&self, g: GateId) -> f64 {
        self.required[g as usize] - self.arrival[g as usize]
    }
}

/// What a run of [`Net::finish`] did.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// The copies made by duplication.
    pub copies: u32,
    /// Gates whose member changed under the partial slack of the duplication pass.
    pub sized: u32,
    /// The copies absorbed by merging.
    pub merged: u32,
    /// Gates down-sized with the real slack after merging.
    pub downsized: u32,
    /// The timer on the final network.
    pub timing: Timing,
    /// The copies in the final network: its gates beyond one per node phase.
    pub total_copies: u32,
    /// The notes: `SYN0439` for each gate that reached the copy limit, and `SYN0441` with the
    /// number of copies when there are any.
    pub notes: Vec<Diagnostic>,
}

/// The mapped network: sources and cells, with copies.
pub struct Net<'a> {
    lib: &'a GainLib,
    area: &'a (dyn Fn(LibCellId) -> f64 + 'a),
    wire: Wire<'a>,
    gates: Vec<NGate>,
    outs: Vec<NetOut>,
    /// The live gates of each node phase.
    copies: BTreeMap<Key, u32>,
    notes: Vec<Diagnostic>,
    /// Steps of the merge host search (tree nodes visited and host tests), for the cost bound.
    merge_steps: u64,
}

/// The most copies of one node phase: copy numbers are 16 bits.
const MAX_COPIES: u32 = 1 << 16;

/// A max tree over the remaining capacity of the hosts of a merge group: the leftmost host
/// whose remaining capacity is above a need, in `O(log k)`.
struct MaxTree {
    size: usize,
    t: Vec<f64>,
}

impl MaxTree {
    fn new(n: usize) -> MaxTree {
        let size = n.next_power_of_two().max(1);
        MaxTree {
            size,
            t: vec![f64::NEG_INFINITY; 2 * size],
        }
    }

    fn set(&mut self, i: usize, v: f64) {
        let mut p = i + self.size;
        self.t[p] = v;
        while p > 1 {
            p /= 2;
            self.t[p] = self.t[2 * p].max(self.t[2 * p + 1]);
        }
    }

    fn first_above(&self, need: f64, steps: &mut u64) -> Option<usize> {
        if self.t[1] <= need {
            return None;
        }
        let mut p = 1;
        while p < self.size {
            *steps += 1;
            p = if self.t[2 * p] > need {
                2 * p
            } else {
                2 * p + 1
            };
        }
        Some(p - self.size)
    }
}

/// A copy that absorbs others in a merge group, with the running sums of its readers.
struct Host {
    id: usize,
    caps: f64,
    n: usize,
    ext: f64,
    req: f64,
    a_in: f64,
    max: f64,
}

/// The state of one reverse sweep.
struct Sweep {
    pending: Vec<u32>,
    ready: BinaryHeap<(u32, GateId)>,
    req: Vec<f64>,
    dfin: Vec<f64>,
}

impl<'a> Net<'a> {
    /// An empty network over the gain classes `lib`. `area` is the Liberty area of a cell and
    /// `wire` the wire capacitance of a net by its number of reader pins.
    #[must_use]
    pub fn new(
        lib: &'a GainLib,
        area: &'a (dyn Fn(LibCellId) -> f64 + 'a),
        wire: Wire<'a>,
    ) -> Net<'a> {
        Net {
            lib,
            area,
            wire,
            gates: Vec::new(),
            outs: Vec::new(),
            copies: BTreeMap::new(),
            notes: Vec::new(),
            merge_steps: 0,
        }
    }

    fn push(&mut self, g: NGate) -> Result<GateId, TimeError> {
        let id = u32::try_from(self.gates.len())
            .map_err(|_| TimeError::Malformed("more than 2^32 gates".into()))?;
        *self.copies.entry(g.key).or_insert(0) += 1;
        self.gates.push(g);
        Ok(id)
    }

    /// A source: a primary input or a register output phase, with the arrival and max load of
    /// its drive. Sources are never duplicated.
    ///
    /// # Errors
    /// [`TimeError::Malformed`] for a value that is not finite or a negative max load.
    pub fn add_source(
        &mut self,
        key: Key,
        arrival_ps: f64,
        max_load_ff: f64,
    ) -> Result<GateId, TimeError> {
        if !(arrival_ps.is_finite() && max_load_ff >= 0.0) || max_load_ff.is_nan() {
            return Err(TimeError::Malformed(format!(
                "source {key:?} has arrival {arrival_ps} and max load {max_load_ff}"
            )));
        }
        let base = u32::try_from(self.gates.len()).unwrap_or(u32::MAX);
        self.push(NGate {
            kind: Kind::Source {
                arrival: arrival_ps,
                max_load: max_load_ff,
            },
            key,
            fanin: Vec::new(),
            readers: Vec::new(),
            outs: Vec::new(),
            alive: true,
            base,
            model: arrival_ps,
        })
    }

    /// A cell: member `member` of class `class`, reading the gates `fanin` in pin order.
    ///
    /// # Errors
    /// [`TimeError::Malformed`] for a class or member that does not exist, a number of fanins
    /// other than the inputs of the class, or a fanin that is not an earlier gate.
    pub fn add_cell(
        &mut self,
        key: Key,
        class: u32,
        member: u32,
        fanin: &[GateId],
    ) -> Result<GateId, TimeError> {
        let id = u32::try_from(self.gates.len()).unwrap_or(u32::MAX);
        let c = self
            .lib
            .classes
            .get(class as usize)
            .filter(|c| (member as usize) < c.members.len())
            .ok_or_else(|| {
                TimeError::Malformed(format!("gate {id} names class {class} member {member}"))
            })?;
        if fanin.len() != usize::from(c.inputs) || fanin.iter().any(|&f| f >= id) {
            return Err(TimeError::Malformed(format!(
                "gate {id} has fanins {fanin:?} for a class of {} inputs",
                c.inputs
            )));
        }
        let model = fanin
            .iter()
            .map(|&f| self.gates[f as usize].model)
            .fold(0.0, f64::max)
            + c.delay_ps;
        let new = self.push(NGate {
            kind: Kind::Cell { class, member },
            key,
            fanin: fanin.to_vec(),
            readers: Vec::new(),
            outs: Vec::new(),
            alive: true,
            base: id,
            model,
        })?;
        for (pin, &f) in fanin.iter().enumerate() {
            let pin = u32::try_from(pin).unwrap_or(u32::MAX);
            self.gates[f as usize].readers.push((new, pin));
        }
        Ok(new)
    }

    /// An output that reads `gate` with a load and a required time.
    ///
    /// # Errors
    /// [`TimeError::Malformed`] for a gate that does not exist or values that are not finite.
    pub fn add_output(
        &mut self,
        gate: GateId,
        load_ff: f64,
        required_ps: f64,
    ) -> Result<(), TimeError> {
        if gate as usize >= self.gates.len()
            || !(load_ff.is_finite() && load_ff >= 0.0)
            || required_ps.is_nan()
        {
            return Err(TimeError::Malformed(format!(
                "output on gate {gate} with load {load_ff} and required time {required_ps}"
            )));
        }
        let o = u32::try_from(self.outs.len()).unwrap_or(u32::MAX);
        self.outs.push(NetOut {
            gate,
            load_ff,
            required_ps,
        });
        self.gates[gate as usize].outs.push(o);
        Ok(())
    }

    /// The network of a selection: its live instances in a topological order (ties by node,
    /// phase and copy), and its outputs with the required times the selection held them to.
    /// `wire` should give `n * C_2pin` to agree with the loads of the selection.
    ///
    /// # Errors
    /// [`TimeError::Malformed`] when the instances do not form an acyclic network.
    pub fn from_selection(
        p: &'a Problem<'a>,
        sel: &Selection,
        wire: Wire<'a>,
    ) -> Result<Net<'a>, TimeError> {
        let inst = sel.instances(p);
        let at = |r: &InstRef| inst.binary_search_by(|i| i.at.cmp(r)).ok();
        let mut indeg = vec![0u32; inst.len()];
        let mut users: Vec<Vec<usize>> = vec![Vec::new(); inst.len()];
        for (i, x) in inst.iter().enumerate() {
            for r in &x.inputs {
                let j = at(r).ok_or_else(|| {
                    TimeError::Malformed(format!("an input {r:?} is not an instance"))
                })?;
                users[j].push(i);
                indeg[i] += 1;
            }
        }
        let mut heap: BinaryHeap<Reverse<usize>> = (0..inst.len())
            .filter(|&i| indeg[i] == 0)
            .map(Reverse)
            .collect();
        let mut net = Net::new(p.lib, p.area, wire);
        let mut id_of = vec![u32::MAX; inst.len()];
        let mut done = 0usize;
        while let Some(Reverse(i)) = heap.pop() {
            let x = &inst[i];
            let key = (x.at.node, x.at.phase);
            id_of[i] = match x.class {
                None => net.add_source(key, x.arrival_ps, x.max_load_ff)?,
                Some(class) => {
                    let fanin: Vec<GateId> = x
                        .inputs
                        .iter()
                        .map(|r| at(r).map_or(u32::MAX, |j| id_of[j]))
                        .collect();
                    net.add_cell(key, class, x.member, &fanin)?
                }
            };
            done += 1;
            for &u in &users[i] {
                indeg[u] -= 1;
                if indeg[u] == 0 {
                    heap.push(Reverse(u));
                }
            }
        }
        if done != inst.len() {
            return Err(TimeError::Malformed("the instances have a loop".into()));
        }
        let refs = sel.output_refs();
        if refs.len() != p.outputs.len() {
            return Err(TimeError::Malformed("an output has no instance".to_owned()));
        }
        for ((o, r), req) in p.outputs.iter().zip(&refs).zip(sel.output_required()) {
            let j = at(r).ok_or_else(|| TimeError::Malformed(format!("an output reads {r:?}")))?;
            net.add_output(id_of[j], o.load_ff, *req)?;
        }
        Ok(net)
    }

    // ---- the cell model ------------------------------------------------------------------

    fn class_of(&self, g: usize) -> Option<(&'a GainClass, usize)> {
        match self.gates[g].kind {
            Kind::Cell { class, member } => {
                Some((&self.lib.classes[class as usize], member as usize))
            }
            Kind::Source { .. } => None,
        }
    }

    /// The input capacitance of the member of a cell gate, 0 for a source.
    fn cap(&self, g: usize) -> f64 {
        self.class_of(g).map_or(0.0, |(c, m)| c.c_in_ff[m])
    }

    /// The max load of the solution: `C_L` of the member, or the drive of a source.
    fn max_load(&self, g: usize) -> f64 {
        match self.gates[g].kind {
            Kind::Source { max_load, .. } => max_load,
            Kind::Cell { class, member } => {
                self.lib.classes[class as usize].c_l_ff[member as usize]
            }
        }
    }

    /// EQ1 for a member at a load: `e * (load / C_IN) + p`.
    fn delay_of(class: &GainClass, member: usize, load: f64) -> f64 {
        let m = &class.members[member];
        m.e * (load / m.c_in_ff) + m.p
    }

    fn delay_at(&self, g: usize, load: f64) -> f64 {
        self.class_of(g)
            .map_or(0.0, |(c, m)| Self::delay_of(c, m, load))
    }

    fn live_readers(&self, g: usize) -> impl Iterator<Item = (GateId, u32)> + '_ {
        self.gates[g]
            .readers
            .iter()
            .copied()
            .filter(|&(r, _)| self.gates[r as usize].alive)
    }

    fn ext_load(&self, g: usize) -> f64 {
        self.gates[g]
            .outs
            .iter()
            .map(|&o| self.outs[o as usize].load_ff)
            .sum()
    }

    fn load(&self, g: usize) -> f64 {
        let (mut sum, mut n) = (0.0, 0usize);
        for (r, _) in self.live_readers(g) {
            sum += self.cap(r as usize);
            n += 1;
        }
        sum + (self.wire)(n) + self.ext_load(g)
    }

    fn order(&self) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.gates.len())
            .filter(|&g| self.gates[g].alive)
            .collect();
        v.sort_by_key(|&g| (self.gates[g].base, g));
        v
    }

    // ---- reading the network -------------------------------------------------------------

    /// The live gates of a node phase, in creation order: the original first.
    #[must_use]
    pub fn gates_of(&self, key: Key) -> Vec<GateId> {
        (0..self.gates.len())
            .filter(|&g| self.gates[g].alive && self.gates[g].key == key)
            .map(|g| u32::try_from(g).unwrap_or(u32::MAX))
            .collect()
    }

    /// The member of the class a cell gate is, `None` for a source.
    #[must_use]
    pub fn member_of(&self, g: GateId) -> Option<u32> {
        match self.gates.get(g as usize)?.kind {
            Kind::Cell { member, .. } => Some(member),
            Kind::Source { .. } => None,
        }
    }

    /// The reader pins of a gate: (reader, pin), in creation order.
    #[must_use]
    pub fn readers_of(&self, g: GateId) -> Vec<(GateId, u32)> {
        self.live_readers(g as usize).collect()
    }

    /// The gate on each pin of a gate.
    #[must_use]
    pub fn fanin_of(&self, g: GateId) -> &[GateId] {
        &self.gates[g as usize].fanin
    }

    /// The load of a gate in fF.
    #[must_use]
    pub fn load_of(&self, g: GateId) -> f64 {
        self.load(g as usize)
    }

    /// The number of live gates.
    #[must_use]
    pub fn len(&self) -> usize {
        self.gates.iter().filter(|g| g.alive).count()
    }

    /// Whether there is no live gate.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The total Liberty area of the cells.
    #[must_use]
    pub fn area(&self) -> f64 {
        self.order()
            .into_iter()
            .filter_map(|g| self.class_of(g))
            .map(|(c, m)| (self.area)(c.members[m].cell))
            .sum()
    }

    // ---- the timer -----------------------------------------------------------------------

    /// The timer: loads, arrivals and required times of the live gates.
    #[must_use]
    pub fn time(&self) -> Timing {
        let n = self.gates.len();
        let order = self.order();
        let mut load = vec![0.0; n];
        let mut delay = vec![0.0; n];
        let mut arrival = vec![0.0; n];
        for &g in &order {
            load[g] = self.load(g);
            delay[g] = self.delay_at(g, load[g]);
            arrival[g] = match self.gates[g].kind {
                Kind::Source { arrival, .. } => arrival,
                Kind::Cell { .. } => {
                    self.gates[g]
                        .fanin
                        .iter()
                        .map(|&f| arrival[f as usize])
                        .fold(0.0, f64::max)
                        + delay[g]
                }
            };
        }
        let mut required = vec![f64::INFINITY; n];
        for &g in order.iter().rev() {
            let mut r = f64::INFINITY;
            for &o in &self.gates[g].outs {
                r = r.min(self.outs[o as usize].required_ps);
            }
            for (x, _) in self.live_readers(g) {
                r = r.min(required[x as usize] - delay[x as usize]);
            }
            required[g] = r;
        }
        let worst = self
            .outs
            .iter()
            .map(|o| o.required_ps - arrival[o.gate as usize])
            .fold(f64::INFINITY, f64::min);
        Timing {
            load,
            arrival,
            required,
            worst_slack_ps: worst,
        }
    }

    // ---- the reverse sweep ---------------------------------------------------------------

    fn sweep(&self) -> Sweep {
        let n = self.gates.len();
        let mut s = Sweep {
            pending: vec![0; n],
            ready: BinaryHeap::new(),
            req: vec![f64::INFINITY; n],
            dfin: vec![0.0; n],
        };
        for g in 0..n {
            if self.gates[g].alive {
                s.pending[g] = u32::try_from(self.live_readers(g).count()).unwrap_or(u32::MAX);
                if s.pending[g] == 0 {
                    s.ready
                        .push((self.gates[g].base, u32::try_from(g).unwrap_or(0)));
                }
            }
        }
        s
    }

    /// The real required time of `g` from its outputs and its readers, which are final.
    fn req_of(&self, st: &Sweep, g: usize) -> f64 {
        let mut r = f64::INFINITY;
        for &o in &self.gates[g].outs {
            r = r.min(self.outs[o as usize].required_ps);
        }
        for (x, _) in self.live_readers(g) {
            r = r.min(st.req[x as usize] - st.dfin[x as usize]);
        }
        r
    }

    /// The gate has its member and its readers for good: its delay is fixed, and its fanins
    /// are one reader pin closer to being visited.
    fn finish_gate(&self, st: &mut Sweep, g: usize) {
        st.dfin[g] = self.delay_at(g, self.load(g));
        self.release(st, g);
    }

    fn release(&self, st: &mut Sweep, g: usize) {
        for &f in &self.gates[g].fanin {
            let f = f as usize;
            st.pending[f] = st.pending[f].saturating_sub(1);
            if st.pending[f] == 0 && self.gates[f].alive {
                st.ready
                    .push((self.gates[f].base, u32::try_from(f).unwrap_or(0)));
            }
        }
    }

    fn grow(&self, st: &mut Sweep) {
        let n = self.gates.len();
        st.pending.resize(n, 0);
        st.req.resize(n, f64::INFINITY);
        st.dfin.resize(n, 0.0);
    }

    fn compact(&mut self) {
        let alive: Vec<bool> = self.gates.iter().map(|g| g.alive).collect();
        for g in &mut self.gates {
            if g.alive {
                g.readers.retain(|&(r, _)| alive[r as usize]);
            } else {
                g.readers.clear();
                g.fanin.clear();
            }
        }
    }

    // ---- duplication (3.2.2) with sizing under partial slack (3.2.4) ----------------------

    /// The reader pins of `g` split over copies (see the module documentation, point 4).
    /// Returns the copies, `g` first.
    fn split(&mut self, st: &mut Sweep, g: usize) -> Vec<usize> {
        let max = self.max_load(g);
        let mut pins: Vec<(f64, GateId, u32)> = self
            .live_readers(g)
            .map(|(r, pin)| (st.req[r as usize] - st.dfin[r as usize], r, pin))
            .collect();
        pins.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let mut groups: Vec<Vec<(GateId, u32)>> = vec![Vec::new()];
        let (mut sum, mut n, mut ext) = (0.0, 0usize, self.ext_load(g));
        for &(_, r, pin) in &pins {
            let cap = self.cap(r as usize);
            let fits = sum + cap + (self.wire)(n + 1) + ext < max;
            let empty = n == 0 && ext == 0.0;
            if !(fits || empty) {
                groups.push(Vec::new());
                (sum, n, ext) = (0.0, 0, 0.0);
            }
            sum += cap;
            n += 1;
            if let Some(v) = groups.last_mut() {
                v.push((r, pin));
            }
        }
        if groups.len() == 1 {
            return vec![g];
        }
        let key = self.gates[g].key;
        // At the copy limit the gate stops duplicating: the pins of the groups that no copy
        // can take stay on the last copy that may be made.
        let room = (MAX_COPIES as usize)
            .saturating_sub(self.copies.get(&key).copied().unwrap_or(1) as usize);
        if groups.len() - 1 > room {
            let rest: Vec<(GateId, u32)> = groups.drain(room + 1..).flatten().collect();
            groups[room].extend(rest);
            self.notes.push(
                Diagnostic::new(
                    SYN0439,
                    format!(
                        "node {} phase {} reached {MAX_COPIES} copies and is not duplicated further",
                        key.0, key.1
                    ),
                )
                .with_payload(serde_json::json!({ "node": key.0, "phase": key.1 })),
            );
            if room == 0 {
                return vec![g];
            }
        }
        let mut out = vec![g];
        let first = groups.remove(0);
        for group in groups {
            let id = self.gates.len();
            let src = &self.gates[g];
            let copy = NGate {
                kind: src.kind,
                key,
                fanin: src.fanin.clone(),
                readers: group.clone(),
                outs: Vec::new(),
                alive: true,
                base: src.base,
                model: src.model,
            };
            let Ok(id32) = self.push(copy) else { break };
            debug_assert_eq!(id32 as usize, id);
            self.grow(st);
            for &(r, pin) in &group {
                self.gates[r as usize].fanin[pin as usize] = id32;
            }
            let fanin = self.gates[id].fanin.clone();
            for (pin, f) in fanin.into_iter().enumerate() {
                let pin = u32::try_from(pin).unwrap_or(u32::MAX);
                self.gates[f as usize].readers.push((id32, pin));
                st.pending[f as usize] += 1;
            }
            out.push(id);
        }
        self.gates[g].readers = first;
        out
    }

    /// The smallest member whose delay at the load, less the class delay, is within the partial
    /// slack of the gate; `true` when the member changed.
    fn size_partial(&mut self, g: usize, req: f64) -> bool {
        let Some((class, cur)) = self.class_of(g) else {
            return false;
        };
        let load = self.load(g);
        let s = req - self.gates[g].model;
        let mut best: Option<(f64, bool, usize)> = None;
        for m in 0..class.members.len() {
            let delta = Self::delay_of(class, m, load) - class.delay_ps;
            if le(delta, s) {
                let key = ((self.area)(class.members[m].cell), m != cur, m);
                let better = best.is_none_or(|b| {
                    key.0
                        .total_cmp(&b.0)
                        .then(key.1.cmp(&b.1))
                        .then(key.2.cmp(&b.2))
                        .is_lt()
                });
                if better {
                    best = Some(key);
                }
            }
        }
        match best {
            Some((_, _, m)) if m != cur => {
                if let Kind::Cell { member, .. } = &mut self.gates[g].kind {
                    *member = u32::try_from(m).unwrap_or(*member);
                }
                true
            }
            _ => false,
        }
    }

    /// Duplication with sizing under partial slack (3.2.2, 3.2.4). Returns the copies made and
    /// the gates whose member changed.
    ///
    pub fn duplicate_pass(&mut self) -> (u32, u32) {
        let timing = self.time();
        let mut st = self.sweep();
        let (mut copies, mut sized) = (0u32, 0u32);
        while let Some((_, g)) = st.ready.pop() {
            let g = g as usize;
            if self.class_of(g).is_none() {
                self.finish_gate(&mut st, g);
                continue;
            }
            let req = self.req_of(&st, g);
            st.req[g] = req;
            let load = self.load(g);
            let mut list = vec![g];
            if self.max_load(g) <= load {
                // Sizing is interleaved with duplication (Hu 3.2.2): the violation is
                // tolerated when some member of the class, which `size_partial` then picks,
                // meets the partial slack at this load.
                let partial = req - self.gates[g].model;
                let tolerated = self.class_of(g).is_some_and(|(class, _)| {
                    (0..class.members.len())
                        .any(|m| le(Self::delay_of(class, m, load) - class.delay_ps, partial))
                });
                let critical = le(req, timing.arrival[g]);
                if !tolerated && critical {
                    list = self.split(&mut st, g);
                    copies += u32::try_from(list.len() - 1).unwrap_or(u32::MAX);
                }
            }
            let split = list.len() > 1;
            for c in list {
                // The readers of the original changed when it was split.
                let r = if c == g && !split {
                    req
                } else {
                    self.req_of(&st, c)
                };
                st.req[c] = r;
                if self.size_partial(c, r) {
                    sized += 1;
                }
                self.finish_gate(&mut st, c);
            }
        }
        self.compact();
        (copies, sized)
    }

    // ---- merging (3.2.5) -----------------------------------------------------------------

    /// Merging (3.2.5): returns the copies absorbed.
    pub fn merge_pass(&mut self) -> u32 {
        let timing = self.time();
        let mut st = self.sweep();
        let mut held: BTreeMap<Key, Vec<usize>> = BTreeMap::new();
        let mut merged = 0u32;
        loop {
            let Some((_, g)) = st.ready.pop() else {
                // Copies whose readers do not all come before them: left alone.
                let rest = std::mem::take(&mut held);
                if rest.is_empty() {
                    break;
                }
                for g in rest.into_values().flatten() {
                    st.req[g] = self.req_of(&st, g);
                    self.finish_gate(&mut st, g);
                }
                continue;
            };
            let g = g as usize;
            let key = self.gates[g].key;
            if self.class_of(g).is_none() || self.copies.get(&key).copied().unwrap_or(1) < 2 {
                st.req[g] = self.req_of(&st, g);
                self.finish_gate(&mut st, g);
                continue;
            }
            let v = held.entry(key).or_default();
            v.push(g);
            if v.len() == self.copies.get(&key).copied().unwrap_or(0) as usize {
                let members = held.remove(&key).unwrap_or_default();
                merged += self.merge_group(&mut st, members, &timing);
            }
        }
        self.compact();
        merged
    }

    fn merge_group(&mut self, st: &mut Sweep, mut members: Vec<usize>, timing: &Timing) -> u32 {
        members.sort_by(|&a, &b| {
            self.max_load(b)
                .total_cmp(&self.max_load(a))
                .then(a.cmp(&b))
        });
        let sums = |net: &Net<'_>, st: &Sweep, g: usize| {
            let (mut caps, mut n) = (0.0, 0usize);
            for (r, _) in net.live_readers(g) {
                caps += net.cap(r as usize);
                n += 1;
            }
            (caps, n, net.ext_load(g), net.req_of(st, g))
        };
        let mut hosts: Vec<Host> = Vec::new();
        let mut tree = MaxTree::new(members.len());
        let mut absorbed: Vec<(usize, usize)> = Vec::new();
        for &y in &members {
            let (caps, n, ext, req) = sums(self, st, y);
            // First fit by capacity: the leftmost host whose remaining capacity is above the
            // load this copy adds (a wire model that does not decrease with the pins makes
            // that necessary). That one host is then tested exactly; a copy it cannot join
            // becomes a host.
            let cand = tree.first_above(caps + ext, &mut self.merge_steps);
            let mut taken = false;
            if let Some(i) = cand {
                self.merge_steps += 1;
                let h = &mut hosts[i];
                let (hc, hn, he) = (h.caps + caps, h.n + n, h.ext + ext);
                let load = hc + (self.wire)(hn) + he;
                let req = h.req.min(req);
                if load < h.max && le(h.a_in + self.delay_at(h.id, load), req) {
                    (h.caps, h.n, h.ext, h.req) = (hc, hn, he, req);
                    tree.set(i, h.max - load);
                    absorbed.push((h.id, y));
                    taken = true;
                }
            }
            if !taken {
                let a_in = self.gates[y]
                    .fanin
                    .iter()
                    .map(|&f| timing.arrival[f as usize])
                    .fold(0.0, f64::max);
                let max = self.max_load(y);
                tree.set(hosts.len(), max - (caps + (self.wire)(n) + ext));
                hosts.push(Host {
                    id: y,
                    caps,
                    n,
                    ext,
                    req,
                    a_in,
                    max,
                });
            }
        }
        let key = self.gates[members[0]].key;
        for &(h, y) in &absorbed {
            let readers = std::mem::take(&mut self.gates[y].readers);
            let host = u32::try_from(h).unwrap_or(u32::MAX);
            for (r, pin) in readers {
                self.gates[r as usize].fanin[pin as usize] = host;
                self.gates[h].readers.push((r, pin));
            }
            let outs = std::mem::take(&mut self.gates[y].outs);
            for &o in &outs {
                self.outs[o as usize].gate = host;
            }
            self.gates[h].outs.extend(outs);
            self.gates[y].alive = false;
            if let Some(c) = self.copies.get_mut(&key) {
                *c -= 1;
            }
            self.release(st, y);
        }
        for h in hosts {
            st.req[h.id] = self.req_of(st, h.id);
            self.finish_gate(st, h.id);
        }
        u32::try_from(absorbed.len()).unwrap_or(u32::MAX)
    }

    // ---- sizing under real slack (3.2.4, after merging) ----------------------------------

    /// Down-sizing under the real slack (3.2.4, after merging). Returns the gates changed.
    pub fn downsize_pass(&mut self) -> u32 {
        let timing = self.time();
        let mut st = self.sweep();
        let mut changed = 0u32;
        while let Some((_, g)) = st.ready.pop() {
            let g = g as usize;
            let req = self.req_of(&st, g);
            st.req[g] = req;
            if let Some((class, cur)) = self.class_of(g) {
                let load = self.load(g);
                let a_in = self.gates[g]
                    .fanin
                    .iter()
                    .map(|&f| timing.arrival[f as usize])
                    .fold(0.0, f64::max);
                let cur_area = (self.area)(class.members[cur].cell);
                let mut best: Option<(f64, usize)> = None;
                for m in 0..class.members.len() {
                    let a = (self.area)(class.members[m].cell);
                    if m != cur
                        && a < cur_area
                        && class.c_in_ff[m] <= class.c_in_ff[cur]
                        && le(a_in + Self::delay_of(class, m, load), req)
                        && best.is_none_or(|b| a.total_cmp(&b.0).then(m.cmp(&b.1)).is_lt())
                    {
                        best = Some((a, m));
                    }
                }
                if let Some((_, m)) = best {
                    if let Kind::Cell { member, .. } = &mut self.gates[g].kind {
                        *member = u32::try_from(m).unwrap_or(*member);
                    }
                    changed += 1;
                }
            }
            self.finish_gate(&mut st, g);
        }
        changed
    }

    /// The three passes in Hu's order: duplication with sizing, merging, down-sizing.
    ///
    pub fn finish(&mut self) -> Report {
        let (copies, sized) = self.duplicate_pass();
        let merged = self.merge_pass();
        let downsized = self.downsize_pass();
        let total_copies = u32::try_from(self.len() - self.copies.len()).unwrap_or(u32::MAX);
        let mut notes = std::mem::take(&mut self.notes);
        if total_copies > 0 {
            notes.push(
                Diagnostic::new(
                    SYN0441,
                    format!(
                        "the gain mapper made {total_copies} gate copies ({copies} by duplication, {merged} taken back by merging)"
                    ),
                )
                .with_payload(serde_json::json!({
                    "copies": total_copies, "duplicated": copies, "merged": merged
                })),
            );
        }
        Report {
            copies,
            sized,
            merged,
            downsized,
            timing: self.time(),
            total_copies,
            notes,
        }
    }

    /// The steps of the merge host searches so far (tree nodes visited and exact host tests):
    /// at most about `log k + 1` per copy of a group of `k`.
    #[must_use]
    pub fn merge_work(&self) -> u64 {
        self.merge_steps
    }

    // ---- the cover -----------------------------------------------------------------------

    /// The cells as gates of the cover data model, ascending by (root, copy). `node_lit` gives
    /// the literal of each dense node; phase 1 is its complement. Copies of a node phase are
    /// numbered from 0 in creation order, so the numbering has no gap; a source is no gate and
    /// is read as copy 0.
    ///
    /// The gate that holds the outputs of a node phase is copy 0 (the writer ties ports,
    /// registers and the caller's wires to copy 0), whichever copy of the selection or of the
    /// duplication it was.
    ///
    /// # Errors
    /// [`TimeError::Malformed`] (`SYN0440`) when the outputs of a node phase are on more than
    /// one gate: a port can read only copy 0.
    pub fn gates(&self, node_lit: &[Lit]) -> Result<Vec<Gate>, TimeError> {
        let lit = |k: Key| {
            let l = node_lit[k.0 as usize];
            if k.1 == 1 { l.not() } else { l }
        };
        let mut rank = vec![0u16; self.gates.len()];
        let mut holder: BTreeMap<Key, usize> = BTreeMap::new();
        for (g, x) in self.gates.iter().enumerate() {
            if x.alive && !x.outs.is_empty() && holder.insert(x.key, g).is_some() {
                return Err(TimeError::Malformed(format!(
                    "node {} phase {} has outputs on more than one copy",
                    x.key.0, x.key.1
                )));
            }
        }
        // Copy 0 is the holder of the outputs, else the first; the others follow in creation
        // order.
        // A source is copy 0 of its node phase: the gates on it (a buffer tree) are copies 1 up.
        let source_keys: std::collections::BTreeSet<Key> = self
            .gates
            .iter()
            .filter(|x| x.alive && matches!(x.kind, Kind::Source { .. }))
            .map(|x| x.key)
            .collect();
        let mut next: BTreeMap<Key, u16> = BTreeMap::new();
        for (g, x) in self.gates.iter().enumerate() {
            if !x.alive {
                continue;
            }
            if holder.get(&x.key) == Some(&g) || matches!(x.kind, Kind::Source { .. }) {
                rank[g] = 0;
            } else {
                let n = next.entry(x.key).or_insert_with(|| {
                    u16::from(holder.contains_key(&x.key) || source_keys.contains(&x.key))
                });
                rank[g] = *n;
                *n = n.saturating_add(1);
            }
        }
        let mut out = Vec::new();
        for g in 0..self.gates.len() {
            let x = &self.gates[g];
            let Some((class, m)) = self.class_of(g).filter(|_| x.alive) else {
                continue;
            };
            let mut gate = Gate::single(
                lit(x.key),
                class.members[m].cell,
                x.fanin
                    .iter()
                    .map(|&f| lit(self.gates[f as usize].key))
                    .collect(),
            );
            gate.copy = rank[g];
            let copies: Vec<u16> = x
                .fanin
                .iter()
                .map(|&f| match self.gates[f as usize].kind {
                    Kind::Source { .. } => 0,
                    Kind::Cell { .. } => rank[f as usize],
                })
                .collect();
            if copies.iter().any(|&c| c != 0) {
                gate.input_copies = copies;
            }
            out.push(gate);
        }
        out.sort_by_key(|g| (g.root, g.copy));
        Ok(out)
    }

    /// The cover of the network: the gates of [`Net::gates`], the wires the caller found, and
    /// the Liberty area of the cells.
    ///
    /// # Errors
    /// As [`Net::gates`].
    pub fn cover(&self, node_lit: &[Lit], wires: Vec<(Lit, Lit)>) -> Result<Cover, TimeError> {
        Ok(Cover {
            gates: self.gates(node_lit)?,
            wires,
            area: self.area(),
            objective_passes: Vec::new(),
            timing: None,
        })
    }
}
