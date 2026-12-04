//! A job AIG and a network as plain arrays, with no `Xag` between them.
//!
//! The job of the stage `logic_opt` is an AIGER model. [`abc_read_order`] gives it the node order
//! of ABC after `read_aiger; strash` (what `from_aig(aig).to_aig()` gives, see `net.rs`) and
//! [`aig_of`] writes any [`Storage`] as the model that `from_inc(&inc).to_aig()` gives: the gates
//! in the order of a walk from the outputs, hashed on creation, the operands in the order
//! `Xag::to_aig` writes them. Both make the model on the arrays of the AIGER writer: gates are
//! numbered as their literal (`n + 1 + k` for gate `k`), so a literal of the network is a literal
//! of the model.
//!
//! The two are one builder (`Builder`): `Abc_AigAnd` folds (`x & 0`, `x & 1`, `x & x`,
//! `x & !x`), then looks the sorted operands up in the table, else makes the gate. Memory: the
//! table and the gates of the model, in proportion to it; a lookup table that is only looked up,
//! never walked, so no order depends on it.

use std::collections::BTreeMap;

use sc_aiger::{Aig, AigAnd};

use crate::bitnet::{BitNet, OpenReport};
use crate::net::{Kind, NetError};
use crate::network::LocalLit;
use crate::prelude::*;
use crate::storage::{Faults, Storage};

/// What goes wrong in [`abc_read_order_with`], for the tests.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadFaults {
    /// `x & !x` is not folded to the constant 0: the gate is made.
    pub no_fold_complement: bool,
    /// Equal gates are not merged: a model with duplicate gates, which a session refuses to
    /// call strashed.
    pub no_rehash: bool,
}

/// The one error of a model that cannot be numbered: a literal does not fit in 32 bits.
fn too_big() -> NetError {
    NetError("the model has too many inputs or gates to number".to_owned())
}

/// `n` inputs as a count of the model: every input literal `2 * (1 + i)` fits in 32 bits. The one
/// up-front check of the inputs, made before a model is read or written.
fn check_inputs(n: usize) -> Result<u32, NetError> {
    u32::try_from(n)
        .ok()
        .filter(|n| n.checked_add(1).and_then(|m| m.checked_mul(2)).is_some())
        .ok_or_else(too_big)
}

/// AND gates made as `Abc_AigAnd` makes them, in the arrays of an AIGER model.
struct Builder {
    n: u32,
    ands: Vec<AigAnd>,
    table: BTreeMap<(u32, u32), u32>,
    no_fold_complement: bool,
    no_rehash: bool,
    swap: bool,
    /// Set when the literal of a gate does not fit in `u32`: `finish` is an error.
    too_big: Option<NetError>,
}

impl Builder {
    /// A builder for `n` inputs that [`check_inputs`] took.
    fn new(n: u32) -> Builder {
        Builder {
            n,
            ands: Vec::new(),
            table: BTreeMap::new(),
            no_fold_complement: false,
            no_rehash: false,
            swap: false,
            too_big: None,
        }
    }

    /// Room for `gates` gates: the gate array is made once, not grown by doubling (the lookup
    /// table is a `BTreeMap`, which grows by node and has no slack to reserve).
    fn reserve(&mut self, gates: usize) {
        self.ands.reserve_exact(gates);
    }

    /// `a & b` as a literal.
    fn and(&mut self, a: u32, b: u32) -> u32 {
        if a == 0 || b == 0 || (a == b ^ 1 && !self.no_fold_complement) {
            return 0;
        }
        if a == 1 || a == b {
            return b;
        }
        if b == 1 {
            return a;
        }
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if !self.no_rehash
            && let Some(&l) = self.table.get(&(lo, hi))
        {
            return l;
        }
        let Some(lhs) = u32::try_from(self.ands.len())
            .ok()
            .and_then(|k| self.n.checked_add(1)?.checked_add(k)?.checked_mul(2))
        else {
            self.too_big = Some(too_big());
            return 0;
        };
        // the pair of `Xag::to_aig`: the larger literal first
        let (rhs0, rhs1) = if self.swap { (lo, hi) } else { (hi, lo) };
        self.ands.push(AigAnd { lhs, rhs0, rhs1 });
        self.table.insert((lo, hi), lhs);
        lhs
    }

