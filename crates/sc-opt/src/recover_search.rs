//! The search of `recover_area` for the steps of a part that make it worse.
//!
//! A part is the steps of a pass, or the half or the suspects of a part that was worse. The
//! caller tries a part ([`Try::judge`]: the commit, the keep rule of the timer, or one cone
//! before the commit) and gets a [`Verdict`]. A part that is worse comes with the suspects the
//! timer names, when it can: the steps next to the endpoints that lost slack, the nets that
//! got a design-rule violation or the hold endpoints that were harmed. The search then
//!
//! 1. tries the steps that are no suspect in one go (the rest), and
//! 2. searches the suspects, which are few: the same rule on them.
//!
//! The rest is tried first, so the suspects are judged on the state the rest leaves, as
//! the halves of a bisection are. A part with no suspects, or with more than half of its steps
//! as suspects, is halved, the first half first. A rest that is worse (the evidence missed a
//! cause) is halved with no look at its evidence: a rest searched by its own evidence again
//! took as many commits on the largest case measured (design page), so the rule stays the
//! simple one. Every worse part with two steps or more splits into two parts with a step
//! each, so a part of `n` steps costs at most `2 n - 1` tries whatever the evidence says (and
//! `3 n` with the retry of single steps), and a part whose evidence holds costs the tries of
//! its suspects plus two. The steps of a part are never reordered.

use craft_api::diag::Diagnostic;

/// What the caller says of a part it tried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The part is kept.
    Kept,
    /// The part is worse and is taken back. `suspects` are the indices (ascending, into the
    /// part) of the steps the evidence names; `None` when the caller has no evidence (a cone
    /// before the commit, or an evidence that names no step).
    Worse { suspects: Option<Vec<usize>> },
}

/// The caller of [`search`].
pub(crate) trait Try<S> {
    /// Tries `part`; `foresee` asks for the cone before the commit where the caller has one.
    ///
    /// # Errors
    /// The error of the timer or the database.
    fn judge(&mut self, part: &[S], foresee: bool) -> Result<Verdict, Diagnostic>;

    /// A single step that was worse alone: the step to try instead (a step of one size for a
    /// step of several), or `None`.
    fn again(&mut self, step: &S) -> Option<S>;

    /// The steps that are left out: single steps that are worse alone.
    fn left_out(&mut self, part: &[S]);
}

/// One part to try.
struct Item<S> {
    part: Vec<S>,
    /// Whether the evidence of a worse result may split it (not the rest of a split).
    by_evidence: bool,
    foresee: bool,
}

/// The parts to try, in order, after `part` was worse with `suspects`, and whether the
/// evidence split it. A split by evidence needs at least one suspect and at most half of the
/// steps as suspects, so each part it makes is strictly smaller and the suspects at most half.
fn split<S: Clone>(
    part: &[S],
    by_evidence: bool,
    suspects: Option<&[usize]>,
) -> (Vec<Item<S>>, bool) {
    if let Some(s) = suspects
        && by_evidence
        && !s.is_empty()
        && s.len() * 2 <= part.len()
    {
        let mut rest = Vec::with_capacity(part.len() - s.len());
        let mut bad = Vec::with_capacity(s.len());
        for (k, step) in part.iter().enumerate() {
            if s.binary_search(&k).is_ok() {
                bad.push(step.clone());
            } else {
                rest.push(step.clone());
            }
        }
        return (
            vec![
                // The rest is expected to be kept: a cone before its commit would cost as
                // much as its sync and save nothing.
                Item {
                    part: rest,
                    by_evidence: false,
                    foresee: false,
                },
                Item {
                    part: bad,
                    by_evidence: true,
                    foresee: true,
                },
            ],
            true,
        );
    }
    let half = part.len() / 2;
    (
        vec![
            Item {
                part: part[..half].to_vec(),
                by_evidence: true,
                foresee: true,
            },
            Item {
                part: part[half..].to_vec(),
                by_evidence: true,
                foresee: true,
            },
        ],
        false,
    )
}

/// What a search did, for the row of the pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Searched {
    /// The parts that were worse.
    pub(crate) worse: u64,
    /// The parts that the evidence split.
    pub(crate) by_evidence: u64,
}

