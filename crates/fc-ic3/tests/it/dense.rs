//! The memory of the solvers of the frames, counted in variables: a solver has the variables of
//! the nodes that its queries read, not one for each node of the system.

use fc_ic3::{Config, Ic3, Limits};
use fc_ts::{Lit as TsLit, Outcome, TsBuilder};
use sc_kernel::Job;
use sc_sat::BatSolver;

/// A counter of 3 bits that saturates at 5 and whose bad state is 7, and a register `g` that
/// reads a tree of `inputs` inputs. The bad literal is and-ed with `g | !g`, so the cone of the
/// property holds the whole tree,.
pub(crate) fn wide(inputs: u32) -> fc_ts::Ts {
    let mut b = TsBuilder::new(inputs, 4);
    let c: Vec<TsLit> = (0..3).map(|i| b.reg(i)).collect();
    let g = b.reg(3);
    let mut pending: Vec<TsLit> = (0..inputs).map(|i| b.input(i)).collect();
    let en = pending[0];
    while pending.len() > 1 {
        let y = pending.pop().unwrap();
        let x = pending.pop().unwrap();
        let e = b.xor(x, y);
        pending.insert(0, e);
    }
    b.set_next(3, pending[0]);
    let eq = |b: &mut TsBuilder, v: u32| {
        c.iter().enumerate().fold(TsLit::TRUE, |acc, (j, &x)| {
            b.and(acc, x.not_if(v >> j & 1 == 0))
        })
    };
    let at = eq(&mut b, 5);
    let mut carry = b.and(en, !at);
    for (j, &y) in c.iter().enumerate() {
        let n = b.xor(y, carry);
        b.set_next(j as u32, n);
        carry = b.and(y, carry);
    }
    let always = b.or(g, !g);
    let at_bad = eq(&mut b, 7);
    let bad = b.and(at_bad, always);
    b.safety(bad);
    b.build().unwrap()
}

#[test]
fn the_solvers_of_the_frames_have_the_nodes_that_queries_read() {
    let ts = wide(300);
    let cfg = Config {
        limits: Limits {
            max_frames: Some(6),
            ..Limits::default()
        },
        ..Config::default()
    };
    let mut ic3 = Ic3::new(&ts, &cfg, BatSolver::new, &Job::default()).unwrap();
    let out = ic3.check().unwrap();
    assert!(matches!(out, Outcome::Holds(_) | Outcome::Unknown { .. }));
    let (made, every_node) = ic3.frame_variables();
    println!("{made} variables, {every_node} with one for each node");
    assert!(every_node > 3000, "the cone has the tree: {every_node}");
    // A cube over `g` asks for the whole tree, so the solvers of some frames read it; one with
    // a variable for each node has all of it in each.
    assert!(made * 4 < every_node * 3, "{made} of {every_node}");
}