    fn finish(mut self, outputs: Vec<u32>) -> Result<Aig, NetError> {
        if let Some(e) = self.too_big.take() {
            return Err(e);
        }
        // every gate got a literal, so `n + gates` fits
        let max_var = self.n + u32::try_from(self.ands.len()).map_err(|_| too_big())?;
        self.ands.shrink_to_fit();
        Ok(Aig {
            max_var,
            inputs: (1..=self.n).map(|i| 2 * i).collect(),
            outputs,
            ands: self.ands,
            ..Aig::default()
        })
    }
}

/// The node order of ABC for a model whose gates are in order: `from_aig(aig)` and then
/// `to_aig`, on plain arrays. The gates are read in order of their literal and hashed (a copy
/// takes the id of the first), then the model is made again by a depth-first walk from the
/// outputs that takes the lower fanin first (`Abc_NtkRestrash`, `Abc_NtkDfs`).
///
/// The model must be in literal order, as the engine gets a job (`cache::Form::to_aig` of the
/// canonical form of `export_job`, binary order, `Aig::is_binary_order`): every gate reads inputs
/// and gates of a lower literal. `from_aig` has a second reader for a model out of order; this one has none and
/// refuses such a model, so a job that is not in order is `SYN0223` and never a silent change of
/// the node order. `tests/it/plain.rs` pins both sides.
///
/// # Errors
/// A latch or a property (the network is combinational), a gate that reads a variable defined
/// later or not at all, or a model with too many gates to number.
pub fn abc_read_order(aig: &Aig) -> Result<Aig, NetError> {
    abc_read_order_with(aig, ReadFaults::default())
}

/// [`abc_read_order`] with the faults of the tests.
///
/// # Errors
/// As [`abc_read_order`].
pub fn abc_read_order_with(aig: &Aig, faults: ReadFaults) -> Result<Aig, NetError> {
    if !aig.latches.is_empty()
        || !aig.bad.is_empty()
        || !aig.constraints.is_empty()
        || !aig.justice.is_empty()
        || !aig.fairness.is_empty()
    {
        return Err(NetError(
            "the file has latches or properties; the network is combinational".to_owned(),
        ));
    }
    let n = check_inputs(aig.inputs.len())?;
    let order = || NetError("a gate reads a variable that is defined later or not at all".into());
    // the variable of the model to the literal of the first network
    let mut var: BTreeMap<u32, u32> = BTreeMap::new();
    for (i, &l) in (0..n).zip(&aig.inputs) {
        var.insert(l >> 1, 2 * (1 + i));
    }
    let lit = |var: &BTreeMap<u32, u32>, l: u32| -> Option<u32> {
        if l >> 1 == 0 {
            return Some(l);
        }
        var.get(&(l >> 1)).map(|b| b ^ (l & 1))
    };
    let mut first = Builder::new(n);
    first.reserve(aig.ands.len());
    first.no_fold_complement = faults.no_fold_complement;
    first.no_rehash = faults.no_rehash;
    let mut ands: Vec<&AigAnd> = aig.ands.iter().collect();
    ands.sort_by_key(|g| g.lhs);
    for g in ands {
        let (a, b) = (
            lit(&var, g.rhs0).ok_or_else(order)?,
            lit(&var, g.rhs1).ok_or_else(order)?,
        );
        let r = first.and(a, b);
        var.insert(g.lhs >> 1, r);
    }
    // the second network: a walk from the outputs, the lower operand first
    let mut second = Builder::new(n);
    second.reserve(aig.ands.len());
    second.no_fold_complement = faults.no_fold_complement;
    second.no_rehash = faults.no_rehash;
    let mut done: Vec<Option<u32>> = vec![None; (1 + n) as usize + first.ands.len()];
    done[0] = Some(0);
    for i in 0..n {
        done[(1 + i) as usize] = Some(2 * (1 + i));
    }
    let gate_of = |v: u32| -> Option<&AigAnd> {
        let k = v.checked_sub(1 + n)?;
        first.ands.get(k as usize)
    };
    let mut outputs = Vec::with_capacity(aig.outputs.len());
    for &o in &aig.outputs {
        let root = lit(&var, o).ok_or_else(order)?;
        let mut stack = vec![(root >> 1, false)];
        while let Some((v, expanded)) = stack.pop() {
            if done[v as usize].is_some() {
                continue;
            }
            let g = *gate_of(v).ok_or_else(order)?;
            // `rhs1` is the lower literal, which the network stores first
            if expanded {
                let f = |l: u32| done[(l >> 1) as usize].map(|d| d ^ (l & 1));
                let (lo, hi) = (f(g.rhs1).ok_or_else(order)?, f(g.rhs0).ok_or_else(order)?);
                done[v as usize] = Some(second.and(lo, hi));
            } else {
                stack.push((v, true));
                stack.push((g.rhs0 >> 1, false));
                stack.push((g.rhs1 >> 1, false));
            }
        }
        let d = done[(root >> 1) as usize].ok_or_else(order)?;
        outputs.push(d ^ (root & 1));
    }
    second.finish(outputs)
}

