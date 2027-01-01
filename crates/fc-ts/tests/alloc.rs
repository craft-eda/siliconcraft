//! Converting a model allocates by its size, never by `max_var`. A test binary of its own: it
//! installs a global allocator.

#![allow(clippy::expect_used, reason = "a test")]

use fc_ts::Ts;
use sc_aiger::{Aig, AigAnd};

#[global_allocator]
static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();

#[test]
fn a_huge_max_var_allocates_nothing_large() {
    let aig = Aig {
        max_var: u32::MAX / 2 - 1,
        inputs: vec![2],
        bad: vec![2],
        ands: vec![AigAnd {
            lhs: 4,
            rhs0: 2,
            rhs1: 3,
        }],
        ..Aig::default()
    };
    ALLOC.reset();
    let (ts, _) = Ts::from_aig(&aig).expect("converts");
    assert!(
        ALLOC.largest() < 4096,
        "largest allocation {}",
        ALLOC.largest()
    );
    assert_eq!(ts.num_ands(), 1);
}
