//! The generator of `fc-oracle` (small systems, about half failing) against the explicit-state
//! search: every verdict and every least depth is compared, and every trace and invariant is
//! checked by the engine itself before it is returned.

use fc_ic3::Config;
use fc_oracle::generate;

use crate::common::{agree, cfg};

/// Runs the seeds and returns (holds, fails).
pub(crate) fn sweep(seeds: std::ops::Range<u64>, cfg: &Config) -> (u32, u32) {
    let (mut holds, mut fails) = (0, 0);
    for seed in seeds {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() as u32 {
            match agree(&g.ts, k, cfg) {
                Ok(true) => holds += 1,
                Ok(false) => fails += 1,
                Err(e) => panic!("seed {seed} property {k}: {e}"),
            }
        }
    }
    (holds, fails)
}

#[test]
fn three_thousand_seeds_with_the_defaults() {
    let (holds, fails) = sweep(0..3000, &cfg());
    println!("random: {holds} hold, {fails} fail");
    assert!(holds > 500 && fails > 500, "{holds} {fails}");
}

#[test]
fn the_same_input_gives_the_same_result() {
    for seed in 0..200 {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() as u32 {
            let c = Config {
                property: k,
                ..cfg()
            };
            let a = crate::common::run(&g.ts, &c).unwrap();
            let b = crate::common::run(&g.ts, &c).unwrap();
            assert_eq!(a.0, b.0, "seed {seed}");
            assert_eq!(a.1, b.1, "seed {seed}");
        }
    }
}
