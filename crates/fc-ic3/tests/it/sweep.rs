//! A sweep of the generator for one option on and off: every verdict is compared with the oracle
//! and with the run without the option, and the runs where the option took effect are counted.

use fc_ic3::{Config, Report};
use fc_oracle::generate;

use crate::common::{agree_report, cfg};

/// What a sweep found.
#[derive(Debug, Default)]
pub(crate) struct Sweep {
    pub(crate) systems: u32,
    pub(crate) holds: u32,
    pub(crate) fails: u32,
    /// Runs where `effect` was above 0.
    pub(crate) effective: u32,
    /// Runs whose verdict differs from the run with `cfg()`.
    pub(crate) different: u32,
}

/// Runs the seeds with `on` and with the defaults of the tests. Any disagreement with the oracle
/// or any error of the engine is a panic. `effect` reads the count of the option in the report.
pub(crate) fn sweep_option(
    seeds: std::ops::Range<u64>,
    on: &Config,
    effect: impl Fn(&Report) -> u64,
) -> Sweep {
    let mut s = Sweep::default();
    for seed in seeds {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() as u32 {
            let (v_on, r_on) = match agree_report(&g.ts, k, on) {
                Ok(x) => x,
                Err(e) => panic!("seed {seed} property {k}: {e}"),
            };
            let (v_off, _) = match agree_report(&g.ts, k, &cfg()) {
                Ok(x) => x,
                Err(e) => panic!("seed {seed} property {k} without the option: {e}"),
            };
            s.systems += 1;
            if v_on {
                s.holds += 1;
            } else {
                s.fails += 1;
            }
            s.different += u32::from(v_on != v_off);
            s.effective += u32::from(effect(&r_on) > 0);
        }
    }
    s
}
