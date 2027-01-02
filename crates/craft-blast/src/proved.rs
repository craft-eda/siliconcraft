//! The bit-blaster. **This file is formally proved, and no other code of the crate is.** The theorems
//! are in `lean/ScBlast/Theorems.lean`; `cargo xtask proof prove craft-blast` checks them.
//!
//! Aeneas translates this file to Lean, so it has plain loops, vectors and slices only, and no text.
//! A change here needs `cargo xtask proof prove --write craft-blast`, which translates the file again and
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

/// The largest variable, 2^30. This is the limit of `craft-lrat`.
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

/// What a bitwise operator does with two bits.
#[derive(Clone, Copy)]
enum Bitwise {
    And,
    Or,
    Xor,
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

/// The highest bit, or [`FALSE`] for a word without bits.
fn top(x: &[i32]) -> i32 {
    if x.is_empty() { FALSE } else { x[x.len() - 1] }
}

/// The bits in the opposite order.
fn reversed(x: &[i32]) -> Vec<i32> {
    let mut word = Vec::new();
    let mut i = x.len();
    while i > 0 {
        i -= 1;
        word.push(x[i]);
    }
    word
}

/// The word with `high` above `low`.
///
/// # Errors
///
/// [`BlastError::Limit`] for an operand with more than [`MAX_VARS`] bits.
pub fn concat(high: &[i32], low: &[i32]) -> Result<Vec<i32>, BlastError> {
    if high.len() > MAX_VARS as usize || low.len() > MAX_VARS as usize {
        return Err(BlastError::Limit);
    }
    let mut word = low.to_vec();
    word.extend_from_slice(high);
    Ok(word)
}

/// The `width` bits of `x` from the bit `low` on.
///
/// # Errors
///
/// [`BlastError::Width`] when `x` has not all of them.
pub fn extract(x: &[i32], low: usize, width: usize) -> Result<Vec<i32>, BlastError> {
    if low > x.len() || width > x.len() - low {
        return Err(BlastError::Width);
    }
    Ok(x[low..low + width].to_vec())
}

/// `x` with copies of `fill` above it.
fn extend(x: &[i32], width: usize, fill: i32) -> Result<Vec<i32>, BlastError> {
    if width < x.len() {
        return Err(BlastError::Width);
    }
    if width > MAX_VARS as usize {
        return Err(BlastError::Limit);
    }
    let mut word = x.to_vec();
    word.resize(width, fill);
    Ok(word)
}

/// `x` with zeros above it.
///
/// # Errors
///
/// [`BlastError::Width`] when `x` is wider, and [`BlastError::Limit`] for more than [`MAX_VARS`] bits.
pub fn zero_extend(x: &[i32], width: usize) -> Result<Vec<i32>, BlastError> {
    extend(x, width, FALSE)
}

/// `x` with copies of its highest bit above it.
///
/// # Errors
///
/// As for [`zero_extend`].
pub fn sign_extend(x: &[i32], width: usize) -> Result<Vec<i32>, BlastError> {
    extend(x, width, top(x))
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

    /// The sum of two words and the bit `carry` with a ripple carry, and the carry out of it.
    fn adder(&mut self, x: &[i32], y: &[i32], carry: i32) -> Result<(Vec<i32>, i32), BlastError> {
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
        Ok((word, carry))
    }

    /// The sum of two words and the bit `carry`, modulo 2^width.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn add_carry(&mut self, x: &[i32], y: &[i32], carry: i32) -> Result<Vec<i32>, BlastError> {
        let (word, _) = self.adder(x, y, carry)?;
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

    /// The product of two words, modulo 2^width, by shift and add. It has a row for each bit of `y`, and
    /// a bit that is constant 0 needs no gate: a caller with one constant operand gives it as `y`.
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

    fn bitwise_bit(&mut self, op: Bitwise, a: i32, b: i32) -> Result<i32, BlastError> {
        match op {
            Bitwise::And => self.and(a, b),
            Bitwise::Or => self.or(a, b),
            Bitwise::Xor => self.xor(a, b),
        }
    }

    fn bitwise(&mut self, op: Bitwise, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        if x.len() != y.len() {
            return Err(BlastError::Width);
        }
        let mut word = Vec::new();
        let mut i = 0;
        while i < x.len() {
            let bit = self.bitwise_bit(op, x[i], y[i])?;
            word.push(bit);
            i += 1;
        }
        Ok(word)
    }

    /// The conjunction of two words, bit by bit.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn and_word(&mut self, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        self.bitwise(Bitwise::And, x, y)
    }

