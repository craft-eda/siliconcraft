//! The reset phase of a run with several clocks, without an order of their edges.
//!
//! The phase lasts until each clock had its edge `N` times, with the resets active. Nothing is known
//! about the order, so what holds after it has to follow from the numbers alone. A member is a register
//! bit, a flop with an entry or a fact. [`settle`] finds which of them hold after the phase:
//!
//! 1. `S` is the largest set of members that hold at the start and that every step keeps, whatever
//!    the others are. So they hold all along. The input pins of the cells that are not modelled have to hold in
//!    every step, so with `S` alone.
//! 2. Members whose claim reads the edges of several clocks, or of none: those that any step makes
//!    right from `S`, and that every step then keeps. There is a step in the phase.
//! 3. For each clock `c` a chain `L0 = S`, `L1`, `L2` and so on. `Lk` has the members on `c` that a step
//!    with an edge of `c` makes right when `Lk-1` holds before it, if every step keeps all of `Lk`. They hold
//!    from the `k`-th edge of `c` on, by induction: before it `c` had `k - 1` edges, so `Lk-1` holds. From the
//!    second edge on there was a step before, so the members of 2 hold too and the chain can read them.
//!
//! A chain is about one clock. A member on `c` that waits for one on another clock never holds for
//! sure: all edges of `c` can come before the first one of the other clock.
//!
//! "Every step keeps" is asked with the members inside at what stands for them and every other one at any
//! value of its own, any edges and any inputs, and the resets active. A member whose claim about one
//! step is proved and that reads members inside only needs no question.
//!
//! The search and the checker both run this, each with its own way to ask.

/// What a claim about one step is for the phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// It says that a member holds after a step.
    Member,
    /// It is about an input pin of a cell that is not modelled.
    Pin,
    /// It is not about the phase.
    Other,
}

/// The clocks whose edges a claim reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edges {
    /// None.
    Free,
    /// Those of one clock, by position.
    One(u32),
    /// Those of more.
    Many,
}

/// A claim about one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Claim {
    /// What it is about.
    pub role: Role,
    /// The clocks that it reads.
    pub edges: Edges,
    /// For a member whether it holds at the start.
    pub start: bool,
    /// Whether it is proved for a step.
    pub proved: bool,
}

/// A question about some claims, for one step in the phase.
#[derive(Debug, Clone, Copy)]
pub struct Question<'a> {
    /// Its place: the part of the phase and the round in it. A run on some of the claims and
    /// all that they rest on asks the same about them at the same place, so a proof is found by the
    /// number. Two questions can share one; nothing rests on it.
    pub number: u32,
    /// The claims, by position.
    pub claims: &'a [usize],
    /// For each claim whether it is a member that holds before the step. Every other member has any
    /// value of its own.
    pub inside: &'a [bool],
    /// The clock that has an edge in the step; any clocks can without one.
    pub edge: Option<u32>,
}

/// Answers the questions.
pub trait Ask {
    /// Why an answer cannot be given.
    type Error;

    /// For each claim whether it reads a member for which `inside` is not set.
    fn reads_outside(&mut self, inside: &[bool]) -> Vec<bool>;

    /// For each claim of the question whether it is proved.
    ///
    /// # Errors
    /// When there is no answer.
    fn ask(&mut self, q: &Question<'_>) -> Result<Vec<bool>, Self::Error>;
}

/// What is known after the phase.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settled {
    /// The members that are not known to hold, by position, ascending.
    pub open: Vec<usize>,
    /// The pins that do not hold in every step. The other fields say nothing then.
    pub pins: Vec<usize>,
    /// For each clock the edges after which its members hold, but for those in `never`.
    pub needs: Vec<u32>,
    /// Those of `open` that do not hold after the longest phase that was looked at either.
    pub never: Vec<usize>,
}

/// The rounds of a part that have a number of their own.
const ROUNDS: u32 = 256;

struct Run<'a, A> {
    claims: &'a [Claim],
    ask: &'a mut A,
    /// The part: 0 for what every step keeps, 1 and 2 for the claims about several clocks or none, then
    /// two for each clock at each length of its chain. The first of two asks what a step makes right,
    /// and the second what every step keeps.
    part: u32,
}

