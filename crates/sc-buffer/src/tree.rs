//! The model of a tree of stages: a driver and buffers, each driving sinks, which are leaves with
//! a required time or the inputs of buffers below.
//!
//! The old tree of a net and each new solution are judged by this one function,
//! so both are judged by the same model; the numbers of the dynamic program (`vg`) only choose
//! candidates. The model is [`StageModel`]: the stage of the driver by
//! [`StageModel::driver_stage_detail`] with the input slews the model takes from the driver
//! handle, a buffer by [`StageModel::stage_detail`].
//!
//! Two passes. Down the tree, for the slews: a buffer stage is timed with the slew that its
//! parent's stage gives at its input pin, the worse of the two edges. Then up the tree, for the
//! required time: at a buffer input it is the smallest, over the sinks of the stage, of the
//! required time of the sink minus the wire delay to it, minus the delay of the stage. The stage
//! delay and the wire delays are the worse edge, as the other estimates of a stage.
//!
//! Cost: one stage estimate per stage and a visit of each sink; memory: the arrays of the tree.
//! Nothing is sized by the design.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;

use crate::codes::BAD_STAGE_TREE;
use crate::stage::{SinkWire, StageModel, StageSink};

/// What a sink of a stage is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Load {
    /// A leaf pin with its required time in ps, in the frame of the caller.
    Leaf {
        /// The required time at the pin.
        q_ps: f64,
    },
    /// The input of the buffer `StageTree::bufs[i]`.
    Buf(u32),
}

/// A sink of a stage: where it is, its capacitance and what it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeSink {
    /// Where the pin is.
    pub at: Point,
    /// The input capacitance in fF.
    pub cap_ff: f64,
    /// What it is.
    pub load: Load,
}

/// The stage of the driver of the net.
#[derive(Clone, Debug, PartialEq)]
pub struct RootStage {
    /// The driver cell.
    pub cell: LibCellId,
    /// The index of its output pin among the pins of the cell.
    pub out_pin: u16,
    /// The model's handle of the driver pin ([`crate::DriverIn::pin`]).
    pub driver: u32,
    /// The model's handle of the top-level input port that drives the net, `None` when a cell
    /// does. With a port the stage is timed by [`StageModel::port_stage_detail`] and `cell`,
    /// `out_pin` and `driver` are not read.
    pub port: Option<u32>,
    /// Where the output pin is.
    pub at: Point,
    /// The sinks, in the order of the stage.
    pub sinks: Vec<TreeSink>,
}

/// A buffer stage.
#[derive(Clone, Debug, PartialEq)]
pub struct BufStage {
    /// The buffer cell.
    pub cell: LibCellId,
    /// Where its output pin is: the start of its stage.
    pub out_at: Point,
    /// Its width in placement sites.
    pub sites: u32,
    /// The sinks, in the order of the stage.
    pub sinks: Vec<TreeSink>,
}

/// A tree of stages, plain data. A buffer that no sink reaches from the root is not part of the
/// tree and counts for nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct StageTree {
    /// The stage of the driver.
    pub root: RootStage,
    /// The buffer stages, in any order.
    pub bufs: Vec<BufStage>,
}

/// The result of [`evaluate`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeEval {
    /// The required time at the input of the driver in ps: the smallest over the sinks of the
    /// root stage, minus the delay of the driver stage.
    pub q_root: f64,
    /// The delay of the stage of the driver in ps.
    pub d_drv_ps: f64,
    /// The width of the buffers of the tree in placement sites.
    pub area_sites: u64,
    /// The delay in ps from the output of the driver to the most critical leaf: the leaf with
    /// the smallest required time minus that delay (ties: the first in the order of the
    /// stages), the stage delays and wire delays on the way added up. `0` for a tree with no
    /// leaf.
    pub crit_ps: f64,
}

fn sinks_of(sinks: &[TreeSink]) -> Vec<StageSink> {
    sinks
        .iter()
        .map(|s| StageSink {
            at: s.at,
            cap_ff: s.cap_ff,
            pin: None,
        })
        .collect()
}

/// One timed stage: its delay and, per sink, the worse wire delay and slew.
struct Timed {
    delay_ps: f64,
    wires: Vec<SinkWire>,
}

fn bad(what: &str, why: &str) -> Diagnostic {
    Diagnostic::new(BAD_STAGE_TREE, format!("{what}: {why}"))
}

fn timed(d: &crate::stage::StageDetail, what: &str, sinks: usize) -> Result<Timed, Diagnostic> {
    let mut wires = Vec::new();
    d.worst_sinks(&mut wires);
    if wires.len() != sinks {
        return Err(bad(
            what,
            &format!(
                "the stage model gave {} per-sink wire results for {sinks} sinks",
                wires.len()
            ),
        ));
    }
    Ok(Timed {
        delay_ps: d.est().delay_ps,
        wires,
    })
}