/// Searches `picks`: every part is tried until it is kept, or is a single step that is left out
/// (whole parts when `retry` is off).
///
/// # Errors
/// The error of `t`.
pub(crate) fn search<S: Clone, T: Try<S>>(
    picks: Vec<S>,
    foresee: bool,
    retry: bool,
    t: &mut T,
) -> Result<Searched, Diagnostic> {
    let mut out = Searched::default();
    let mut work: Vec<Item<S>> = vec![Item {
        part: picks,
        by_evidence: true,
        foresee,
    }];
    while let Some(item) = work.pop() {
        if item.part.is_empty() {
            continue;
        }
        let suspects = match t.judge(&item.part, item.foresee)? {
            Verdict::Kept => continue,
            Verdict::Worse { suspects } => suspects,
        };
        out.worse += 1;
        if item.part.len() == 1 || !retry {
            if let [s] = &item.part[..]
                && retry
                && let Some(next) = t.again(s)
            {
                work.push(Item {
                    part: vec![next],
                    by_evidence: true,
                    foresee: true,
                });
                continue;
            }
            t.left_out(&item.part);
            continue;
        }
        let (parts, by_evidence) = split(&item.part, item.by_evidence, suspects.as_deref());
        out.by_evidence += u64::from(by_evidence);
        // The first part is tried first: it is pushed last.
        work.extend(parts.into_iter().rev());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// A part is worse when it holds a step in `single` or all the steps of one set in
    /// `groups`, on top of the steps kept so far; `names` says whether the evidence names the
    /// cause, only the steps `named` (the evidence of a timer that misses one), or nothing.
    struct Oracle {
        single: BTreeSet<u32>,
        groups: Vec<BTreeSet<u32>>,
        kept: BTreeSet<u32>,
        left: Vec<u32>,
        tries: u64,
        evidence: Evidence,
    }

    enum Evidence {
        Exact,
        Missing(u32),
        None,
    }

    impl Oracle {
        fn new(single: &[u32], groups: &[&[u32]], evidence: Evidence) -> Oracle {
            Oracle {
                single: single.iter().copied().collect(),
                groups: groups.iter().map(|g| g.iter().copied().collect()).collect(),
                kept: BTreeSet::new(),
                left: Vec::new(),
                tries: 0,
                evidence,
            }
        }

        fn worse(&self, part: &[u32]) -> Option<Vec<u32>> {
            let now: BTreeSet<u32> = self.kept.iter().chain(part).copied().collect();
            let mut causes: Vec<u32> = part
                .iter()
                .copied()
                .filter(|s| self.single.contains(s))
                .collect();
            for g in &self.groups {
                if g.is_subset(&now) && part.iter().any(|s| g.contains(s)) {
                    causes.extend(part.iter().copied().filter(|s| g.contains(s)));
                }
            }
            causes.sort_unstable();
            causes.dedup();
            (!causes.is_empty()).then_some(causes)
        }
    }

    impl Try<u32> for Oracle {
        fn judge(&mut self, part: &[u32], _foresee: bool) -> Result<Verdict, Diagnostic> {
            self.tries += 1;
            let Some(causes) = self.worse(part) else {
                self.kept.extend(part.iter().copied());
                return Ok(Verdict::Kept);
            };
            let named = |c: &u32| match self.evidence {
                Evidence::Exact => true,
                Evidence::Missing(m) => *c != m,
                Evidence::None => false,
            };
            let suspects: Vec<usize> = part
                .iter()
                .enumerate()
                .filter(|(_, s)| causes.contains(s) && named(s))
                .map(|(k, _)| k)
                .collect();
            let suspects = (!matches!(self.evidence, Evidence::None)).then_some(suspects);
            Ok(Verdict::Worse { suspects })
        }

        fn again(&mut self, _: &u32) -> Option<u32> {
            None
        }

        fn left_out(&mut self, part: &[u32]) {
            self.left.extend(part.iter().copied());
        }
    }

    fn run(n: u32, o: &mut Oracle) -> Searched {
        search((0..n).collect(), false, true, o).unwrap()
    }

    #[test]
    fn one_bad_step_among_many_costs_a_few_tries_and_the_halving_costs_a_dozen() {
        let mut by_evidence = Oracle::new(&[37], &[], Evidence::Exact);
        let s = run(64, &mut by_evidence);
        assert_eq!(by_evidence.left, vec![37]);
        assert_eq!(by_evidence.kept.len(), 63);
        // The whole part, the rest, the one suspect.
        assert_eq!(by_evidence.tries, 3);
        assert_eq!(s.by_evidence, 1);
        let mut halving = Oracle::new(&[37], &[], Evidence::None);
        run(64, &mut halving);
        assert_eq!(halving.left, vec![37]);
        assert_eq!(halving.kept.len(), 63);
        // Two tries for each of the six levels, and the whole part.
        assert_eq!(halving.tries, 13);
    }

    #[test]
    fn two_steps_that_are_worse_only_together_keep_the_first_and_leave_out_the_second() {
        let mut o = Oracle::new(&[], &[&[5, 40]], Evidence::Exact);
        run(64, &mut o);
        assert_eq!(o.left, vec![40]);
        assert!(o.kept.contains(&5));
        assert_eq!(o.kept.len(), 63);
        // The part, the rest, the pair, then one try for each of its steps.
        assert_eq!(o.tries, 5);
    }

    #[test]
    fn a_cause_the_evidence_misses_is_found_by_halving_the_rest() {
        let mut o = Oracle::new(&[10, 50], &[], Evidence::Missing(50));
        run(64, &mut o);
        o.left.sort_unstable();
        assert_eq!(o.left, vec![10, 50]);
        assert_eq!(o.kept.len(), 62);
        // Never more than two tries for each step of the part and the first one.
        assert!(o.tries <= 2 * 64 + 1, "{} tries", o.tries);
        assert!(o.tries <= 3 + 2 * 6 + 2, "{} tries", o.tries);
    }

    #[test]
    fn more_than_half_of_the_steps_as_suspects_is_a_halving() {
        let bad: Vec<u32> = (0..40).collect();
        let mut o = Oracle::new(&bad, &[], Evidence::Exact);
        let s = run(64, &mut o);
        assert_eq!(o.left.len(), 40);
        assert_eq!(o.kept.len(), 24);
        assert!(s.by_evidence <= s.worse);
        assert!(o.tries <= 2 * 64 + 1, "{} tries", o.tries);
    }

    #[test]
    fn the_tries_never_pass_two_for_each_step_whatever_the_evidence() {
        for n in [1_u32, 2, 3, 7, 16, 33] {
            for evidence in [Evidence::Exact, Evidence::Missing(0), Evidence::None] {
                let all: Vec<u32> = (0..n).collect();
                let mut o = Oracle::new(&all, &[], evidence);
                run(n, &mut o);
                assert_eq!(o.left.len(), n as usize);
                assert!(o.tries < u64::from(2 * n), "{n}: {} tries", o.tries);
            }
        }
    }

    #[test]
    fn a_part_that_is_kept_is_one_try() {
        let mut o = Oracle::new(&[], &[], Evidence::Exact);
        run(10, &mut o);
        assert_eq!(o.tries, 1);
        assert_eq!(o.kept.len(), 10);
    }
}
