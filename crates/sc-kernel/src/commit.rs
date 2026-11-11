//! Ordered commit of proposals made in parallel.

use crate::codes;
use sc_api::diag::Diagnostic;

/// The order of a proposal. The lowest key wins a conflict: priority first, then ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitKey {
    /// The priority. Lower wins.
    pub priority: i64,
    /// The tie-break. Lower wins.
    pub id: u64,
}

/// The outcome of one commit round, both lists in key order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Round<P> {
    /// The proposals to apply.
    pub won: Vec<P>,
    /// The proposals that conflicted with a lower key. Retry them in the next round.
    pub lost: Vec<P>,
}

/// Decides which proposals win. Proposals are sorted by key (stable, so equal keys keep
/// input order). Each proposal wins when all resources it claims are still free, and then
/// takes them. A proposal that names one resource twice does not conflict with itself.
///
/// Engines loop: propose in parallel, call this, apply `won`, and retry `lost` in the
/// next round. The result does not depend on thread count.
///
/// `resources` only bounds the resource IDs. The round keeps its own index of the claimed
/// resources (a sorted vector of the distinct claims and one flag each), so time and memory
/// follow the claims of the round, not `resources`. The index is never iterated for output.
/// The work is serial: one sort and one pass over the claims, small compared with the
/// proposals that were made in parallel.
///
/// # Errors
///
/// `KRN0006` when a proposal claims a resource `>= resources`. The first such proposal
/// in key order is reported. The proposals are consumed, so none is returned on this error.
pub fn commit_round<P>(
    mut proposals: Vec<(CommitKey, P)>,
    resources: usize,
    claims: impl Fn(&P) -> &[u32],
) -> Result<Round<P>, Diagnostic> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`commit_round` is not one of the blocks a `serial` scope covers"
    );
    proposals.sort_by_key(|(k, _)| *k);
    let mut index: Vec<u32> = Vec::new();
    for (key, p) in &proposals {
        for &r in claims(p) {
            if r as usize >= resources {
                return Err(Diagnostic::new(
                    codes::INVALID,
                    format!(
                        "proposal (priority {}, id {}) claims resource {r}, but there are only {resources}",
                        key.priority, key.id
                    ),
                ));
            }
            index.push(r);
        }
    }
    index.sort_unstable();
    index.dedup();
    let slot = |r: u32| index.binary_search(&r).unwrap_or(0);
    let mut taken = vec![false; index.len()];
    let mut round = Round {
        won: Vec::new(),
        lost: Vec::new(),
    };
    for (_, p) in proposals {
        let list = claims(&p);
        if list.iter().all(|&r| !taken[slot(r)]) {
            for &r in list {
                taken[slot(r)] = true;
            }
            round.won.push(p);
        } else {
            round.lost.push(p);
        }
    }
    Ok(round)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::determinism_check;
    use crate::testing::splitmix64;
    use rayon::prelude::*;

    fn key(priority: i64, id: u64) -> CommitKey {
        CommitKey { priority, id }
    }

    fn claims(p: &(u32, Vec<u32>)) -> &[u32] {
        &p.1
    }

    #[test]
    fn lowest_key_wins() {
        let props = vec![
            (key(1, 7), (0, vec![2])),
            (key(0, 9), (1, vec![2])),
            (key(5, 1), (2, vec![3])),
        ];
        let r = commit_round(props, 8, claims).unwrap();
        let won: Vec<u32> = r.won.iter().map(|p| p.0).collect();
        let lost: Vec<u32> = r.lost.iter().map(|p| p.0).collect();
        assert_eq!(won, vec![1, 2]);
        assert_eq!(lost, vec![0]);
    }

    #[test]
    fn equal_keys_keep_input_order() {
        let props = vec![
            (key(0, 1), (10, vec![0])),
            (key(0, 1), (11, vec![0])),
            (key(0, 1), (12, vec![1])),
        ];
        let r = commit_round(props, 2, claims).unwrap();
        assert_eq!(r.won.iter().map(|p| p.0).collect::<Vec<_>>(), vec![10, 12]);
        assert_eq!(r.lost.iter().map(|p| p.0).collect::<Vec<_>>(), vec![11]);
    }

    #[test]
    fn self_overlap_is_fine() {
        let r = commit_round(vec![(key(0, 0), (0, vec![4, 4]))], 5, claims).unwrap();
        assert_eq!(r.won.len(), 1);
        assert_eq!(r.lost.len(), 0);
    }

    #[test]
    fn bad_resource() {
        let e = commit_round(vec![(key(0, 0), (0, vec![5]))], 5, claims).unwrap_err();
        assert_eq!(e.code().as_str(), "KRN0006");
        // The first invalid proposal in key order is reported, not the first in input order.
        let props = vec![(key(1, 0), (0, vec![9])), (key(0, 3), (1, vec![7]))];
        let e = commit_round(props, 5, claims).unwrap_err();
        let m = format!("{e:?}");
        assert!(
            m.contains("priority 0, id 3") && m.contains("resource 7"),
            "{m}"
        );
    }

    /// Proposals with many equal priorities and many equal keys, so that the tie-break
    /// and the stability of the sort both matter. The payload `.0` is the input index.
    fn build_proposals(seeds: &[(u64, u64, u64)]) -> Vec<(CommitKey, (u32, Vec<u32>))> {
        seeds
            .par_iter()
            .enumerate()
            .map(|(i, &(a, b, c))| {
                let res = vec![(a % 500) as u32, (b % 500) as u32];
                let priority = i64::try_from(c % 3).unwrap() - 1;
                (
                    key(priority, (c >> 8) % 4),
                    (u32::try_from(i).unwrap(), res),
                )
            })
            .collect()
    }

    /// Serial reference: stable sort by (key, input index), then the free-resource rule.
    fn reference(props: &[(CommitKey, (u32, Vec<u32>))], resources: usize) -> (Vec<u32>, Vec<u32>) {
        let mut order: Vec<usize> = (0..props.len()).collect();
        order.sort_by_key(|&i| (props[i].0, i));
        let mut taken = vec![false; resources];
        let (mut won, mut lost) = (Vec::new(), Vec::new());
        for i in order {
            let res = &props[i].1.1;
            if res.iter().all(|&r| !taken[r as usize]) {
                for &r in res {
                    taken[r as usize] = true;
                }
                won.push(props[i].1.0);
            } else {
                lost.push(props[i].1.0);
            }
        }
        (won, lost)
    }

    #[test]
    fn commit_is_thread_invariant() {
        let mut s = 99_u64;
        let seeds: Vec<(u64, u64, u64)> = (0..5_000)
            .map(|_| (splitmix64(&mut s), splitmix64(&mut s), splitmix64(&mut s)))
            .collect();
        let (won, lost) = determinism_check(|| {
            let r = commit_round(build_proposals(&seeds), 500, claims).unwrap();
            (
                r.won.iter().map(|p| p.0).collect::<Vec<_>>(),
                r.lost.iter().map(|p| p.0).collect::<Vec<_>>(),
            )
        });
        assert!(won.len() > 100 && lost.len() > 100);
        let (rw, rl) = reference(&build_proposals(&seeds), 500);
        assert_eq!(won, rw);
        assert_eq!(lost, rl);
    }

    #[test]
    fn negative_priorities_win_first() {
        let props = vec![
            (key(3, 0), (0, vec![1])),
            (key(-2, 5), (1, vec![1])),
            (key(-7, 9), (2, vec![1])),
            (key(-7, 2), (3, vec![2])),
        ];
        let r = commit_round(props, 4, claims).unwrap();
        assert_eq!(r.won.iter().map(|p| p.0).collect::<Vec<_>>(), vec![3, 2]);
        assert_eq!(r.lost.iter().map(|p| p.0).collect::<Vec<_>>(), vec![1, 0]);
    }
}