    /// The disjunction of two words, bit by bit.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn or_word(&mut self, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        self.bitwise(Bitwise::Or, x, y)
    }

    /// The exclusive disjunction of two words, bit by bit.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn xor_word(&mut self, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        self.bitwise(Bitwise::Xor, x, y)
    }

    /// The negation of each bit. It makes no gate.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`].
    pub fn not_word(&self, x: &[i32]) -> Result<Vec<i32>, BlastError> {
        let mut word = Vec::new();
        let mut i = 0;
        while i < x.len() {
            if !self.known(x[i]) {
                return Err(BlastError::Literal);
            }
            word.push(-x[i]);
            i += 1;
        }
        Ok(word)
    }

    /// The difference of two words, modulo 2^width.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn sub(&mut self, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        let y = self.not_word(y)?;
        self.add_carry(x, &y, TRUE)
    }

    /// The negative of a word, modulo 2^width.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`] and [`BlastError::Limit`].
    pub fn neg(&mut self, x: &[i32]) -> Result<Vec<i32>, BlastError> {
        let zero = vec![FALSE; x.len()];
        self.sub(&zero, x)
    }

    /// Whether two words are equal.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn eq(&mut self, x: &[i32], y: &[i32]) -> Result<i32, BlastError> {
        if x.len() != y.len() {
            return Err(BlastError::Width);
        }
        let mut equal = TRUE;
        let mut i = 0;
        while i < x.len() {
            let differ = self.xor(x[i], y[i])?;
            equal = self.ite(differ, FALSE, equal)?;
            i += 1;
        }
        Ok(equal)
    }

    /// Whether `x` is less than `y` plus the bit `carry`, as numbers without sign.
    fn less(&mut self, x: &[i32], y: &[i32], carry: i32) -> Result<i32, BlastError> {
        if x.len() != y.len() {
            return Err(BlastError::Width);
        }
        let mut less = carry;
        let mut i = 0;
        while i < x.len() {
            if !self.known(x[i]) {
                return Err(BlastError::Literal);
            }
            less = self.maj(-x[i], y[i], less)?;
            i += 1;
        }
        Ok(less)
    }

    /// Whether `x < y` for numbers without sign.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn ult(&mut self, x: &[i32], y: &[i32]) -> Result<i32, BlastError> {
        self.less(x, y, FALSE)
    }

    /// Whether `x <= y` for numbers without sign.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn ule(&mut self, x: &[i32], y: &[i32]) -> Result<i32, BlastError> {
        self.less(x, y, TRUE)
    }

    /// Changes the answer of [`Self::less`] when the signs differ.
    fn signed(&mut self, x: &[i32], y: &[i32], less: i32) -> Result<i32, BlastError> {
        let signs = self.xor(top(x), top(y))?;
        self.xor(signs, less)
    }

    /// Whether `x < y` for numbers in two's complement.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn slt(&mut self, x: &[i32], y: &[i32]) -> Result<i32, BlastError> {
        let less = self.ult(x, y)?;
        self.signed(x, y, less)
    }

    /// Whether `x <= y` for numbers in two's complement.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn sle(&mut self, x: &[i32], y: &[i32]) -> Result<i32, BlastError> {
        let less = self.ule(x, y)?;
        self.signed(x, y, less)
    }

    /// `x`, moved `shift` places down with `fill` from above when `bit` is true.
    fn stage(
        &mut self,
        x: &[i32],
        bit: i32,
        shift: usize,
        fill: i32,
    ) -> Result<Vec<i32>, BlastError> {
        let mut word = Vec::new();
        let mut i = 0;
        while i < x.len() {
            let from = if shift < x.len() - i {
                x[i + shift]
            } else {
                fill
            };
            let moved = self.ite(bit, from, x[i])?;
            word.push(moved);
            i += 1;
        }
        Ok(word)
    }

    /// `x`, moved `y` places down with `fill` from above: a stage for each bit of `y` that is worth
    /// less than the width, and only `fill` when one of the others is true.
    fn shift_right(&mut self, x: &[i32], y: &[i32], fill: i32) -> Result<Vec<i32>, BlastError> {
        if x.len() > MAX_VARS as usize {
            return Err(BlastError::Limit);
        }
        let mut word = x.to_vec();
        let mut far = FALSE;
        let mut shift = 1;
        let mut i = 0;
        while i < y.len() {
            if shift < x.len() {
                word = self.stage(&word, y[i], shift, fill)?;
                shift *= 2;
            } else {
                far = self.or(far, y[i])?;
            }
            i += 1;
        }
        let filled = vec![fill; x.len()];
        self.ite_word(far, &filled, &word)
    }

    /// `x` shifted up by `y` places, with zeros from below. `y` has any width, and a shift of the width
    /// of `x` or more gives zero.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`] and [`BlastError::Limit`].
    pub fn shl(&mut self, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        let word = self.shift_right(&reversed(x), y, FALSE)?;
        Ok(reversed(&word))
    }

    /// `x` shifted down by `y` places, with zeros from above. `y` has any width, and a shift of the
    /// width of `x` or more gives zero.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`] and [`BlastError::Limit`].
    pub fn lshr(&mut self, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        self.shift_right(x, y, FALSE)
    }

    /// `x` shifted down by `y` places, with copies of its highest bit from above. `y` has any width,
    /// and a shift of the width of `x` or more gives only that bit.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`] and [`BlastError::Limit`].
    pub fn ashr(&mut self, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
        self.shift_right(x, y, top(x))
    }

    /// One step of the division: the remainder gets `bit` from below and loses the divisor when that
    /// fits. Returns the new remainder and whether it did. `not_y` is the negated divisor. The highest
    /// bit of `rest` is 0 in each step, because `rest` is not more than the bits of the dividend so far.
    fn divide_step(
        &mut self,
        rest: &[i32],
        bit: i32,
        not_y: &[i32],
    ) -> Result<(Vec<i32>, i32), BlastError> {
        let mut low = Vec::new();
        low.push(bit);
        low.extend_from_slice(&rest[..rest.len() - 1]);
        let (less, fits) = self.adder(&low, not_y, TRUE)?;
        let next = self.ite_word(fits, &less, &low)?;
        Ok((next, fits))
    }

    /// The division by a word that is not zero. `not_y` is the negated divisor.
    fn divide(&mut self, x: &[i32], not_y: &[i32]) -> Result<(Vec<i32>, Vec<i32>), BlastError> {
        let mut rest = vec![FALSE; x.len()];
        // The highest bit first.
        let mut quotient = Vec::new();
        let mut i = x.len();
        while i > 0 {
            i -= 1;
            let (next, fits) = self.divide_step(&rest, x[i], not_y)?;
            rest = next;
            quotient.push(fits);
        }
        Ok((reversed(&quotient), rest))
    }

    /// The quotient and the remainder of `x` by `y`, as numbers without sign, and the words `quotient`
    /// and `rest` when `y` is zero. It is a restoring division.
    ///
    /// # Errors
    ///
    /// [`BlastError::Literal`], [`BlastError::Width`] and [`BlastError::Limit`].
    pub fn udivrem(
        &mut self,
        x: &[i32],
        y: &[i32],
        quotient: &[i32],
        rest: &[i32],
    ) -> Result<(Vec<i32>, Vec<i32>), BlastError> {
        if x.len() != y.len() {
            return Err(BlastError::Width);
        }
        let not_y = self.not_word(y)?;
        let (q, r) = self.divide(x, &not_y)?;
        let zero = vec![FALSE; y.len()];
        let by_zero = self.eq(y, &zero)?;
        let q = self.ite_word(by_zero, quotient, &q)?;
        let r = self.ite_word(by_zero, rest, &r)?;
        Ok((q, r))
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
