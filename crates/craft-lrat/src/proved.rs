//! The checker. **This file is formally proved, and no other code of the crate is.** The theorems are
//! in `lean/ScLrat/Theorems.lean`; `cargo xtask proof prove craft-lrat` checks them.
//!
//! Aeneas translates this file to Lean, so it has plain loops, vectors and slices only, and no text.
//! A change here needs `cargo xtask proof prove --write craft-lrat`, which translates the file again and
//! records its digest when the proof still holds. `cargo xtask ci` fails on a file without its digest.
//!
//! How it works: [`Checker::add_derived`] assumes that each literal of the new clause is false. Each
//! hint names a clause that has at most one literal that is not false yet. With one, that literal has
//! to be true, so its negation is false. With none, the assumption is refuted, so the clauses that
//! the checker holds imply the new one.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::vec_init_then_push,
    reason = "the proof covers the casts, and `vec![0]` has a longer model than `push`"
)]

/// The largest number of variables, 2^30. Twice this number plus one fits 32 bits.
pub const MAX_VARS: u32 = 0x4000_0000;

/// The largest number of words in the arena, so that each position fits 32 bits.
pub const MAX_WORDS: usize = 0xffff_fff0;

/// Why a call was refused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A literal is 0 or names a variable above the number given to [`Checker::new`].
    Literal,
    /// The identifier of a new clause is not the next one.
    Order,
    /// A hint or a deletion names a clause that does not exist or was deleted.
    Unknown,
    /// A hint names a clause with two or more literals that are not false.
    NotUnit,
    /// The hints end and the new clause does not follow.
    NotImplied,
    /// More variables, steps, clauses or literals than the 32-bit numbers inside can count.
    Limit,
}

/// What a clause says when the literals marked as false are false.
enum Scan {
    /// Every literal is false.
    Conflict,
    /// This literal has to be true: all others are false.
    Unit(u32),
    /// Two literals or more are not false.
    Open,
}

/// The clauses that hold, and whether the empty clause is one of them.
///
/// Inside, a literal is a code: `2 * v` for the variable `v` and `2 * v + 1` for its negation.
pub struct Checker {
    /// The number of variables.
    vars: u32,
    /// For each code, the last step in which the literal was false.
    false_in: Vec<u32>,
    /// The number of the current step.
    step: u32,
    /// The clauses: the number of literals, then their codes. The word 0 belongs to no clause.
    arena: Vec<u32>,
    /// For each identifier, the position of its clause in the arena, or 0 without a clause.
    start: Vec<u32>,
    /// The number of words in the arena that belong to clauses that are not deleted.
    live: usize,
    /// The empty clause was given or derived.
    refuted: bool,
}

/// The code of a literal, or 0 when it is not one over `vars` variables.
fn encode(lit: i32, vars: u32) -> u32 {
    if lit > 0 {
        let v = lit as u32;
        if v <= vars { 2 * v } else { 0 }
    } else if lit < 0 && lit != i32::MIN {
        let v = (-lit) as u32;
        if v <= vars { 2 * v + 1 } else { 0 }
    } else {
        0
    }
}

/// The code of the negation.
fn negate(code: u32) -> u32 {
    code ^ 1
}

/// Looks for the literals of `clause` that are not false in step `step`.
fn scan(clause: &[u32], false_in: &[u32], step: u32) -> Scan {
    let mut unit = 0;
    let mut i = 0;
    while i < clause.len() {
        let code = clause[i];
        if false_in[code as usize] != step && code != unit {
            if unit != 0 {
                return Scan::Open;
            }
            unit = code;
        }
        i += 1;
    }
    if unit == 0 {
        Scan::Conflict
    } else {
        Scan::Unit(unit)
    }
}

impl Checker {
    /// A checker without clauses for the variables `1..=vars`.
    ///
    /// # Errors
    ///
    /// [`Error::Limit`] for more than [`MAX_VARS`] variables.
    pub fn new(vars: u32) -> Result<Self, Error> {
        if vars > MAX_VARS {
            return Err(Error::Limit);
        }
        let mut arena = Vec::new();
        arena.push(0);
        let mut start = Vec::new();
        start.push(0);
        Ok(Self {
            vars,
            false_in: vec![0; 2 * (vars as usize) + 2],
            step: 0,
            arena,
            start,
            live: 0,
            refuted: false,
        })
    }

    /// The identifier that the next clause gets. The first one is 1.
    #[must_use]
    pub fn next_id(&self) -> u64 {
        self.start.len() as u64
    }

