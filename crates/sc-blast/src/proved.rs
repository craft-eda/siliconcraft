//! The bit-blaster. **This file is formally proved, and no other code of the crate is.** The theorems
//! are in `lean/ScBlast/Theorems.lean`; `cargo xtask proof prove sc-blast` checks them.
//!
//! Aeneas translates this file to Lean, so it has plain loops, vectors and slices only, and no text.
//! A change here needs `cargo xtask proof prove --write sc-blast`, which translates the file again and
//! records its digest when the proof still holds. `cargo xtask ci` fails on a file without its digest.
//!
//! How it works: the variable `v` is the output of the gate at place `v` of a list. The operands of a
//! gate come before it, so values of the inputs give each variable one value, and the clauses of a
//! gate say no more than that its output has this value.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::vec_init_then_push,
    reason = "the proof covers the casts, and the operands of a gate have no better names"
)]

/// The largest variable, 2^30. This is the limit of `sc-lrat`.
pub const MAX_VARS: u32 = 0x4000_0000;

/// The literal that is always true. Its variable is a gate without operands.
pub const TRUE: i32 = 1;

/// The literal that is always false.
pub const FALSE: i32 = -1;

/// Why a call was refused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BlastError {
    /// A literal or a gate names no variable.
    Literal,
    /// The operands have different widths.
    Width,
    /// More than [`MAX_VARS`] variables.
    Limit,
    /// The [`Sink`] did not take a clause.
    Refused,
}

/// What defines a variable.
#[derive(Clone, Copy)]
enum Gate {
    /// Nothing: the variable belongs to the caller.
    Input,
    /// It is true.
    True,
    And(i32, i32),
    Xor(i32, i32),
    /// The second literal when the first is true, and the third when it is false.
    Ite(i32, i32, i32),
    /// At least two of the three are true.
    Maj(i32, i32, i32),
}

/// A clause of up to three literals.
#[derive(Clone, Copy)]
pub struct Clause {
    lits: [i32; 3],
    len: usize,
}

impl Clause {
    /// The literals.
    #[must_use]
    pub fn literals(&self) -> &[i32] {
        &self.lits[..self.len]
    }
}

/// Takes clauses, for example for a solver or a proof checker.
pub trait Sink {
    /// Takes one clause, or answers `false` to refuse it.
    fn clause(&mut self, clause: &[i32]) -> bool;
}

/// The gates.
///
/// A literal is a signed number, as in DIMACS: `v` says that the variable `v` is true and `-v` that it
/// is false. A word is a slice of literals, the lowest bit first.
///
/// A call that is refused may leave gates behind. They do no harm: nothing uses them.
pub struct Gates {
    /// The gate of each variable. The variable 0 has no literal, and the variable 1 is [`TRUE`].
    gates: Vec<Gate>,
}

fn clause1(a: i32) -> Clause {
    Clause {
        lits: [a, 0, 0],
        len: 1,
    }
}

fn clause2(a: i32, b: i32) -> Clause {
    Clause {
        lits: [a, b, 0],
        len: 2,
    }
}

fn clause3(a: i32, b: i32, c: i32) -> Clause {
    Clause {
        lits: [a, b, c],
        len: 3,
    }
}

/// The clause number `k` of the gate with the output `v`.
fn clause_of(gate: Gate, v: i32, k: u32) -> Option<Clause> {
    match gate {
        Gate::Input => None,
        Gate::True => match k {
            0 => Some(clause1(v)),
            _ => None,
        },
        Gate::And(a, b) => match k {
            0 => Some(clause2(-v, a)),
            1 => Some(clause2(-v, b)),
            2 => Some(clause3(v, -a, -b)),
            _ => None,
        },
        Gate::Xor(a, b) => match k {
            0 => Some(clause3(-v, a, b)),
            1 => Some(clause3(-v, -a, -b)),
            2 => Some(clause3(v, -a, b)),
            3 => Some(clause3(v, a, -b)),
            _ => None,
        },
        // The last two follow from the others. They let a solver propagate when the branches agree.
        Gate::Ite(c, t, e) => match k {
            0 => Some(clause3(-v, -c, t)),
            1 => Some(clause3(v, -c, -t)),
            2 => Some(clause3(-v, c, e)),
            3 => Some(clause3(v, c, -e)),
            4 => Some(clause3(-v, t, e)),
            5 => Some(clause3(v, -t, -e)),
            _ => None,
        },
        Gate::Maj(a, b, c) => match k {
            0 => Some(clause3(-v, a, b)),
            1 => Some(clause3(-v, a, c)),
            2 => Some(clause3(-v, b, c)),
            3 => Some(clause3(v, -a, -b)),
            4 => Some(clause3(v, -a, -c)),
            5 => Some(clause3(v, -b, -c)),
            _ => None,
        },
    }
}