/// The model of a network: the gates in the order of a walk from the outputs (`Abc_NtkDfs`),
/// made again through the hashing builder, the operands as `Xag::to_aig` writes them. This is
/// `from_inc(&inc).to_aig()` on an [`IncAig`](crate::inc::IncAig), and the same on the session
/// of a module. An XOR row (a job has none; the passes of a script make none) is written as the
/// three ANDs of `Xag::to_aig`, hashed.
///
/// # Errors
/// A network with so many gates that a literal of the model does not fit in 32 bits.
pub fn aig_of<S: Storage>(s: &S) -> Result<Aig, NetError> {
    let n = check_inputs(s.num_inputs() as usize)?;
    let mut b = Builder::new(n);
    b.reserve(s.num_ands() as usize);
    let faults = s.aux().faults;
    b.no_rehash = faults.aig_of_no_rehash;
    b.swap = faults.aig_of_swaps_operands;
    let mut map: Vec<u32> = vec![0; s.num_ids() as usize];
    for i in 0..n {
        map[s.input_node(i) as usize] = 2 * (1 + i);
    }
    let at = |map: &[u32], l: LocalLit| map[l.node() as usize] ^ u32::from(l.is_compl());
    s.dfs_each(|id, f| {
        let kind = s.gate_of(id).map_or(Kind::And, |g| g.kind);
        let (x, y) = (at(&map, f[0]), at(&map, f[1]));
        map[id as usize] = match kind {
            Kind::And => b.and(x, y),
            Kind::Xor => {
                let p = b.and(x, y);
                let q = b.and(x ^ 1, y ^ 1);
                b.and(p ^ 1, q ^ 1)
            }
        };
    });
    let outputs = (0..s.num_outputs())
        .map(|k| at(&map, s.output(k)))
        .collect();
    b.finish(outputs)
}

/// Why [`open_job`] stopped: the step and its message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobOpenError {
    /// The step: `strash` (the order of the job), `module` or `open`.
    pub step: &'static str,
    /// What went wrong.
    pub message: String,
}

impl std::fmt::Display for JobOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.step, self.message)
    }
}

/// The scratch session of a job, owned: the model goes through [`abc_read_order_with`], is built
/// into a Bit IR of its own (one module of the size of the job) that the session owns and opened
/// ([`BitNet::open_scratch_with`], serial). The open must report nothing (the job is strashed, so
/// a duplicate, a tie or a kept gate is a bug); then the session has copied what it reads and
/// frees the rows of the IR (`BitBody::release_rows`: a job has no XOR row and no origin), so
/// the job is held once, by the session.
///
/// # Errors
/// A job `abc_read_order` refuses, a module that cannot be built, an open that is not clean.
pub fn open_job(
    job: &Aig,
    faults: Faults,
    read_faults: ReadFaults,
) -> Result<BitNet<Box<sc_bit::BitIr>>, JobOpenError> {
    let step = |step: &'static str, message: String| JobOpenError { step, message };
    let read = abc_read_order_with(job, read_faults).map_err(|e| step("strash", e.0))?;
    let mut ir = Box::new(sc_bit::BitIr::new());
    let (m, _) = sc_bit::aiger::aig_to_module(&read, &mut ir, "job")
        .map_err(|d| step("module", d.message))?;
    // the model of the job is not needed once the module has it
    drop(read);
    let (mut net, report) = BitNet::open_scratch_with(ir, m, &sc_bit::flat::Serial, faults)
        .map_err(|d| step("open", d.message))?;
    if report != OpenReport::default() {
        return Err(step("open", format!("the job is not strashed: {report:?}")));
    }
    net.release_rows();
    Ok(net)
}
