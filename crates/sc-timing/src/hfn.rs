//! The timing of high-fanout nets before buffering (`timing.hfn.*`).
//!
//! In mode `cap` a net with at least `timing.hfn.threshold` load terminals that is not a clock
//! net has no wire load and the load `threshold * pin_cap`, or its real load if that is less
//! (the cap only lowers a load); the rule is one function ([`capped_load`]) that the mapper's delay pass repeats on
//! its structural sinks (`sc-synth` does not depend on this crate; a test in `sc-app` pins the
//! two to the same value).

use sc_api::diag::Diagnostic;
use sc_db::LibSet;
use sc_db::library::PinDirection;

use crate::cons::clocks::ClockNet;
use crate::delay::gain::reference_buffer;
use crate::graph::{Graph, NONE};
use crate::knobs::HfnKnobs;

use crate::codes::{HFN_EFFORT, HFN_NO_BUFFER, HFN_PIN_CAP};

/// The load in fF of a capped net: `threshold` sinks of `pin_cap_ff` each.
#[must_use]
pub fn capped_load(threshold: u32, pin_cap_ff: f64) -> f64 {
    f64::from(threshold) * pin_cap_ff
}

/// The cap in force: the threshold and the capacitance of one sink.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hfn {
    /// The terminals from which a net is capped.
    pub threshold: u32,
    /// The capacitance of one sink in fF.
    pub pin_cap_ff: f64,
}

impl Hfn {
    /// The load of a capped net in fF.
    #[must_use]
    pub fn load(&self) -> f64 {
        capped_load(self.threshold, self.pin_cap_ff)
    }

    /// Whether net `n` is capped: it has a driver and at least the threshold of load terminals,
    /// and its driver is neither on the clock network nor in an ideal network.
    #[must_use]
    pub fn caps(&self, graph: &Graph, clk: &ClockNet, n: usize) -> bool {
        let driver = graph.nets.driver[n];
        driver != NONE
            && graph.nets.sinks.row(n).len() >= self.threshold as usize
            && !clk.members.contains(crate::types::VertexId(driver))
            && !clk.is_ideal(crate::types::VertexId(driver))
            && !clk.in_ideal_net(crate::types::VertexId(driver))
    }

    /// The cap the knobs ask for: `None` for mode `off`.
    ///
    /// # Errors
    /// `TIM0311` for mode `effort`.
    pub fn from_knobs(
        k: &HfnKnobs,
        libs: &LibSet,
    ) -> Result<(Option<Hfn>, Vec<Diagnostic>), Diagnostic> {
        match k.mode.as_str() {
            "off" => return Ok((None, Vec::new())),
            "cap" => {}
            _ => {
                return Err(Diagnostic::new(
                    HFN_EFFORT,
                    "`timing.hfn.mode = effort` is not available yet; use `cap` or `off`",
                ));
            }
        }
        let threshold = u32::try_from(k.threshold).unwrap_or(u32::MAX);
        let mut notes = Vec::new();
        let pin_cap_ff = if k.pin_cap > 0.0 {
            k.pin_cap
        } else {
            let (id, _) = reference_buffer(libs, "").map_err(|_| {
                Diagnostic::new(
                    HFN_NO_BUFFER,
                    "`timing.hfn.pin_cap` is 0 and the library set has no buffer to take the \
                     capacitance of a sink from",
                )
            })?;
            let m = libs.master(id);
            let c = m
                .pins
                .iter()
                .find(|p| p.direction == PinDirection::Input)
                .map_or(0.0, |p| p.cap_ff);
            notes.push(Diagnostic::new(
                HFN_PIN_CAP,
                format!(
                    "`timing.hfn.pin_cap` is 0: a sink of a capped net is {c} fF, the input \
                     capacitance of `{}`, the smallest buffer",
                    m.name
                ),
            ));
            c
        };
        Ok((
            Some(Hfn {
                threshold,
                pin_cap_ff,
            }),
            notes,
        ))
    }
}
