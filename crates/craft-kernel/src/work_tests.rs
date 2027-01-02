//! The one counter of work of the cost tests ([`craft_core::work::Probe`]) on the threads of a pool.

#[test]
fn a_probe_counts_what_the_threads_of_a_pool_add() {
    use rayon::prelude::*;
    let probe = craft_core::work::Probe::counting();
    crate::run_at(8, || {
        (0..64).into_par_iter().for_each(|_| probe.clone().add(3));
    })
    .unwrap();
    assert_eq!(probe.get(), 192);
    let off = craft_core::work::Probe::off();
    crate::run_at(8, || (0..64).into_par_iter().for_each(|_| off.add(3))).unwrap();
    assert_eq!(off.get(), 0);
}