/// The required time at the root input of `tree`, the delay of the driver stage and the width of
/// the buffers, by the model of this module.
///
/// # Errors
/// `BUF0001` for a port root the model has no stage for, a sink that names a buffer the tree
/// does not have, a buffer that two sinks (or
/// one sink twice) name, or a model that gives a number of wire results other than the number
/// of sinks; what the stage model reports.
#[allow(
    clippy::too_many_lines,
    reason = "the two passes down and up over one tree"
)]
pub fn evaluate(model: &dyn StageModel, tree: &StageTree) -> Result<TreeEval, Diagnostic> {
    let nb = tree.bufs.len();
    // Down: the stage of the driver, then each buffer stage once its parent is timed, by a
    // depth-first walk from the root. A buffer no sink reaches is not timed.
    let root_sinks = sinks_of(&tree.root.sinks);
    let root_detail = match tree.root.port {
        Some(port) => model
            .port_stage_detail(port, tree.root.at, &root_sinks)?
            .ok_or_else(|| {
                bad(
                    "the stage of the port",
                    "the model has no stage for the port",
                )
            })?,
        None => model.driver_stage_detail(
            tree.root.cell,
            tree.root.out_pin,
            tree.root.driver,
            tree.root.at,
            &root_sinks,
        )?,
    };
    let root = timed(
        &root_detail,
        "the stage of the driver",
        tree.root.sinks.len(),
    )?;
    let mut stages: Vec<Option<Timed>> = (0..nb).map(|_| None).collect();
    // The buffers in visit order, parents before children.
    let mut order: Vec<u32> = Vec::new();
    let mut stack: Vec<(u32, f64)> = Vec::new();
    let push_children = |what: &str,
                         sinks: &[TreeSink],
                         t: &Timed,
                         stack: &mut Vec<(u32, f64)>|
     -> Result<(), Diagnostic> {
        // In reverse, so that the first sink is visited first.
        for (s, w) in sinks.iter().zip(&t.wires).rev() {
            if let Load::Buf(i) = s.load {
                if i as usize >= nb {
                    return Err(bad(
                        what,
                        &format!("a sink names buffer {i}, the tree has {nb}"),
                    ));
                }
                stack.push((i, w.slew_ps));
            }
        }
        Ok(())
    };
    push_children(
        "the stage of the driver",
        &tree.root.sinks,
        &root,
        &mut stack,
    )?;
    let mut seen = vec![false; nb];
    // A buffer that two sinks name is found when it is pushed twice; count the pushes.
    let mut pushed = vec![0_u8; nb];
    for &(i, _) in &stack {
        pushed[i as usize] = pushed[i as usize].saturating_add(1);
    }
    while let Some((i, in_slew)) = stack.pop() {
        let b = &tree.bufs[i as usize];
        let what = format!("buffer {i}");
        if seen[i as usize] || pushed[i as usize] > 1 {
            return Err(bad(&what, "named by more than one sink"));
        }
        seen[i as usize] = true;
        let t = timed(
            &model.stage_detail(b.cell, b.out_at, &sinks_of(&b.sinks), in_slew)?,
            &what,
            b.sinks.len(),
        )?;
        let before = stack.len();
        push_children(&what, &b.sinks, &t, &mut stack)?;
        for &(c, _) in &stack[before..] {
            pushed[c as usize] = pushed[c as usize].saturating_add(1);
        }
        stages[i as usize] = Some(t);
        order.push(i);
    }
    // Up: children before parents, the reverse of the visit order.
    let mut q_in: Vec<f64> = vec![f64::INFINITY; nb];
    let mut area = 0_u64;
    let q_of = |sinks: &[TreeSink], t: &Timed, q_in: &[f64]| -> f64 {
        let mut q = f64::INFINITY;
        for (s, w) in sinks.iter().zip(&t.wires) {
            let qs = match s.load {
                Load::Leaf { q_ps } => q_ps,
                Load::Buf(i) => q_in[i as usize],
            };
            q = q.min(qs - w.delay_ps);
        }
        q - t.delay_ps
    };
    for &i in order.iter().rev() {
        let b = &tree.bufs[i as usize];
        if let Some(t) = stages[i as usize].as_ref() {
            q_in[i as usize] = q_of(&b.sinks, t, &q_in);
            area += u64::from(b.sites);
        }
    }
    // The most critical leaf: the delay from the driver output to each sink is the delay to
    // the input of its stage, plus the delay of the stage, plus the wire. Parents come first in
    // `order`, so the delay to the input of a buffer is known when the buffer is visited.
    let mut a_in: Vec<f64> = vec![0.0; nb];
    let mut crit: Option<(f64, f64)> = None;
    let mut walk = |sinks: &[TreeSink], t: &Timed, a_stage_in: f64, a_in: &mut [f64]| {
        let a_out = a_stage_in + t.delay_ps;
        for (s, w) in sinks.iter().zip(&t.wires) {
            let at = a_out + w.delay_ps;
            match s.load {
                Load::Leaf { q_ps } => {
                    let margin = q_ps - at;
                    if crit.is_none_or(|(m, _)| margin.total_cmp(&m).is_lt()) {
                        crit = Some((margin, at));
                    }
                }
                Load::Buf(c) => a_in[c as usize] = at,
            }
        }
    };
    // The driver stage's own delay is not in the delay from its output.
    let root_out = Timed {
        delay_ps: 0.0,
        wires: root.wires.clone(),
    };
    walk(&tree.root.sinks, &root_out, 0.0, &mut a_in);
    for &i in &order {
        if let Some(t) = stages[i as usize].as_ref() {
            walk(&tree.bufs[i as usize].sinks, t, a_in[i as usize], &mut a_in);
        }
    }
    Ok(TreeEval {
        q_root: q_of(&tree.root.sinks, &root, &q_in),
        d_drv_ps: root.delay_ps,
        area_sites: area,
        crit_ps: crit.map_or(0.0, |(_, d)| d),
    })
}