    /// Whether the clauses given with [`Self::add_problem`] are proved to have no solution.
    #[must_use]
    pub fn is_refuted(&self) -> bool {
        self.refuted
    }

    /// Adds a clause of the problem. It gets the next identifier.
    ///
    /// # Errors
    ///
    /// [`Error::Literal`] and [`Error::Limit`]; the clause is then not part of the problem.
    pub fn add_problem(&mut self, clause: &[i32]) -> Result<(), Error> {
        let at = self.store(clause)?;
        self.publish(at, clause.len());
        Ok(())
    }

    /// Adds a clause that follows from the clauses that `hints` name, in this order.
    ///
    /// # Errors
    ///
    /// Any [`Error`]; the clause is then not added.
    pub fn add_derived(&mut self, id: u64, clause: &[i32], hints: &[u64]) -> Result<(), Error> {
        if id != self.next_id() {
            return Err(Error::Order);
        }
        let at = self.store(clause)?;
        self.propagate(hints)?;
        self.publish(at, clause.len());
        Ok(())
    }

    /// Checks that a clause follows from the clauses that `hints` name, and does not add it. With
    /// one hint this asks whether that clause is there and has no literal that `clause` lacks.
    ///
    /// # Errors
    ///
    /// Any [`Error`]; the clause may still follow in another way.
    pub fn follows(&mut self, clause: &[i32], hints: &[u64]) -> Result<(), Error> {
        self.store(clause)?;
        self.propagate(hints)
    }

    /// Deletes clauses.
    ///
    /// # Errors
    ///
    /// [`Error::Unknown`]; the clauses before the unknown one are deleted.
    pub fn delete(&mut self, ids: &[u64]) -> Result<(), Error> {
        let mut i = 0;
        while i < ids.len() {
            let at = self.find(ids[i])?;
            self.live -= 1 + self.arena[at] as usize;
            self.start[ids[i] as usize] = 0;
            i += 1;
        }
        Ok(())
    }

    /// The position of a clause in the arena.
    fn find(&self, id: u64) -> Result<usize, Error> {
        if id >= self.start.len() as u64 {
            return Err(Error::Unknown);
        }
        let at = self.start[id as usize];
        if at == 0 {
            return Err(Error::Unknown);
        }
        Ok(at as usize)
    }

    /// Starts a step: writes a clause to the end of the arena and marks its literals as false.
    /// No identifier names it yet.
    fn store(&mut self, clause: &[i32]) -> Result<usize, Error> {
        let half = self.arena.len() / 2;
        if half > self.live && half - self.live > self.start.len() {
            self.compact();
        }
        let at = self.arena.len();
        if self.step == u32::MAX
            || clause.len() >= MAX_WORDS
            || at >= MAX_WORDS - clause.len()
            || self.start.len() >= MAX_WORDS
        {
            return Err(Error::Limit);
        }
        self.step += 1;
        self.arena.push(clause.len() as u32);
        let mut i = 0;
        while i < clause.len() {
            let code = encode(clause[i], self.vars);
            if code == 0 {
                return Err(Error::Literal);
            }
            self.false_in[code as usize] = self.step;
            self.arena.push(code);
            i += 1;
        }
        Ok(at)
    }

    /// Gives the next identifier to the clause at `at`.
    fn publish(&mut self, at: usize, len: usize) {
        self.start.push(at as u32);
        self.live += 1 + len;
        if len == 0 {
            self.refuted = true;
        }
    }

    /// Derives false literals from the hints until a clause has only false ones.
    fn propagate(&mut self, hints: &[u64]) -> Result<(), Error> {
        let mut i = 0;
        while i < hints.len() {
            let at = self.find(hints[i])?;
            let end = at + 1 + self.arena[at] as usize;
            match scan(&self.arena[at + 1..end], &self.false_in, self.step) {
                Scan::Conflict => return Ok(()),
                Scan::Unit(code) => self.false_in[negate(code) as usize] = self.step,
                Scan::Open => return Err(Error::NotUnit),
            }
            i += 1;
        }
        Err(Error::NotImplied)
    }

    /// Copies the clauses that are not deleted to a new arena.
    fn compact(&mut self) {
        let mut arena = Vec::with_capacity(self.live + 1);
        arena.push(0);
        let mut id = 0;
        while id < self.start.len() {
            let at = self.start[id] as usize;
            if at != 0 {
                let end = at + 1 + self.arena[at] as usize;
                self.start[id] = arena.len() as u32;
                arena.extend_from_slice(&self.arena[at..end]);
            }
            id += 1;
        }
        self.arena = arena;
    }
}
