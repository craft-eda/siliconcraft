//! The seed sort of a round under `Layout::Claims`: the order of the sites the target prepares is
//! priority descending, then site ascending, equal to the serial sort, at any thread count.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a toy target of a test: site numbers are small"
)]

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_kernel::run_at;
use craft_pass::rewrite::{
    Fail, Gain, Generator, Layout, Priority, RoundCfg, Seeding, Target, run_round,
};

/// A target that makes no window and records the order in which the driver hands it the sites.
struct Order {
    seen: Vec<u32>,
}

impl Target for Order {
    type Site = u32;
    type Window = ();
    type Replacement = ();
    type Spliced = ();

    fn prepare(&mut self, _first: usize, sites: &[u32]) -> Result<Vec<Option<()>>, Fail> {
        self.seen.extend_from_slice(sites);
        Ok(sites.iter().map(|_| None).collect())
    }

    fn splice(&mut self, _w: &(), _r: ()) -> Result<Option<()>, Fail> {
        Ok(None)
    }
}

/// Seeds in a scrambled order, with few priorities so that most sites tie.
struct Scrambled {
    seeds: Vec<(u32, Priority)>,
}

impl Generator<Order> for Scrambled {
    fn layout(&self) -> Layout {
        Layout::Claims
    }
    fn seeding(&self) -> Seeding {
        Seeding::WholeEachRound
    }
    fn seeds(&self, _t: &mut Order, _d: Option<&[u32]>) -> Result<Vec<(u32, Priority)>, Fail> {
        Ok(self.seeds.clone())
    }
    fn rewrite(&self, _t: &Order, _w: &()) -> Result<Option<((), Gain)>, Diagnostic> {
        Ok(None)
    }
}

fn scrambled(n: u32) -> Vec<(u32, Priority)> {
    let mut x = 0x9E37_79B9_7F4A_7C15_u64;
    (0..n)
        .map(|i| {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            // a site is its own number scrambled by a multiplier that is odd, so all differ
            (
                i.wrapping_mul(2_654_435_761) ^ (i >> 3),
                Priority(i64::from((x >> 60) as u8 % 5)),
            )
        })
        .collect()
}

#[test]
fn the_seeds_are_sorted_by_priority_then_site_at_any_thread_count() {
    let seeds = scrambled(200_000);
    let mut want = seeds.clone();
    want.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let want: Vec<u32> = want.into_iter().map(|s| s.0).collect();
    let g = Scrambled { seeds };
    for threads in [1, 8, 16] {
        let mut t = Order { seen: Vec::new() };
        let out = run_at(threads, || {
            run_round(&mut t, &g, &Live::none(), None, &RoundCfg::default()).unwrap()
        })
        .unwrap();
        assert_eq!(out.sites, want.len(), "{threads} threads");
        assert_eq!(t.seen, want, "{threads} threads: the order of the sites");
    }
    // the case has ties that a sort by priority alone would leave in arrival order
    assert!(
        g.seeds
            .windows(2)
            .any(|w| w[0].1 == w[1].1 && w[0].0 > w[1].0)
    );
}
