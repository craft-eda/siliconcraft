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
/// next round (spec 7.4). The result does not depend on thread count.
///
/// # Errors
///
/// `KRN0006` when a proposal claims a resource `>= resources`. The first such proposal
/// in key order is reported.
pub fn commit_round<P>(
    mut proposals: Vec<(CommitKey, P)>,
    resources: usize,
    claims: impl Fn(&P) -> &[u32],
) -> Result<Round<P>, Diagnostic> {
    proposals.sort_by_key(|(k, _)| *k);
    let mut taken = vec![false; resources];
    let mut round = Round {
        won: Vec::new(),
        lost: Vec::new(),
    };
    for (key, p) in proposals {
        let list = claims(&p);
        for &r in list {
            if r as usize >= resources {
                return Err(Diagnostic::error(
                    codes::INVALID,
                    format!(
                        "proposal (priority {}, id {}) claims resource {r}, but there are only {resources}",
                        key.priority, key.id
                    ),
                ));
            }
        }
        if list.iter().all(|&r| !taken[r as usize]) {
            for &r in list {
                taken[r as usize] = true;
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
        assert_eq!(e.code.as_str(), "KRN0006");
    }

    #[test]
    fn commit_is_thread_invariant() {
        let mut s = 99_u64;
        let seeds: Vec<(u64, u64, u64)> = (0..5_000)
            .map(|_| (splitmix64(&mut s), splitmix64(&mut s), splitmix64(&mut s)))
            .collect();
        let won = determinism_check(|| {
            let props: Vec<(CommitKey, (u32, Vec<u32>))> = seeds
                .par_iter()
                .enumerate()
                .map(|(i, &(a, b, c))| {
                    let res = vec![(a % 500) as u32, (b % 500) as u32];
                    (
                        key(i64::try_from(c % 4).unwrap(), (c >> 8) & 0xff),
                        (u32::try_from(i).unwrap(), res),
                    )
                })
                .collect();
            let r = commit_round(props, 500, claims).unwrap();
            r.won.iter().map(|p| p.0).collect::<Vec<_>>()
        });
        assert!(won.len() > 100 && won.len() < 5_000);
    }
}
