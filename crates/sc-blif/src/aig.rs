//! The conversion of a combinational model to an AIG.
//!
//! Each cover becomes a balanced OR of balanced ANDs (De Morgan), with constant folding and
//! structural hashing, so equal gates are one. The AIG is in binary order: the inputs are the
//! variables `1..=I` and each AND comes after its operands. The order of the nodes is found
//! without recursion, so a long chain of nodes cannot overflow the stack.

use std::collections::HashMap;

use craft_aiger::{Aig, AigAnd, SymKind, Symbol};
use craft_api::diag::Diagnostic;

use crate::codes::{BLF0007, BLF0011, BLF0012, BLF0013};
use crate::model::Model;

/// The literal of the constant false.
const FALSE: u32 = 0;
const TRUE: u32 = 1;

struct Builder {
    ands: Vec<AigAnd>,
    first_and_var: u32,
    hash: HashMap<(u32, u32), u32>,
}

impl Builder {
    fn and(&mut self, a: u32, b: u32) -> u32 {
        if a == FALSE || b == FALSE || a == b ^ 1 {
            return FALSE;
        }
        if a == TRUE || a == b {
            return b;
        }
        if b == TRUE {
            return a;
        }
        let key = if a < b { (a, b) } else { (b, a) };
        if let Some(&l) = self.hash.get(&key) {
            return l;
        }
        let var = self.first_and_var + u32::try_from(self.ands.len()).unwrap_or(u32::MAX);
        let lhs = var << 1;
        self.ands.push(AigAnd {
            lhs,
            rhs0: key.1,
            rhs1: key.0,
        });
        self.hash.insert(key, lhs);
        lhs
    }

    /// The AND of the literals as a balanced tree.
    fn and_all(&mut self, mut v: Vec<u32>) -> u32 {
        if v.is_empty() {
            return TRUE;
        }
        while v.len() > 1 {
            let mut next = Vec::with_capacity(v.len().div_ceil(2));
            let mut it = v.chunks(2);
            for c in &mut it {
                next.push(if let [a, b] = c {
                    self.and(*a, *b)
                } else {
                    c[0]
                });
            }
            v = next;
        }
        v[0]
    }

    /// The OR of the literals as a balanced tree.
    fn or_all(&mut self, v: &[u32]) -> u32 {
        let neg: Vec<u32> = v.iter().map(|x| x ^ 1).collect();
        self.and_all(neg) ^ 1
    }
}

/// Converts the combinational model to an AIG. Inputs and outputs have the names of their
/// signals as symbols.
///
/// # Errors
/// `BLF0013` for a latch, `BLF0011` for a signal nothing drives, `BLF0012` for a cycle and
/// `BLF0007` for an input that is listed twice.
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "one pass: the signal tables, the order of the nodes and the covers"
)]
pub fn to_aig(m: &Model) -> Result<Aig, Diagnostic> {
    if !m.latches.is_empty() {
        return Err(Diagnostic::new(
            BLF0013,
            format!(
                "the model has {} latches; only a combinational model converts",
                m.latches.len()
            ),
        ));
    }
    let n_sig = m.signals.len();
    let mut lit: Vec<Option<u32>> = vec![None; n_sig];
    let mut inputs = Vec::with_capacity(m.inputs.len());
    for (i, &s) in m.inputs.iter().enumerate() {
        if lit[s as usize].is_some() {
            return Err(Diagnostic::new(
                BLF0007,
                format!("input `{}` is listed twice", m.signals[s as usize]),
            ));
        }
        let l = (u32::try_from(i).unwrap_or(u32::MAX) + 1) << 1;
        lit[s as usize] = Some(l);
        inputs.push(l);
    }
    // The node that drives a signal.
    let mut driver: Vec<Option<usize>> = vec![None; n_sig];
    for (i, n) in m.nodes.iter().enumerate() {
        driver[n.out as usize] = Some(i);
    }
    // Kahn's order: a node is ready when every input that a node drives is done.
    let mut pending = vec![0u32; m.nodes.len()];
    let mut readers: Vec<Vec<u32>> = vec![Vec::new(); m.nodes.len()];
    for (i, n) in m.nodes.iter().enumerate() {
        for &s in &n.ins {
            match (lit[s as usize], driver[s as usize]) {
                (Some(_), _) => {}
                (None, Some(d)) => {
                    pending[i] += 1;
                    readers[d].push(u32::try_from(i).unwrap_or(u32::MAX));
                }
                (None, None) => {
                    return Err(Diagnostic::new(
                        BLF0011,
                        format!("signal `{}` has no driver", m.signals[s as usize]),
                    ));
                }
            }
        }
    }
    let mut ready: Vec<usize> = (0..m.nodes.len())
        .filter(|&i| pending[i] == 0)
        .rev()
        .collect();
    let mut b = Builder {
        ands: Vec::new(),
        first_and_var: u32::try_from(inputs.len()).unwrap_or(u32::MAX) + 1,
        hash: HashMap::new(),
    };
    let mut done = 0usize;
    while let Some(i) = ready.pop() {
        done += 1;
        let n = &m.nodes[i];
        let mut cubes = Vec::with_capacity(n.rows);
        for r in 0..n.rows {
            let mut v = Vec::new();
            for (k, &e) in n.row(r).iter().enumerate() {
                if e == 2 {
                    continue;
                }
                let x = lit[n.ins[k] as usize].unwrap_or(FALSE);
                v.push(if e == 1 { x } else { x ^ 1 });
            }
            cubes.push(b.and_all(v));
        }
        let f = b.or_all(&cubes);
        lit[n.out as usize] = Some(if n.off_set { f ^ 1 } else { f });
        for &rd in &readers[i] {
            let p = &mut pending[rd as usize];
            *p -= 1;
            if *p == 0 {
                ready.push(rd as usize);
            }
        }
    }
    if done != m.nodes.len() {
        let stuck = (0..m.nodes.len()).find(|&i| pending[i] > 0).unwrap_or(0);
        return Err(Diagnostic::new(
            BLF0012,
            format!(
                "{} nodes are in or behind a combinational cycle, among them the one that drives `{}`",
                m.nodes.len() - done,
                m.signals[m.nodes[stuck].out as usize]
            ),
        ));
    }
    let mut outputs = Vec::with_capacity(m.outputs.len());
    for &s in &m.outputs {
        let Some(l) = lit[s as usize] else {
            return Err(Diagnostic::new(
                BLF0011,
                format!("output `{}` has no driver", m.signals[s as usize]),
            ));
        };
        outputs.push(l);
    }
    let mut symbols = Vec::new();
    for (i, &s) in m.inputs.iter().enumerate() {
        symbols.push(Symbol {
            kind: SymKind::Input,
            pos: u32::try_from(i).unwrap_or(u32::MAX),
            name: m.signals[s as usize].clone(),
        });
    }
    for (i, &s) in m.outputs.iter().enumerate() {
        symbols.push(Symbol {
            kind: SymKind::Output,
            pos: u32::try_from(i).unwrap_or(u32::MAX),
            name: m.signals[s as usize].clone(),
        });
    }
    let max_var = b.first_and_var - 1 + u32::try_from(b.ands.len()).unwrap_or(u32::MAX);
    Ok(Aig {
        max_var,
        inputs,
        outputs,
        ands: b.ands,
        symbols,
        ..Aig::default()
    })
}
