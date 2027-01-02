//! The round loop: the count of rounds, the limit, the replan and the seeds of the next round.

use super::target::Seeding;

/// What a round tells the loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step<S> {
    /// The round found no region: plan it again (it is not counted).
    Replan,
    /// The loop ends with this stop code. `counted` says whether this round counts.
    End {
        /// The stop code.
        stop: &'static str,
        /// Whether the round that ended the loop counts as one.
        counted: bool,
    },
    /// Another round when the limit allows, seeded from `dirty` under
    /// [`Seeding::DirtyAfterFirst`].
    Go(Vec<S>),
}

/// How a loop ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    /// The stop code: `limit`, or what the rounds said.
    pub stop: &'static str,
    /// The rounds that count.
    pub rounds: u32,
}

/// Runs rounds until the limit or a stop. `round(n, dirty)` runs round `n` (counted from 1);
/// `dirty` is `None` in the first round and always under [`Seeding::WholeEachRound`].
///
/// # Errors
/// The first error of a round.
pub fn drive<S, E>(
    limit: u32,
    seeding: Seeding,
    mut round: impl FnMut(u32, Option<&[S]>) -> Result<Step<S>, E>,
) -> Result<Ended, E> {
    let mut n = 0u32;
    let mut dirty: Option<Vec<S>> = None;
    loop {
        if n >= limit {
            return Ok(Ended {
                stop: "limit",
                rounds: n,
            });
        }
        n += 1;
        let seeds = match seeding {
            Seeding::WholeEachRound => None,
            Seeding::DirtyAfterFirst => dirty.as_deref(),
        };
        match round(n, seeds)? {
            Step::Replan => n -= 1,
            Step::End { stop, counted } => {
                return Ok(Ended {
                    stop,
                    rounds: if counted { n } else { n - 1 },
                });
            }
            Step::Go(d) => dirty = Some(d),
        }
    }
}
