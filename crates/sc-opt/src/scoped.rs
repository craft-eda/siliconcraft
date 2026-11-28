//! What the scoped round needs from the netlist timer: the [`sc_synth::rewrite::RoundTiming`]
//! impl of [`NetlistTiming`] (the orphan rule puts it with the type), the provider of a
//! snapshot, and the gates a `set_dont_touch` mark takes out of a remap.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_core::id::{InstId, ModuleId, NetId};
use sc_db::Snapshot;
use sc_kernel::Env;
use sc_synth::net_region::GateInst;
use sc_synth::rewrite::{EngineState, RoundTiming};
use sc_synth::timing::wire_model;
use sc_synth::{DelayMode, LitNets, ProviderKnobs};

use crate::provider::NetlistTiming;

impl RoundTiming for NetlistTiming {
    fn gate_slack_ready(
        &mut self,
        gates: &[(ModuleId, Vec<GateInst>)],
        job: &sc_kernel::Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        NetlistTiming::gate_slack_ready(self, gates, job)
    }

    fn times_in(
        &mut self,
        e: &sc_synth::ModuleNets,
        gates: &[InstId],
        inputs: &[sc_bit::Lit],
        outputs: &[sc_bit::Lit],
        job: &sc_kernel::Job,
    ) -> Result<sc_synth::Bounds, Diagnostic> {
        NetlistTiming::times_in(self, e, gates, inputs, outputs, job)
    }

    fn net_is_constant(&self, n: NetId) -> bool {
        NetlistTiming::net_is_constant(self, n)
    }

    fn sync(&mut self, db: &sc_db::Db, job: &sc_kernel::Job) -> Result<(), Diagnostic> {
        NetlistTiming::sync(self, db, job)
    }
}

/// Takes the gates out of `st` that `dont_touch` marks, or that have a pin on a marked net: a
/// region never holds them, so a marked net stays a leaf net and nothing replaces a marked
/// instance. Returns the objects that stopped the remap. One pass over the pins of the
/// design, once per command, and only when a net is marked.
pub fn exclude_marked(
    st: &mut EngineState,
    d: &sc_db::Design,
    dt: &sc_db::dont_touch::DontTouch,
) -> crate::Blocked {
    use crate::{Blocked, Fix, Object};
    let mut blocked = Blocked::default();
    if dt.is_empty() {
        return blocked;
    }
    let mut hit: BTreeSet<InstId> = BTreeSet::new();
    if dt.nets().next().is_some() {
        for p in 0..d.pins.len() {
            if let Some(n) = *d.pins.net.get(p)
                && dt.net(n)
            {
                let inst = *d.pins.inst.get(p);
                if st.is_gate(inst) {
                    hit.insert(inst);
                    blocked.add(Object::Net(n), Fix::Remap);
                }
            }
        }
    }
    for i in dt.insts() {
        if st.is_gate(i) {
            hit.insert(i);
            blocked.add(Object::Inst(i), Fix::Remap);
        }
    }
    let hit: Vec<InstId> = hit.into_iter().collect();
    st.exclude(d, &hit);
    blocked
}

/// A provider on the netlist of `snap`.
///
/// # Errors
/// The errors of the knob read (`API0003`) and of `build_provider` (`SYN07xx`, the timer build).
///
/// # Panics
/// Never for a registered knob: the registry keeps `synth.provider.delay` and `.wire` to the
/// values the two parsers know.
pub fn provider(env: &mut Env, snap: &Snapshot) -> Result<NetlistTiming, Diagnostic> {
    let pk = ProviderKnobs::from_values(&env.knobs)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.delay and .wire to their values"
    )]
    let (delay, wire) = (
        DelayMode::from_knob(&pk.delay).expect("a delay mode of the knob"),
        wire_model(&pk.wire).expect("a wire model of the knob"),
    );
    crate::provider::build_provider(env, snap, LitNets::default(), delay, wire)
}