impl Gates {
    /// No gates but the one of [`TRUE`].
    #[must_use]
    pub fn new() -> Self {
        let mut gates = Vec::new();
        gates.push(Gate::Input);
        gates.push(Gate::True);
        Self { gates }
    }

    /// The largest variable.
    #[must_use]
    pub fn vars(&self) -> u32 {
        (self.gates.len() - 1) as u32
    }

    /// Whether the literal names a variable.
    fn known(&self, lit: i32) -> bool {
        if lit > 0 {
            ((lit as u32) as usize) < self.gates.len()
        } else if lit < 0 && lit != i32::MIN {
            (((-lit) as u32) as usize) < self.gates.len()
        } else {
            false
        }
    }

    fn push(&mut self, gate: Gate) -> Result<i32, BlastError> {
        let v = self.gates.len() as u32;
        if v > MAX_VARS {
            return Err(BlastError::Limit);
        }
        self.gates.push(gate);
        Ok(v as i32)
    }

    /// A new variable that belongs to the caller, as a literal.
    ///
    /// # Errors
    ///
    /// [`BlastError::Limit`].
    pub fn input(&mut self) -> Result<i32, BlastError> {
        self.push(Gate::Input)
    }

    /// Whether both are true.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`] and [`BlastError::Limit`].
    pub fn and(&mut self, a: i32, b: i32) -> Result<i32, BlastError> {
        if !self.known(a) || !self.known(b) {
            return Err(BlastError::Literal);
        }
        if a == FALSE || b == FALSE || a == -b {
            Ok(FALSE)
        } else if a == TRUE || a == b {
            Ok(b)
        } else if b == TRUE {
            Ok(a)
        } else {
            self.push(Gate::And(a, b))
        }
    }

    /// Whether one of them is true.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`] and [`BlastError::Limit`].
    pub fn or(&mut self, a: i32, b: i32) -> Result<i32, BlastError> {
        if !self.known(a) || !self.known(b) {
            return Err(BlastError::Literal);
        }
        let none = self.and(-a, -b)?;
        Ok(-none)
    }

    /// Whether the two differ.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`] and [`BlastError::Limit`].
    pub fn xor(&mut self, a: i32, b: i32) -> Result<i32, BlastError> {
        if !self.known(a) || !self.known(b) {
            return Err(BlastError::Literal);
        }
        if a == FALSE {
            Ok(b)
        } else if b == FALSE {
            Ok(a)
        } else if a == TRUE {
            Ok(-b)
        } else if b == TRUE {
            Ok(-a)
        } else if a == b {
            Ok(FALSE)
        } else if a == -b {
            Ok(TRUE)
        } else {
            self.push(Gate::Xor(a, b))
        }
    }

    /// `t` when `c` is true, else `e`.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`] and [`BlastError::Limit`].
    pub fn ite(&mut self, c: i32, t: i32, e: i32) -> Result<i32, BlastError> {
        if !self.known(c) || !self.known(t) || !self.known(e) {
            return Err(BlastError::Literal);
        }
        if c == TRUE || t == e {
            Ok(t)
        } else if c == FALSE {
            Ok(e)
        } else if t == FALSE {
            self.and(-c, e)
        } else if e == FALSE {
            self.and(c, t)
        } else if t == TRUE {
            self.or(c, e)
        } else if e == TRUE {
            self.or(-c, t)
        } else {
            self.push(Gate::Ite(c, t, e))
        }
    }

