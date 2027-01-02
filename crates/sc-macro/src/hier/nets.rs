//! The nets of the annealing, bundled: each net of the design becomes the set of nodes it
//! touches (a standard cell cluster, a macro or an I/O pin), and nets with the same set
//! become one net weighted by their count, as the bundled connections between clusters of
//! Hier-RTLMP (section IV-A). Nets with more pins than the large net threshold (clock, reset)
//! and nets inside one node are left out.
//!
//! The pass over the nets is parallel over fixed chunks of nets; the sets are sorted and
//! merged serially, which costs the nets that cross nodes, a share of the design.

use craft_api::diag::Diagnostic;
use sc_place::ObjSrc;

use super::cluster::Clusters;
use crate::problem::{NONE, Problem};

/// Nets per task of the parallel pass.
const CHUNK: usize = 4096;

/// The bundled nets and the node of each object.
#[derive(Debug, Default)]
pub struct Bundled {
    /// The soft nodes come first: `0..soft`.
    pub soft: u32,
    /// Then one node per macro: `soft..soft + macros`.
    pub macros: u32,
    /// Then one node per port object, at twice its pin position from the lower-left corner of
    /// the outline.
    pub io: Vec<[i64; 2]>,
    /// The node of each object of the model, [`NONE`] for a fixed macro.
    pub obj_node: Vec<u32>,
    /// The nodes of net `n` are `nodes[start[n]..start[n + 1]]`.
    pub start: Vec<u32>,
    /// The nodes, sorted per net.
    pub nodes: Vec<u32>,
    /// The weight of each net: how many nets of the design it stands for.
    pub weight: Vec<f64>,
    /// The nets of the model that touch each macro and have at most the large net threshold of
    /// pins, in net order.
    pub macro_nets: Vec<Vec<u32>>,
}

impl Bundled {
    /// The number of bundled nets.
    #[must_use]
    pub fn len(&self) -> usize {
        self.weight.len()
    }

    /// True when there is no net.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.weight.is_empty()
    }
}

/// The bundled nets of `p` for the clusters `cl`, with `soft_of` the soft node of each cluster
/// ([`NONE`] for one without cells).
///
/// # Errors
/// `KRN0003` when the job is cancelled.
#[allow(
    clippy::too_many_lines,
    reason = "the node of each object, then the nets, then the merge"
)]
pub fn bundle(
    p: &Problem,
    cl: &Clusters,
    soft_of: &[u32],
    large: usize,
) -> Result<Bundled, Diagnostic> {
    let objs = &p.model.objs;
    let soft = u32::try_from(soft_of.iter().filter(|&&s| s != NONE).count()).unwrap_or(NONE);
    let macros = u32::try_from(p.macros.len()).unwrap_or(NONE);
    let mut macro_of = vec![NONE; objs.len()];
    for (m, mac) in p.macros.iter().enumerate() {
        macro_of[mac.obj as usize] = u32::try_from(m).unwrap_or(NONE);
    }
    // Instances come first, then the ports (`ObjTable`), so a port's I/O node is its offset
    // from the first port.
    let first_port = objs.src.partition_point(|s| matches!(s, ObjSrc::Inst(_)));
    let lo = [i64::from(p.outline.lo.x) * 2, i64::from(p.outline.lo.y) * 2];
    let io: Vec<[i64; 2]> = (first_port..objs.len())
        .map(|o| {
            let c2 = p
                .model
                .obj_pins
                .row(o)
                .first()
                .map_or([0, 0], |&s| p.model.pin_off2(o, s as usize, objs.orient[o]));
            [
                i64::from(objs.at[o].x) * 2 + c2[0] - lo[0],
                i64::from(objs.at[o].y) * 2 + c2[1] - lo[1],
            ]
        })
        .collect();
    let blocks: Vec<usize> = (0..objs.len().div_ceil(CHUNK)).collect();
    let obj_node: Vec<u32> = craft_kernel::try_map(&blocks, |_, &b| {
        Ok((b * CHUNK..((b + 1) * CHUNK).min(objs.len()))
            .map(|o| {
                if macro_of[o] != NONE {
                    return soft + macro_of[o];
                }
                if o >= first_port {
                    return soft + macros + u32::try_from(o - first_port).unwrap_or(NONE);
                }
                let sc = p.obj_scope[o];
                if sc == NONE {
                    return NONE;
                }
                let c = cl.scope_cluster[sc as usize];
                if c == NONE { NONE } else { soft_of[c as usize] }
            })
            .collect::<Vec<u32>>())
    })?
    .concat();
    let n = p.model.net_count();
    let chunks: Vec<usize> = (0..n.div_ceil(CHUNK)).collect();
    let per = craft_kernel::try_map(&chunks, |_, &c| {
        let mut sets: Vec<Vec<u32>> = Vec::new();
        let mut touch: Vec<(u32, u32)> = Vec::new();
        for net in c * CHUNK..((c + 1) * CHUNK).min(n) {
            let pins = p.model.nets.row(net);
            if pins.len() < 2 || pins.len() > large {
                continue;
            }
            let mut set: Vec<u32> = pins
                .iter()
                .map(|pr| obj_node[pr.obj as usize])
                .filter(|&x| x != NONE)
                .collect();
            set.sort_unstable();
            set.dedup();
            for &x in &set {
                if x >= soft && x < soft + macros {
                    touch.push((x - soft, u32::try_from(net).unwrap_or(NONE)));
                }
            }
            if set.len() >= 2 {
                sets.push(set);
            }
        }
        Ok((sets, touch))
    })?;
    let mut all: Vec<Vec<u32>> = Vec::new();
    let mut macro_nets = vec![Vec::new(); p.macros.len()];
    for (sets, touch) in per {
        all.extend(sets);
        for (m, net) in touch {
            macro_nets[m as usize].push(net);
        }
    }
    all.sort_unstable();
    let mut out = Bundled {
        soft,
        macros,
        io,
        obj_node,
        start: vec![0],
        macro_nets,
        ..Bundled::default()
    };
    let mut i = 0;
    while i < all.len() {
        let mut j = i + 1;
        while j < all.len() && all[j] == all[i] {
            j += 1;
        }
        out.nodes.extend_from_slice(&all[i]);
        out.start
            .push(u32::try_from(out.nodes.len()).unwrap_or(NONE));
        #[allow(clippy::cast_precision_loss, reason = "a count as a weight")]
        out.weight.push((j - i) as f64);
        i = j;
    }
    Ok(out)
}