impl<A: Ask> Run<'_, A> {
    /// Asks `claims`; gives those that are proved.
    fn question(
        &mut self,
        claims: &[usize],
        inside: &[bool],
        (edge, round): (Option<u32>, u32),
    ) -> Result<Vec<usize>, A::Error> {
        if claims.is_empty() {
            return Ok(Vec::new());
        }
        let q = Question {
            number: { self.part.saturating_mul(ROUNDS) }.saturating_add(round.min(ROUNDS - 1)),
            claims,
            inside,
            edge,
        };
        let holds = self.ask.ask(&q)?;
        let proved = claims.iter().zip(holds).filter(|x| x.1);
        Ok(proved.map(|x| *x.0).collect())
    }

    /// Takes out of `inside` what a step does not keep, until it keeps the rest. The members of `base`
    /// are known to stay. With `pins` the pins are asked too, and those that fail are given.
    fn keep(
        &mut self,
        inside: &mut [bool],
        base: Option<&[bool]>,
        pins: bool,
    ) -> Result<Vec<usize>, A::Error> {
        let claims = self.claims;
        let mut reads = self.ask.reads_outside(inside);
        for round in 0u32.. {
            let first = round == 0;
            let asked = |k: &usize| {
                let c = claims[*k];
                let is_new = match c.role {
                    Role::Member => inside[*k] && !base.is_some_and(|b| b[*k]),
                    Role::Pin => pins,
                    Role::Other => false,
                };
                is_new && (reads[*k] || first && !c.proved)
            };
            let ask: Vec<usize> = (0..claims.len()).filter(asked).collect();
            let proved = self.question(&ask, inside, (None, round))?;
            let mut proved = proved.into_iter().peekable();
            let mut wrong = ask;
            wrong.retain(|k| proved.next_if_eq(k).is_none());
            let bad: Vec<usize> = { wrong.iter().copied() }
                .filter(|k| claims[*k].role == Role::Pin)
                .collect();
            // Fewer members hold later, so a pin that fails now fails then.
            if !bad.is_empty() || wrong.is_empty() {
                return Ok(bad);
            }
            // The others have the question that they had, but for those that read one of these.
            let mut rest = vec![true; claims.len()];
            for k in wrong {
                inside[k] = false;
                rest[k] = false;
            }
            reads = self.ask.reads_outside(&rest);
        }
        Ok(Vec::new())
    }

    /// The members of `which` that a step makes right when those in `inside` hold before it, and that every
    /// step then keeps; `inside` has them after it. Whether there is one.
    fn grow(
        &mut self,
        inside: &mut [bool],
        which: &[usize],
        edge: Option<u32>,
    ) -> Result<bool, A::Error> {
        let new = self.question(which, inside, (edge, 0))?;
        if new.is_empty() {
            return Ok(false);
        }
        let base = inside.to_owned();
        for k in &new {
            inside[*k] = true;
        }
        self.part = self.part.saturating_add(1);
        self.keep(inside, Some(&base), false)?;
        Ok(new.iter().any(|k| inside[*k]))
    }
}

/// Finds which members hold after a phase in which each of `clocks` clocks had its edge `steps` times. The
/// chains go on to `most` edges to know what a longer phase would show. The checker has `most` equal to
/// `steps`; without a phase and with a larger `most` the pins and the numbers are about a phase.
///
/// # Errors
/// An error of `ask`.
pub fn settle<A: Ask>(
    claims: &[Claim],
    (clocks, steps, most): (u32, u32, u32),
    ask: &mut A,
) -> Result<Settled, A::Error> {
    let member = |k: &usize| claims[*k].role == Role::Member;
    let mut stays: Vec<bool> = claims
        .iter()
        .map(|c| c.role == Role::Member && c.start)
        .collect();
    let mut out = Settled {
        needs: vec![0; clocks as usize],
        ..Settled::default()
    };
    let left = |inside: &[bool]| -> Vec<usize> {
        (0..claims.len())
            .filter(|k| member(k) && !inside[*k])
            .collect()
    };
    if steps == 0 {
        // There is no phase. From the start on the claims about one step carry what holds.
        out.open = left(&stays);
        if most == 0 || out.open.is_empty() {
            out.never.clone_from(&out.open);
            return Ok(out);
        }
    }
    let after_start = out.open.clone();
    let mut run = Run {
        claims,
        ask,
        part: 0,
    };
    out.pins = run.keep(&mut stays, None, true)?;
    if !out.pins.is_empty() {
        return Ok(out);
    }
    let mut holds = stays.clone();
    let rest = left(&stays);
    let of_none = |k: &usize| !matches!(claims[*k].edges, Edges::One(_));
    let any: Vec<usize> = rest.iter().copied().filter(of_none).collect();
    let mut inside = stays.clone();
    run.part = 1;
    if run.grow(&mut inside, &any, None)? {
        // They wait for a step, and one edge of each clock makes sure that there is one.
        out.needs.fill(1);
    }
    let mut ever = inside.clone();
    let any: Vec<usize> = any.into_iter().filter(|k| inside[*k]).collect();
    for k in &any {
        holds[*k] = true;
    }
    // The members on each clock that its chain does not have yet, and the chain.
    let mut chains: Vec<(u32, Vec<usize>, Vec<bool>)> = Vec::new();
    for c in 0..clocks {
        let on = |k: &usize| claims[*k].edges == Edges::One(c);
        let on: Vec<usize> = rest.iter().copied().filter(on).collect();
        if !on.is_empty() {
            chains.push((c, on, stays.clone()));
        }
    }
    for level in 1..=most.max(steps) {
        let mut going = Vec::new();
        for (c, on, mut inside) in chains {
            let before = (level - 1).saturating_mul(clocks).saturating_add(c);
            run.part = before.saturating_mul(2).saturating_add(3);
            if level == 2 {
                // There was a step before the second edge.
                for k in &any {
                    inside[*k] = true;
                }
            }
            if !run.grow(&mut inside, &on, Some(c))? {
                if level == 1 && !any.is_empty() {
                    going.push((c, on, inside));
                }
                continue;
            }
            if let Some(n) = out.needs.get_mut(c as usize) {
                *n = level;
            }
            let (new, on): (Vec<usize>, Vec<usize>) = on.into_iter().partition(|k| inside[*k]);
            for k in new {
                holds[k] = level <= steps;
                ever[k] = true;
            }
            if !on.is_empty() {
                going.push((c, on, inside));
            }
        }
        if going.is_empty() {
            break;
        }
        chains = going;
    }
    out.open = if steps == 0 {
        after_start
    } else {
        left(&holds)
    };
    out.never = left(&ever);
    Ok(out)
}
