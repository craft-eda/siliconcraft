//! The memory of a commit round follows its claims, not the number of resources, and the
//! winners are those of a serial reference on random rounds (fixed seeds).
#![allow(clippy::unwrap_used, reason = "test code")]
use craft_alloc_probe::{Counting, measure_peak};
use craft_kernel::{CommitKey, commit_round};

#[global_allocator]
static ALLOC: Counting = Counting::new();

fn splitmix(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

type Prop = (CommitKey, (u32, Vec<u32>));

fn make(n: usize, span: u32, seed: u64) -> Vec<Prop> {
    let mut s = seed;
    (0..n)
        .map(|i| {
            let k = CommitKey {
                priority: i64::try_from(splitmix(&mut s) % 3).unwrap() - 1,
                id: splitmix(&mut s) % 4,
            };
            let res = (0..=(splitmix(&mut s) % 3))
                .map(|_| u32::try_from(splitmix(&mut s) % u64::from(span)).unwrap())
                .collect();
            (k, (u32::try_from(i).unwrap(), res))
        })
        .collect()
}

/// The old behaviour: a flag per resource, here a set so it is independent of the kernel.
fn reference(props: &[Prop]) -> (Vec<u32>, Vec<u32>) {
    let mut order: Vec<usize> = (0..props.len()).collect();
    order.sort_by_key(|&i| (props[i].0, i));
    let mut taken = std::collections::BTreeSet::new();
    let (mut won, mut lost) = (Vec::new(), Vec::new());
    for i in order {
        let (id, res) = &props[i].1;
        if res.iter().all(|r| !taken.contains(r)) {
            taken.extend(res.iter().copied());
            won.push(*id);
        } else {
            lost.push(*id);
        }
    }
    (won, lost)
}

#[test]
fn equals_reference_on_random_rounds() {
    for seed in 0..40_u32 {
        let n = 1 + (seed as usize * 37) % 400;
        let span = 2 + (seed * 13) % 300;
        let props = make(n, span, 1000 + u64::from(seed));
        let want = reference(&props);
        let r = commit_round(props, span as usize, |p| &p.1).unwrap();
        let got = (
            r.won.iter().map(|p| p.0).collect::<Vec<_>>(),
            r.lost.iter().map(|p| p.0).collect::<Vec<_>>(),
        );
        assert_eq!(got, want, "seed {seed}");
    }
}

#[test]
fn memory_follows_the_claims() {
    // Resource IDs sit at the top of a huge range; the round has 200 proposals.
    let resources = 1_usize << 32;
    let mut props = make(200, 1000, 7);
    for p in &mut props {
        for r in &mut p.1.1 {
            *r = u32::MAX - *r;
        }
    }
    let claims: usize = props.iter().map(|p| p.1.1.len()).sum();
    // The window frees only what it allocates: the proposal list is built inside and holds
    // references to the payloads made outside.
    let ((won, lost), m) = measure_peak(|| {
        let refs: Vec<(CommitKey, &(u32, Vec<u32>))> = props.iter().map(|(k, p)| (*k, p)).collect();
        let r = commit_round(refs, resources, |p| &p.1).unwrap();
        (r.won.len(), r.lost.len())
    });
    assert!(m.valid, "{m:?}");
    assert_eq!(won + lost, 200);
    // Index (4 bytes per claim), flags (1 byte per distinct claim) and the two lists, plus
    // the consumed proposals; a flag per resource would be 4 GiB.
    let bound = claims * 5 + 200 * 64 * 2 + 4096;
    assert!(m.peak_bytes <= bound, "peak {} bound {bound}", m.peak_bytes);
}
