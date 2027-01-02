//! The tree of a net: the [`TopologySource`] trait and its first implementation, the Steiner
//! trees of `sc-steiner` on the DBU pin points.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use sc_steiner::{Lut, SteinerKnobs, Tree, steiner};

/// Builds the tree of a net from its pins.
///
/// The determinism contract: the tree is a pure function of the pins (in the order given) and
/// the source's settings, so a net's tree can be built again bit for bit.
pub trait TopologySource: Send + Sync {
    /// The tree over `pins`, pin 0 the root. `buf` is working space.
    fn tree(&self, pins: &[Point], buf: &mut Vec<(Point, u32)>) -> Tree;
}

/// The trees of `sc-steiner`: FLUTE up to `pd_degree` pins and Prim-Dijkstra above (the
/// knobs `timing.pd_degree` and `timing.pd_alpha`; the wire estimate of the timer has its own
/// choice, `timing.estimate_tree`).
#[derive(Clone, Copy, Debug)]
pub struct SteinerTopology {
    knobs: SteinerKnobs,
    lut: &'static Lut,
}

impl SteinerTopology {
    /// The source with `knobs`.
    ///
    /// # Errors
    /// `STN0001` when the embedded FLUTE tables do not parse.
    pub fn new(knobs: SteinerKnobs) -> Result<SteinerTopology, Diagnostic> {
        Ok(SteinerTopology {
            knobs,
            lut: Lut::load()?,
        })
    }
}

impl TopologySource for SteinerTopology {
    fn tree(&self, pins: &[Point], buf: &mut Vec<(Point, u32)>) -> Tree {
        buf.clear();
        buf.extend(
            pins.iter()
                .enumerate()
                .map(|(k, &p)| (p, u32::try_from(k).unwrap_or(u32::MAX))),
        );
        steiner(buf, &self.knobs, self.lut)
    }
}

/// The tree source of the global route step for the engine named by the knob `route.global.engine`
/// (the one place that decides it, for the flow and the ISPD 2008 harness): the maze engine
/// takes the trees of the routing estimate (FLUTE up to `pd_degree` pins, Prim-Dijkstra with
/// `pd_alpha` above); the NTHU-Route engine takes FLUTE for nets of every degree, as the method
/// does, because it reroutes one segment at a time and keeps the tree.
///
/// # Errors
/// `STN0001` when the embedded FLUTE tables do not parse.
pub fn global_topology(
    engine: &str,
    pd_degree: usize,
    pd_alpha: f64,
) -> Result<SteinerTopology, Diagnostic> {
    SteinerTopology::new(if engine == "nthu" {
        SteinerKnobs::min_length()
    } else {
        SteinerKnobs::new(pd_degree, pd_alpha)
    })
}