    /// Whether at least two of the three are true: the carry of a full adder.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`] and [`BlastError::Limit`].
    pub fn maj(&mut self, a: i32, b: i32, c: i32) -> Result<i32, BlastError> {
        if !self.known(a) || !self.known(b) || !self.known(c) {
            return Err(BlastError::Literal);
        }
        if a == b || a == c {
            Ok(a)
        } else if b == c {
            Ok(b)
        } else if a == FALSE {
            self.and(b, c)
        } else if b == FALSE {
            self.and(a, c)
        } else if c == FALSE {
            self.and(a, b)
        } else if a == TRUE {
            self.or(b, c)
        } else if b == TRUE {
            self.or(a, c)
        } else if c == TRUE {
            self.or(a, b)
        } else {
            self.push(Gate::Maj(a, b, c))
        }
    }

    /// The word `t` when `c` is true, else the word `e`.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn ite_word(&mut self, c: i32, t: &[i32], e: &[i32]) -> Result<Vec<i32>, BlastError> {
        if t.len() != e.len() {
            return Err(BlastError::Width);
        }
        let mut word = Vec::new();
        let mut i = 0;
        while i < t.len() {
            let bit = self.ite(c, t[i], e[i])?;
            word.push(bit);
            i += 1;
        }
        Ok(word)
    }

    /// The sum of two words and the bit `carry`, modulo 2^width, with a ripple carry.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn add_carry(&mut self, x: &[i32], y: &[i32], carry: i32) -> Result<Vec<i32>, BlastError> {
        if x.len() != y.len() {
            return Err(BlastError::Width);
        }
        let mut word = Vec::new();
        let mut carry = carry;
        let mut i = 0;
        while i < x.len() {
            let half = self.xor(x[i], y[i])?;
            let bit = self.xor(half, carry)?;
            carry = self.maj(x[i], y[i], carry)?;
            word.push(bit);
            i += 1;
        }
        Ok(word)
    }

    /// The sum of two words, modulo 2^width.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn add(&mut self, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        self.add_carry(x, y, FALSE)
    }

    /// `x` times the bit, `shift` places up, modulo 2^width.
    fn row(&mut self, x: &[i32], bit: i32, shift: usize) -> Result<Vec<i32>, BlastError> {
        let mut word = Vec::new();
        let mut i = 0;
        while i < x.len() {
            if i < shift {
                word.push(FALSE);
            } else {
                let product = self.and(x[i - shift], bit)?;
                word.push(product);
            }
            i += 1;
        }
        Ok(word)
    }

    /// The product of two words, modulo 2^width, by shift and add.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn mul(&mut self, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        if x.len() != y.len() {
            return Err(BlastError::Width);
        }
        let mut sum = vec![FALSE; x.len()];
        let mut i = 0;
        while i < y.len() {
            let row = self.row(x, y[i], i)?;
            sum = self.add(&sum, &row)?;
            i += 1;
        }
        Ok(sum)
    }

    /// The clause number `k`, from 0, of the gate that defines the variable, or `None` when it has no
    /// more. An unknown variable and one of the caller have none.
    #[must_use]
    pub fn clause(&self, var: u32, k: u32) -> Option<Clause> {
        if (var as usize) < self.gates.len() {
            clause_of(self.gates[var as usize], var as i32, k)
        } else {
            None
        }
    }

    /// Gives all clauses of one gate to the sink.
    fn write_gate<S: Sink>(&self, var: u32, sink: &mut S) -> Result<(), BlastError> {
        let mut k = 0;
        while let Some(clause) = self.clause(var, k) {
            if !sink.clause(clause.literals()) {
                return Err(BlastError::Refused);
            }
            k += 1;
        }
        Ok(())
    }

    /// Gives the clauses of the gates that define these variables to the sink, in this order. Any set
    /// will do: fewer clauses say less.
    ///
    /// # Errors
    ///
    /// [`BlastError::Refused`] when the sink refuses a clause.
    pub fn write<S: Sink>(&self, vars: &[u32], sink: &mut S) -> Result<(), BlastError> {
        let mut i = 0;
        while i < vars.len() {
            self.write_gate(vars[i], sink)?;
            i += 1;
        }
        Ok(())
    }
}

impl Default for Gates {
    fn default() -> Self {
        Self::new()
    }
}
